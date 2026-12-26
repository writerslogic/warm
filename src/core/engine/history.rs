// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Read-only historical views over the journal (docs/reference/api.md).
//!
//! A view replays the live generation's frames from offset 0 into a private in-memory
//! document map and vector map, then indexes the documents live at the position in one bulk
//! insert into a private document store. Nothing here writes the live store: frames are read
//! with `read_frame`, decoded and validated as replay does, and applied by this module's own
//! small applier. With an opt-in budget, the last few views built are kept and shared by later
//! views at the same position, until a compaction publishes. Building and every read hold the compaction lock and check that the generation
//! is still live, so a compaction (a purge included) can neither swap frames under a build
//! nor let an earlier view keep serving what it removed.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::mutation::{self, Mutation};
use super::{journal, WarmCore};
use crate::core::documents::{self, DocumentStore, StoredDocument, VectorState};
use crate::core::entangled::EntangledHVec;
use crate::core::memory_api::Millis;
use crate::{DocumentRecord, DocumentResult, SearchOptions};

/// Default bound on the estimated decoded state of one view.
pub const DEFAULT_MAX_STATE_BYTES: usize = 1 << 30;
/// Upper bound on `history_revisions`' `limit`.
pub const MAX_REVISIONS: usize = 100_000;
/// Built views kept for reuse when a budget is set; the least recently used is dropped first.
const CACHED_VIEWS: usize = 4;

mod query;
pub use query::{HistoricalVector, HistoryRequest, HistoryResponse, HistoryTarget};

/// A frame boundary in one journal generation: the state after every frame that starts
/// before `offset`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct JournalPosition {
    pub generation: String,
    pub offset: u64,
}

impl fmt::Display for JournalPosition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.generation, self.offset)
    }
}

/// Why a history call refused to answer. Malformed journal data is reported as the replay
/// error it is, not as one of these.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HistoryError {
    #[error("journal position {requested} names a generation that is not retained; history covers {oldest}..={latest}")]
    GenerationNotRetained {
        requested: JournalPosition,
        oldest: JournalPosition,
        latest: JournalPosition,
    },
    #[error("journal position {requested} is older than the oldest retained position {oldest}")]
    BeforeRetained {
        requested: JournalPosition,
        oldest: JournalPosition,
    },
    #[error("journal position {requested} is past the end of the journal {latest}")]
    PastEnd {
        requested: JournalPosition,
        latest: JournalPosition,
    },
    #[error("journal position {requested} is not a frame boundary")]
    NotFrameBoundary { requested: JournalPosition },
    #[error("no journal frame is stamped at or before {time_ms} ms; query by position")]
    NoTimeAnchor { time_ms: Millis },
    /// No longer returned: history starts from the checkpoint's documents.
    #[error("this generation begins with a document checkpoint; its history cannot be replayed")]
    CheckpointBase,
    #[error("the historical state exceeds the {limit}-byte limit")]
    StateTooLarge { limit: usize },
    #[error("the store compacted since this view was built; open a new view")]
    Compacted,
    #[error("interval start {from} is after its end {to}")]
    IntervalInverted {
        from: JournalPosition,
        to: JournalPosition,
    },
    #[error("more than {limit} revisions are live in the interval")]
    TooManyRevisions { limit: usize },
}

impl HistoryError {
    /// Stable error code shared by the native and HTTP surfaces.
    pub fn code(&self) -> &'static str {
        match self {
            Self::GenerationNotRetained { .. }
            | Self::BeforeRetained { .. }
            | Self::NoTimeAnchor { .. }
            | Self::CheckpointBase
            | Self::Compacted => "history_unavailable",
            Self::PastEnd { .. }
            | Self::NotFrameBoundary { .. }
            | Self::IntervalInverted { .. } => "invalid_request",
            Self::StateTooLarge { .. } | Self::TooManyRevisions { .. } => "resource_limit",
        }
    }
}

/// Invalid input or interruption of a bounded history request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum HistoryRequestError {
    #[error("invalid historical request: {0}")]
    Invalid(String),
    #[error("historical query cancelled")]
    Cancelled,
    #[error("historical query deadline exceeded")]
    DeadlineExceeded,
}

impl HistoryRequestError {
    /// Stable error code shared by the native and HTTP surfaces.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid_request",
            Self::Cancelled => "cancelled",
            Self::DeadlineExceeded => "deadline_exceeded",
        }
    }
}

/// A cooperative cancellation handle for historical replay, shared by its clones.
#[derive(Clone, Debug, Default)]
pub struct HistoryControl {
    cancelled: Arc<AtomicBool>,
    deadline: Option<Instant>,
}

impl HistoryControl {
    /// Creates a handle with a monotonic deadline.
    pub fn with_deadline(deadline: Instant) -> Self {
        Self {
            deadline: Some(deadline),
            ..Self::default()
        }
    }

    /// Requests cancellation. A historical call observes it between frames and phases.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(HistoryRequestError::Cancelled.into());
        }
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(HistoryRequestError::DeadlineExceeded.into());
        }
        Ok(())
    }
}

/// Bounds on building a view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryOptions {
    /// Bound on the estimated bytes of decoded document and vector state.
    pub max_state_bytes: usize,
}

impl Default for HistoryOptions {
    fn default() -> Self {
        Self {
            max_state_bytes: DEFAULT_MAX_STATE_BYTES,
        }
    }
}

/// The retained history of the live generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct HistoryBounds {
    pub oldest: JournalPosition,
    pub latest: JournalPosition,
}

/// What a wall-clock time resolved to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeResolution {
    pub position: JournalPosition,
    /// Effective time of the anchor frame; `None` for the empty start of a never-compacted
    /// journal.
    pub anchor_ms: Option<Millis>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum RevisionKind {
    Document,
    Vector,
}

/// One write of an id, live at some position of an interval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct HistoryRevision {
    pub kind: RevisionKind,
    pub id: String,
    /// The document version; `None` for vectors.
    pub version: Option<String>,
    /// The position after the frame that wrote it; `None` when older than the oldest
    /// retained position.
    pub written: Option<JournalPosition>,
    /// The position after the frame that replaced or deleted it, when within the interval.
    pub ended: Option<JournalPosition>,
    pub deleted: bool,
}

/// A frame's offsets and decoded, validated mutations.
struct Frame {
    next: usize,
    mutations: Vec<Mutation>,
}

/// The compaction lock and the generation it was checked against.
struct Pinned<'a> {
    _compaction: crate::core::sync::MutexGuard<'a, ()>,
    generation: String,
    end: usize,
    floor: usize,
}

impl WarmCore {
    /// The current end of the journal: a view there is the current state.
    pub fn journal_position(&self) -> JournalPosition {
        let _transaction = self.mutation_gate.read();
        let (generation, offset) = self.arena.checkpoint();
        JournalPosition {
            generation,
            offset: offset as u64,
        }
    }

    /// The oldest and latest positions a view can be opened at.
    pub fn history_bounds(&self) -> Result<HistoryBounds> {
        let pinned = self.pin_history(None)?;
        Ok(Self::pinned_bounds(&pinned))
    }

    fn pinned_bounds(pinned: &Pinned<'_>) -> HistoryBounds {
        HistoryBounds {
            oldest: pinned.position(pinned.floor),
            latest: pinned.position(pinned.end),
        }
    }

    /// The state at `at`, with the default bounds.
    pub fn history_view(&self, at: &JournalPosition) -> Result<HistoryView<'_>> {
        self.history_view_with(at, &HistoryOptions::default())
    }

    /// The state at `at`. Fails closed: a position that is not retained, not a frame boundary
    /// or past the end, and any frame that does not decode or validate, is an error.
    pub fn history_view_with(
        &self,
        at: &JournalPosition,
        options: &HistoryOptions,
    ) -> Result<HistoryView<'_>> {
        let pinned = self.pin_history(None)?;
        self.history_view_pinned(&pinned, at, options, None)
    }

    fn history_view_pinned(
        &self,
        pinned: &Pinned<'_>,
        at: &JournalPosition,
        options: &HistoryOptions,
        control: Option<&HistoryControl>,
    ) -> Result<HistoryView<'_>> {
        let target = pinned.check(at)?;
        let cached = self.history_cache.lock().get(&pinned.generation, target);
        if let Some((state, peak)) = cached {
            // A build fails exactly when its running estimate ever exceeds the bound.
            if peak > options.max_state_bytes {
                return Err(HistoryError::StateTooLarge {
                    limit: options.max_state_bytes,
                }
                .into());
            }
            return Ok(HistoryView {
                core: self,
                position: at.clone(),
                state,
            });
        }
        let mut state = State::new(options.max_state_bytes);
        if let Some(base) = self.history_base()? {
            state.start_from(&base, control)?;
        }
        let mut offset = 0;
        while offset < target {
            check_control(control)?;
            let frame = self.history_frame(offset)?;
            for mutation in &frame.mutations {
                state.apply(mutation)?;
            }
            offset = frame.next;
        }
        if offset != target {
            return Err(HistoryError::NotFrameBoundary {
                requested: at.clone(),
            }
            .into());
        }
        check_control(control)?;
        let mut documents = DocumentStore::default();
        documents.insert_batch(state.documents.into_values().collect())?;
        check_control(control)?;
        let built = Arc::new(ViewState {
            documents,
            vectors: state.vectors,
        });
        self.history_cache.lock().insert(CachedView {
            generation: pinned.generation.clone(),
            offset: target,
            bytes: state.bytes,
            peak: state.peak,
            state: Arc::clone(&built),
        });
        Ok(HistoryView {
            core: self,
            position: at.clone(),
            state: built,
        })
    }

    /// The live documents the journal holds, as its last frame leaves them. The caller holds
    /// the write lease.
    pub(super) fn journal_documents(&self) -> Result<BTreeMap<String, Arc<StoredDocument>>> {
        let mut state = State::new(usize::MAX);
        let mut offset = 0;
        while offset < self.arena.stats().used_bytes {
            let frame = self.history_frame(offset)?;
            for mutation in &frame.mutations {
                state.apply(mutation)?;
            }
            offset = frame.next;
        }
        Ok(state.documents)
    }

    /// Releases the views kept for reuse; views already returned are unaffected.
    pub fn clear_history_cache(&self) {
        self.history_cache.lock().clear();
    }

    /// Opts in to keeping up to 4 built views, within `bytes` of estimated document and vector
    /// state (their indexes are not counted), for reuse by later views at the same position.
    /// Off (`0`) by default; `0` also releases every kept view. See TIME-TRAVEL.md.
    pub fn set_history_cache_budget(&self, bytes: usize) {
        self.history_cache.lock().set_budget(bytes);
    }

    /// The position a wall-clock time (memory-API ingest milliseconds) maps to.
    pub fn resolve_history_time(&self, time_ms: Millis) -> Result<TimeResolution> {
        let pinned = self.pin_history(None)?;
        self.resolve_pinned(&pinned, time_ms, None)
    }

    /// The state as of a wall-clock time; see [`Self::resolve_history_time`].
    pub fn history_view_at_time(
        &self,
        time_ms: Millis,
        options: &HistoryOptions,
    ) -> Result<HistoryView<'_>> {
        let pinned = self.pin_history(None)?;
        let position = self.resolve_pinned(&pinned, time_ms, None)?.position;
        self.history_view_pinned(&pinned, &position, options, None)
    }

    /// Every document and raw-vector revision live at some position in `[from, to]`, ordered
    /// by id and then by when it was written. More than `limit` is an error, never a
    /// truncated list.
    pub fn history_revisions(
        &self,
        from: &JournalPosition,
        to: &JournalPosition,
        limit: usize,
    ) -> Result<Vec<HistoryRevision>> {
        self.history_revisions_controlled(from, to, limit, usize::MAX, None)
    }

    fn history_revisions_controlled(
        &self,
        from: &JournalPosition,
        to: &JournalPosition,
        limit: usize,
        max_state_bytes: usize,
        control: Option<&HistoryControl>,
    ) -> Result<Vec<HistoryRevision>> {
        if !(1..=MAX_REVISIONS).contains(&limit) {
            return Err(HistoryRequestError::Invalid(format!(
                "revision limit must be in 1..={MAX_REVISIONS}"
            ))
            .into());
        }
        let pinned = self.pin_history(control)?;
        let start = pinned.check(from)?;
        let end = pinned.check(to)?;
        if start > end {
            return Err(HistoryError::IntervalInverted {
                from: from.clone(),
                to: to.clone(),
            }
            .into());
        }
        let mut live: HashMap<(RevisionKind, String), (Option<String>, usize)> = HashMap::new();
        let mut derived: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut out = Vec::new();
        let mut bytes = 0;
        let mut offset = 0;
        let mut seen_start = start == 0;
        if let Some(base) = self.history_base()? {
            for info in base.document_infos() {
                check_control(control)?;
                let (info, _) = info?;
                let entry = revision_bytes(&info.id, Some(&info.version));
                grow(&mut bytes, max_state_bytes, entry, 0)?;
                live.insert((RevisionKind::Document, info.id), (Some(info.version), 0));
            }
        }
        while offset < end {
            check_control(control)?;
            let frame = self.history_frame(offset)?;
            let next = frame.next;
            let ended = |key: (RevisionKind, String),
                         deleted: bool,
                         live: &mut HashMap<_, (Option<String>, usize)>,
                         out: &mut Vec<HistoryRevision>,
                         bytes: &mut usize|
             -> Result<()> {
                if let Some((version, written)) = live.remove(&key) {
                    let entry = revision_bytes(&key.1, version.as_deref());
                    // Writes superseded inside this frame were never visible at a boundary.
                    if offset >= start && written <= offset {
                        anyhow::ensure!(
                            out.len() < limit,
                            HistoryError::TooManyRevisions { limit }
                        );
                        grow(
                            bytes,
                            max_state_bytes,
                            entry + 2 * pinned.generation.len(),
                            entry,
                        )?;
                        out.push(HistoryRevision {
                            kind: key.0,
                            id: key.1,
                            version,
                            written: (written > pinned.floor).then(|| pinned.position(written)),
                            ended: Some(pinned.position(next)),
                            deleted,
                        });
                    } else {
                        grow(bytes, max_state_bytes, 0, entry)?;
                    }
                }
                Ok(())
            };
            for mutation in &frame.mutations {
                match mutation {
                    Mutation::Document(document) => {
                        let key = (RevisionKind::Document, document.id.clone());
                        ended(key.clone(), false, &mut live, &mut out, &mut bytes)?;
                        grow(
                            &mut bytes,
                            max_state_bytes,
                            revision_bytes(&key.1, Some(&document.version)),
                            0,
                        )?;
                        live.insert(key, (Some(document.version.clone()), next));
                    }
                    Mutation::DeleteDocument { id } => {
                        ended(
                            (RevisionKind::Document, id.clone()),
                            true,
                            &mut live,
                            &mut out,
                            &mut bytes,
                        )?;
                    }
                    Mutation::Vector { id, .. } | Mutation::Delete { id } => {
                        if let Some(children) = derived.remove(id) {
                            grow(&mut bytes, max_state_bytes, 0, derived_bytes(id, &children))?;
                            for child in children {
                                ended(
                                    (RevisionKind::Vector, child),
                                    true,
                                    &mut live,
                                    &mut out,
                                    &mut bytes,
                                )?;
                            }
                        }
                        let key = (RevisionKind::Vector, id.clone());
                        let deleted = matches!(mutation, Mutation::Delete { .. });
                        ended(key.clone(), deleted, &mut live, &mut out, &mut bytes)?;
                        if !deleted {
                            grow(&mut bytes, max_state_bytes, revision_bytes(id, None), 0)?;
                            live.insert(key, (None, next));
                        }
                    }
                    Mutation::Derived { id, children } => {
                        let old = derived.get(id).map_or(0, |old| derived_bytes(id, old));
                        grow(
                            &mut bytes,
                            max_state_bytes,
                            derived_bytes(id, children),
                            old,
                        )?;
                        derived.insert(id.clone(), children.clone());
                    }
                    _ => {}
                }
            }
            offset = next;
            if offset == start {
                seen_start = true;
            }
            if offset >= start {
                anyhow::ensure!(
                    out.len() + live.len() <= limit,
                    HistoryError::TooManyRevisions { limit }
                );
            }
        }
        if !seen_start || offset != end {
            return Err(HistoryError::NotFrameBoundary {
                requested: if seen_start { to.clone() } else { from.clone() },
            }
            .into());
        }
        for ((kind, id), (version, written)) in live {
            grow(&mut bytes, max_state_bytes, pinned.generation.len(), 0)?;
            out.push(HistoryRevision {
                kind,
                id,
                version,
                written: (written > pinned.floor).then(|| pinned.position(written)),
                ended: None,
                deleted: false,
            });
        }
        anyhow::ensure!(out.len() <= limit, HistoryError::TooManyRevisions { limit });
        out.sort_by(|a, b| {
            (a.kind as u8, &a.id, a.written.as_ref().map(|p| p.offset)).cmp(&(
                b.kind as u8,
                &b.id,
                b.written.as_ref().map(|p| p.offset),
            ))
        });
        Ok(out)
    }

    /// Takes the compaction lock (no generation swap until it drops) and reads the live
    /// generation's end under the mutation gate.
    fn pin_history(&self, control: Option<&HistoryControl>) -> Result<Pinned<'_>> {
        let compaction = match control {
            None => self.compaction.lock(),
            Some(control) => loop {
                control.check()?;
                if let Some(guard) = self.compaction.try_lock() {
                    break guard;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            },
        };
        let (generation, end) = {
            let _transaction = self.mutation_gate.read();
            self.arena.checkpoint()
        };
        let floor = {
            let floor = self.history_floor.read();
            anyhow::ensure!(
                floor.0 == generation,
                "history floor names another generation"
            );
            floor.1
        };
        Ok(Pinned {
            _compaction: compaction,
            generation,
            end,
            floor,
        })
    }

    /// Where history starts in the generation just opened or published: offset 0 for a
    /// journal that was never compacted, else its current end (see TIME-TRAVEL.md).
    pub(super) fn initial_history_floor(&self) -> (String, usize) {
        let (generation, end) = self.arena.checkpoint();
        if generation.starts_with("gen-") {
            (generation, end)
        } else {
            (generation, 0)
        }
    }

    fn resolve_pinned(
        &self,
        pinned: &Pinned<'_>,
        time_ms: Millis,
        control: Option<&HistoryControl>,
    ) -> Result<TimeResolution> {
        let compacted = pinned.generation.starts_with("gen-");
        let mut anchor: Option<(usize, Option<Millis>)> = (!compacted).then_some((0, None));
        let mut high_water: Option<Millis> = None;
        if let Some(base) = self.history_base()? {
            for info in base.document_infos() {
                check_control(control)?;
                let (info, _) = info?;
                high_water = high_water.max(crate::core::memory_api::ingest_time(
                    &info.version,
                    &info.metadata,
                ));
            }
            match high_water {
                Some(stamp) if stamp > time_ms => {
                    return Err(HistoryError::NoTimeAnchor { time_ms }.into());
                }
                Some(stamp) => anchor = Some((0, Some(stamp))),
                None => {}
            }
        }
        let mut offset = 0;
        while offset < pinned.end {
            check_control(control)?;
            let frame = self.history_frame(offset)?;
            let mut stamps = frame
                .mutations
                .iter()
                .filter_map(|mutation| match mutation {
                    Mutation::Document(document) => {
                        crate::core::memory_api::ingest_time(&document.version, &document.metadata)
                    }
                    _ => None,
                });
            let first = stamps.next();
            if let Some(stamp) = first.map(|first| stamps.fold(first, Ord::max)) {
                let effective = high_water.map_or(stamp, |h| h.max(stamp));
                high_water = Some(effective);
                if effective > time_ms {
                    // Effective times never decrease: no later anchor can qualify. A compacted
                    // frame holds separate writes, so its first may still be early enough.
                    if anchor.is_none() && offset < pinned.floor && first <= Some(time_ms) {
                        anchor = Some((offset, None));
                    }
                    break;
                }
                anchor = Some((frame.next, Some(effective)));
            }
            offset = frame.next;
        }
        let Some((position, anchor_ms)) = anchor else {
            return Err(HistoryError::NoTimeAnchor { time_ms }.into());
        };
        if position < pinned.floor {
            return Err(HistoryError::BeforeRetained {
                requested: pinned.position(position),
                oldest: pinned.position(pinned.floor),
            }
            .into());
        }
        Ok(TimeResolution {
            position: pinned.position(position),
            anchor_ms,
        })
    }

    /// Reads, decrypts, decodes and validates the frame at `offset`, as replay does. The
    /// caller holds the compaction lock.
    fn history_frame(&self, offset: usize) -> Result<Frame> {
        let (data, _) = self
            .arena
            .read_frame(offset)
            .with_context(|| format!("cannot read journal frame at {offset}"))?;
        let payload = self
            .maybe_decrypt(data)
            .with_context(|| format!("cannot decrypt journal frame at {offset}"))?;
        let mutations: Vec<Mutation> =
            if let Some(json) = payload.strip_prefix(mutation::TRANSACTION_MAGIC) {
                serde_json::from_slice(json)
                    .with_context(|| format!("cannot decode journal frame at {offset}"))?
            } else if let Some(body) = journal::binary_body(&payload) {
                let mut decoder = journal::BinaryDecoder::new(body)
                    .with_context(|| format!("cannot decode journal frame at {offset}"))?;
                let mut mutations = Vec::new();
                while let Some(mutation) = decoder
                    .next_mutation()
                    .with_context(|| format!("cannot decode journal frame at {offset}"))?
                {
                    mutations.push(mutation);
                }
                mutations
            } else {
                anyhow::bail!("journal frame at {offset} has an unsupported transaction format");
            };
        for mutation in &mutations {
            self.validate_mutation(mutation)
                .with_context(|| format!("invalid mutation in journal frame at {offset}"))?;
        }
        let next = self.arena.next_offset(offset)?;
        anyhow::ensure!(next > offset, "journal frame at {offset} does not advance");
        Ok(Frame { next, mutations })
    }
}

fn check_control(control: Option<&HistoryControl>) -> Result<()> {
    control.map_or(Ok(()), HistoryControl::check)
}

impl Pinned<'_> {
    fn position(&self, offset: usize) -> JournalPosition {
        JournalPosition {
            generation: self.generation.clone(),
            offset: offset as u64,
        }
    }

    /// The offset of `at` if it is in the retained range of the live generation.
    fn check(&self, at: &JournalPosition) -> Result<usize> {
        if at.generation != self.generation {
            return Err(HistoryError::GenerationNotRetained {
                requested: at.clone(),
                oldest: self.position(self.floor),
                latest: self.position(self.end),
            }
            .into());
        }
        let offset = usize::try_from(at.offset).unwrap_or(usize::MAX);
        if offset > self.end {
            return Err(HistoryError::PastEnd {
                requested: at.clone(),
                latest: self.position(self.end),
            }
            .into());
        }
        if offset < self.floor {
            return Err(HistoryError::BeforeRetained {
                requested: at.clone(),
                oldest: self.position(self.floor),
            }
            .into());
        }
        Ok(offset)
    }
}

/// The document and raw-vector state being replayed. Documents are kept as the map of the
/// revisions live so far and indexed once, at the position: the intermediate index states a
/// one-frame-at-a-time replay builds are never observed by a view.
struct State {
    documents: BTreeMap<String, Arc<StoredDocument>>,
    sizes: HashMap<String, usize>,
    vectors: BTreeMap<String, EntangledHVec>,
    derived: BTreeMap<String, Vec<String>>,
    bytes: usize,
    /// The largest `bytes` reached.
    peak: usize,
    limit: usize,
    /// An empty store: view documents keep their text inline, so fingerprints read it the
    /// way a store without a text segment does.
    textless: DocumentStore,
}

fn document_bytes(document: &StoredDocument) -> usize {
    let chunks: usize = document
        .chunks
        .iter()
        .map(|chunk| {
            128 + chunk.id.len()
                + chunk.text.as_ref().map_or(0, String::len)
                + chunk.embedding.as_ref().map_or(0, |e| 4 * e.len())
                + 4 * chunk.vector.indices.len()
                + 24 * (&chunk.terms).into_iter().count()
        })
        .sum();
    256 + document.id.len() + document.version.len() + metadata_bytes(&document.metadata) + chunks
}

fn metadata_bytes(value: &serde_json::Value) -> usize {
    use serde_json::Value;
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        Value::String(text) => text.len(),
        Value::Array(values) => {
            values.len() * std::mem::size_of::<Value>()
                + values.iter().map(metadata_bytes).sum::<usize>()
        }
        Value::Object(object) => {
            640 + object
                .iter()
                .map(|(key, value)| 96 + key.len() + metadata_bytes(value))
                .sum::<usize>()
        }
    }
}

fn revision_bytes(id: &str, version: Option<&str>) -> usize {
    192 + id.len() + version.map_or(0, str::len)
}

fn derived_bytes(id: &str, children: &[String]) -> usize {
    128 + id.len() + children.iter().map(|child| 24 + child.len()).sum::<usize>()
}

fn vector_bytes(id: &str, vector: &EntangledHVec) -> usize {
    64 + id.len() + 4 * vector.indices.len()
}

/// Bounded state accounting shared by the view applier and the test oracle.
fn grow(bytes: &mut usize, limit: usize, add: usize, remove: usize) -> Result<()> {
    *bytes = bytes.saturating_sub(remove).saturating_add(add);
    if *bytes > limit {
        return Err(HistoryError::StateTooLarge { limit }.into());
    }
    Ok(())
}

/// The engine's rule for a deferred encoding (`install_deferred_encoding`): the revision
/// with the vectors installed, when they were computed for `current` while it still has
/// pending chunks; `None` when they do not apply.
fn encoded_revision(
    store: &DocumentStore,
    current: &StoredDocument,
    version: &str,
    fingerprint: u64,
    vectors: &[EntangledHVec],
) -> Result<Option<StoredDocument>> {
    let applicable = current.version == version
        && current.chunks.len() == vectors.len()
        && current
            .chunks
            .iter()
            .any(|chunk| chunk.vector_state == VectorState::Pending)
        && documents::document_fingerprint(store, current)? == Some(fingerprint);
    if !applicable {
        return Ok(None);
    }
    let mut encoded = current.clone();
    for (chunk, vector) in encoded.chunks.iter_mut().zip(vectors) {
        if chunk.vector_state == VectorState::Pending {
            chunk.vector = vector.clone();
            chunk.vector_state = VectorState::Encoded;
        }
    }
    Ok(Some(encoded))
}

impl State {
    fn new(limit: usize) -> Self {
        Self {
            documents: BTreeMap::new(),
            sizes: HashMap::new(),
            vectors: BTreeMap::new(),
            derived: BTreeMap::new(),
            bytes: 0,
            peak: 0,
            limit,
            textless: DocumentStore::default(),
        }
    }

    fn grow(&mut self, add: usize, remove: usize) -> Result<()> {
        grow(&mut self.bytes, self.limit, add, remove)?;
        self.peak = self.peak.max(self.bytes);
        Ok(())
    }

    fn remove_vector(&mut self, id: &str) -> Result<()> {
        if let Some(vector) = self.vectors.remove(id) {
            self.grow(0, vector_bytes(id, &vector))?;
        }
        Ok(())
    }

    fn remove_derived(&mut self, id: &str) -> Result<()> {
        if let Some(children) = self.derived.remove(id) {
            self.grow(0, derived_bytes(id, &children))?;
            for child in children {
                self.remove_vector(&child)?;
            }
        }
        Ok(())
    }

    /// Installs the documents of the checkpoint the generation begins with. Their size is
    /// bounded from below first, so a state far over the limit is refused before it is built.
    fn start_from(
        &mut self,
        base: &documents::ServingImage,
        control: Option<&HistoryControl>,
    ) -> Result<()> {
        let mut least = 0;
        for info in base.document_infos() {
            check_control(control)?;
            let (info, text) = info?;
            let size = 256 + info.id.len() + info.version.len() + 128 * info.chunk_count + text;
            grow(&mut least, self.limit, size, 0)?;
        }
        for document in base.hydrate(None)?.shared_values() {
            check_control(control)?;
            self.put_document(document)?;
        }
        Ok(())
    }

    fn put_document(&mut self, document: Arc<StoredDocument>) -> Result<()> {
        let size = document_bytes(&document);
        let old = self.sizes.insert(document.id.clone(), size).unwrap_or(0);
        self.grow(size, old)?;
        self.documents.insert(document.id.clone(), document);
        Ok(())
    }

    fn apply(&mut self, mutation: &Mutation) -> Result<()> {
        match mutation {
            Mutation::Document(document) => self.put_document(Arc::clone(document))?,
            Mutation::DeleteDocument { id } => {
                self.documents.remove(id);
                let old = self.sizes.remove(id).unwrap_or(0);
                self.grow(0, old)?;
            }
            Mutation::EncodeDocument {
                id,
                version,
                fingerprint,
                vectors,
            } => {
                let Some(current) = self.documents.get(id) else {
                    return Ok(());
                };
                if let Some(encoded) =
                    encoded_revision(&self.textless, current, version, *fingerprint, vectors)?
                {
                    self.put_document(Arc::new(encoded))?;
                }
            }
            Mutation::Vector { id, vector } => {
                self.remove_derived(id)?;
                self.remove_vector(id)?;
                self.grow(vector_bytes(id, vector), 0)?;
                self.vectors.insert(id.clone(), vector.clone());
            }
            Mutation::Delete { id } => {
                self.remove_derived(id)?;
                self.remove_vector(id)?;
            }
            Mutation::Derived { id, children } => {
                let old = self.derived.get(id).map_or(0, |old| derived_bytes(id, old));
                self.grow(derived_bytes(id, children), old)?;
                self.derived.insert(id.clone(), children.clone());
            }
            // Meaning memory, relations, the audit queue and the bookmark are not part of a view.
            _ => {}
        }
        Ok(())
    }
}

/// A built view's indexed documents and raw vectors.
struct ViewState {
    documents: DocumentStore,
    vectors: BTreeMap<String, EntangledHVec>,
}

struct CachedView {
    generation: String,
    offset: usize,
    /// The estimate at the position, and the largest reached building it.
    bytes: usize,
    peak: usize,
    state: Arc<ViewState>,
}

/// Views built in the live generation, least recently used first. Positions are immutable
/// within a generation, so a view at the same `(generation, offset)` is the same state; the
/// cache is emptied before any compaction publishes.
#[derive(Default)]
pub(super) struct ViewCache {
    entries: Vec<CachedView>,
    /// Bound on the kept views' estimated state; `0`, the default, keeps none.
    budget: usize,
}

impl ViewCache {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
        self.evict();
    }

    fn evict(&mut self) {
        while self.entries.len() > CACHED_VIEWS
            || self.entries.iter().map(|entry| entry.bytes).sum::<usize>() > self.budget
        {
            self.entries.remove(0);
        }
    }

    fn get(&mut self, generation: &str, offset: usize) -> Option<(Arc<ViewState>, usize)> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.offset == offset && entry.generation == generation)?;
        let entry = self.entries.remove(index);
        let found = (Arc::clone(&entry.state), entry.peak);
        self.entries.push(entry);
        Some(found)
    }

    fn insert(&mut self, view: CachedView) {
        if view.bytes > self.budget {
            return;
        }
        self.entries
            .retain(|entry| entry.generation == view.generation && entry.offset != view.offset);
        self.entries.push(view);
        self.evict();
    }
}

/// The document and raw-vector state at one journal position. Read-only; every read fails
/// with [`HistoryError::Compacted`] once the store has compacted since the view was built.
pub struct HistoryView<'a> {
    core: &'a WarmCore,
    position: JournalPosition,
    state: Arc<ViewState>,
}

impl HistoryView<'_> {
    pub fn position(&self) -> &JournalPosition {
        &self.position
    }

    /// Holds the compaction lock for one read, after checking the view's generation is live.
    fn live(&self) -> Result<crate::core::sync::MutexGuard<'_, ()>> {
        let guard = self.core.compaction.lock();
        if self.core.arena.checkpoint().0 != self.position.generation {
            return Err(HistoryError::Compacted.into());
        }
        Ok(guard)
    }

    pub fn get_document(&self, id: &str) -> Result<Option<DocumentRecord>> {
        let _live = self.live()?;
        self.read_document(id)
    }

    fn read_document(&self, id: &str) -> Result<Option<DocumentRecord>> {
        documents::get_record(&self.state.documents, id)?
            .map(|record| record.read().1)
            .transpose()
    }

    /// Up to `limit` documents with ids at or after `from`, in id order.
    pub fn list_documents(&self, from: Option<&str>, limit: usize) -> Result<Vec<DocumentRecord>> {
        let _live = self.live()?;
        documents::list_records(&self.state.documents, from, limit)?
            .into_iter()
            .map(|record| record.read().1)
            .collect()
    }

    pub fn document_count(&self) -> Result<usize> {
        let _live = self.live()?;
        Ok(documents::count(&self.state.documents))
    }

    /// Document search over the historical state: the built-in lexical and exact dense path.
    pub fn search_documents(
        &self,
        text: &str,
        options: &SearchOptions,
    ) -> Result<Vec<DocumentResult>> {
        let _live = self.live()?;
        self.search(text, options)
    }

    fn search(&self, text: &str, options: &SearchOptions) -> Result<Vec<DocumentResult>> {
        let prepared = documents::prepare_search_with(
            text,
            &self.core.with_store_bm25(options),
            self.core
                .config
                .embedding_space
                .as_ref()
                .map(|s| s.dimensions),
            self.core.analyzer,
        )
        .map_err(|error| HistoryRequestError::Invalid(error.to_string()))?;
        let captured = documents::capture_search(&self.state.documents, vec![prepared]);
        documents::execute_search(&captured, 0)
    }

    pub fn get_vector(&self, id: &str) -> Result<Option<EntangledHVec>> {
        let _live = self.live()?;
        Ok(self.state.vectors.get(id).cloned())
    }

    /// Ids of the raw vectors, sorted.
    pub fn vector_ids(&self) -> Result<Vec<String>> {
        let _live = self.live()?;
        Ok(self.state.vectors.keys().cloned().collect())
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
