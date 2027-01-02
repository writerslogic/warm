// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! `remember` and `forget`.

use anyhow::Result;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

use super::stamp::{stable_hash, Names, Placement, Stamp, KEY};
use super::types::*;
use super::{FactView, IdConflict, Memory, MemoryError};
use crate::core::documents::{chunk_document, DocumentInput};

const MAX_BATCH: usize = 4096;
const WRITE_ATTEMPTS: usize = 16;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const CHUNK_WORDS: u32 = 4096;
const MAX_ID_BYTES: usize = 4096;
const MAX_LABEL_BYTES: usize = 1024;
const MAX_LABELS: usize = 256;
const MAX_LINKS: usize = 256;
const MAX_SESSION_BYTES: usize = 256;
/// Caller-supplied embedding values in one `remember` call, the per-document cap of
/// document ingest.
pub(super) const MAX_BATCH_EMBEDDING_VALUES: usize = 1_048_576;

/// One input after validation and policy resolution.
struct Planned {
    id: String,
    input: RememberInput,
    stamp: Stamp,
    /// The identical fact was already stored.
    idempotent: bool,
    /// The stored fact this one overwrites under `IdConflict::Replace`.
    replaces: bool,
    /// The overwritten fact's stamp, when the replaced document was a memory fact.
    previous: Option<Stamp>,
    document: Option<DocumentInput>,
}

/// Stores the stamp where it fits and returns the document version to use: the compact
/// stamp, or none (the engine default) when it went to the `_mem` metadata key.
fn apply_placement(stamp: &Stamp, metadata: &mut Value) -> Option<String> {
    if let Some(map) = metadata.as_object_mut() {
        map.remove(KEY);
    }
    match stamp.placement() {
        Placement::Version(version) => Some(version),
        Placement::Metadata(value) => {
            metadata[KEY] = value;
            None
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && !id.chars().any(char::is_control)
        && !id.starts_with("hms:")
}

fn label(value: &str, what: &str) -> Result<String> {
    let value = value.trim();
    check!(
        !value.is_empty() && value.len() <= MAX_LABEL_BYTES && !value.contains('\0'),
        "{what} must contain 1..={MAX_LABEL_BYTES} bytes"
    );
    Ok(value.to_owned())
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn check_entities(entities: &[String]) -> Result<()> {
    check!(
        entities.len() <= MAX_LABELS,
        "at most {MAX_LABELS} entities"
    );
    Ok(())
}

impl Names {
    /// Trims the names, drops repeats and checks their sizes.
    pub fn new(subject: Option<&str>, aliases: &[String], entities: &[String]) -> Result<Self> {
        let unique = |names: &[String], what: &str| {
            let mut list = Vec::new();
            for name in names {
                push_unique(&mut list, label(name, what)?);
            }
            anyhow::Ok(list)
        };
        let names = Self {
            subject: subject.map(|s| label(s, "subject")).transpose()?,
            aliases: unique(aliases, "alias")?,
            entities: unique(entities, "entity")?,
        };
        check!(
            names.aliases.is_empty() || names.subject.is_some(),
            "aliases need a subject"
        );
        check!(
            names.aliases.len() <= MAX_LABELS,
            "at most {MAX_LABELS} aliases"
        );
        check_entities(&names.entities)?;
        Ok(names)
    }
}

fn time_part(value: Option<Millis>) -> Vec<u8> {
    value.map_or_else(|| b"-".to_vec(), |v| v.to_string().into_bytes())
}

/// Says which entry of a call a turn's error belongs to.
fn name_turn(error: anyhow::Error, is_turn: bool, index: usize) -> anyhow::Error {
    if !is_turn {
        return error;
    }
    match error.downcast::<MemoryError>() {
        Ok(MemoryError::Invalid(message)) => {
            MemoryError::Invalid(format!("turn {index}: {message}")).into()
        }
        Ok(MemoryError::Conflict(message)) => {
            MemoryError::Conflict(format!("turn {index}: {message}")).into()
        }
        Ok(other) => other.into(),
        Err(error) => error,
    }
}

impl Memory {
    /// Checks a caller-supplied embedding against the store's embedding space and returns
    /// its length: the space must exist, the dimension must match, every value must be finite
    /// and the vector must not be all zeros. `what` names the field in the error.
    pub(super) fn check_embedding(&self, values: &[f64], what: &str) -> Result<usize> {
        let Some(space) = self.core.embedding_space() else {
            invalid!(
                "{what} needs a store embedding space: open the store with embedding dimensions \
                 or an installed embedder"
            );
        };
        check!(
            values.len() == space.dimensions,
            "{what} has {} values; the store's embedding space has {} dimensions",
            values.len(),
            space.dimensions
        );
        check!(
            values.iter().all(|value| value.is_finite()),
            "{what} must hold only finite values"
        );
        check!(
            values.iter().any(|value| *value != 0.0),
            "{what} must not be all zeros"
        );
        Ok(values.len())
    }

    /// Remembers one fact. See [`Memory::remember_many`].
    pub fn remember(&self, input: RememberInput) -> Result<Remembered> {
        let mut outcomes = self.remember_many(vec![input])?;
        Ok(outcomes.remove(0))
    }

    /// Remembers consecutive turns of one conversation in one atomic transaction: every turn
    /// is stored or none is. Turn `i` takes position `startPosition + i`, and a longer
    /// conversation is appended by later calls. A turn without an id gets one derived from its
    /// session and position, so a retried call stores each turn once, and different content
    /// at a stored position is a conflict (or replaces it, under `IdConflict::Replace`).
    pub fn remember_conversation(&self, batch: TurnBatch) -> Result<Vec<Remembered>> {
        self.remember_conversation_with_limit(batch, None)
    }

    pub(super) fn remember_conversation_with_limit(
        &self,
        batch: TurnBatch,
        limit: Option<u64>,
    ) -> Result<Vec<Remembered>> {
        let TurnBatch {
            session_id,
            start_position,
            turns,
        } = batch;
        check!(
            !turns.is_empty() && turns.len() <= MAX_BATCH,
            "turns must contain 1..={MAX_BATCH} entries"
        );
        let start = start_position.unwrap_or(0);
        check!(
            u32::try_from(turns.len() - 1)
                .ok()
                .and_then(|last| start.checked_add(last))
                .is_some(),
            "the last position must be at most {}",
            u32::MAX
        );
        let inputs = turns
            .into_iter()
            .zip(start..=u32::MAX)
            .map(|(turn, position)| RememberInput {
                turn: Some(Turn {
                    session_id: session_id.clone(),
                    position,
                    role: turn.role,
                }),
                id: turn.id,
                text: turn.text,
                event_time: turn.event_time,
                metadata: turn.metadata,
                entities: turn.entities,
                embedding: turn.embedding,
                source_uri: turn.source_uri,
                ..RememberInput::default()
            })
            .collect();
        self.remember_many_with_limit(inputs, limit)
    }

    /// Remembers facts in one atomic transaction: every fact is stored or none is. Later
    /// inputs see earlier ones for supersession. Retrying a call is safe: a fact whose id and
    /// content already match is reported with `created: false` and stored once. Without an
    /// explicit id the id is a hash of the content, so a retried call is still idempotent.
    pub fn remember_many(&self, inputs: Vec<RememberInput>) -> Result<Vec<Remembered>> {
        self.remember_many_with_limit(inputs, None)
    }

    pub(super) fn remember_many_with_limit(
        &self,
        inputs: Vec<RememberInput>,
        limit: Option<u64>,
    ) -> Result<Vec<Remembered>> {
        check!(
            !inputs.is_empty() && inputs.len() <= MAX_BATCH,
            "remember requires 1..={MAX_BATCH} facts"
        );
        let mut embedded = 0usize;
        for input in &inputs {
            if let Some(embedding) = &input.embedding {
                embedded += self.check_embedding(embedding, "embedding")?;
            }
        }
        check!(
            embedded <= MAX_BATCH_EMBEDDING_VALUES,
            "a remember call carries at most {MAX_BATCH_EMBEDDING_VALUES} embedding values; \
             remember the facts in smaller batches"
        );
        let now = self.clock.now_millis();
        for _ in 0..WRITE_ATTEMPTS {
            let Some(before) = self.planning_revision()? else {
                continue;
            };
            match self.remember_at_revision_with_limit(inputs.clone(), now, before, limit) {
                Ok(Some(outcomes)) => return Ok(outcomes),
                Ok(None) => {}
                Err(error) => return Err(error),
            }
        }
        Err(MemoryError::Concurrent(
            "memory changed while planning remember; retry the operation".into(),
        )
        .into())
    }

    pub(super) fn remember_at_revision(
        &self,
        inputs: Vec<RememberInput>,
        now: Millis,
        before: u64,
    ) -> Result<Option<Vec<Remembered>>> {
        self.remember_at_revision_with_limit(inputs, now, before, None)
    }

    fn remember_at_revision_with_limit(
        &self,
        inputs: Vec<RememberInput>,
        now: Millis,
        before: u64,
        limit: Option<u64>,
    ) -> Result<Option<Vec<Remembered>>> {
        check!(
            !inputs.is_empty() && inputs.len() <= MAX_BATCH,
            "remember requires 1..={MAX_BATCH} facts"
        );
        let planning = (|| -> Result<Option<Vec<Planned>>> {
            if self.index.read().revision != Some(before) {
                return Ok(None);
            }
            let mut planned: Vec<Planned> = Vec::with_capacity(inputs.len());
            let mut seen = HashSet::with_capacity(inputs.len());
            let mut positions = HashSet::new();
            for (index, input) in inputs.into_iter().enumerate() {
                let turn = input.turn.clone();
                let fact = match self.plan_one(&planned, input, now) {
                    Ok(fact) => fact,
                    Err(error) => return Err(name_turn(error, turn.is_some(), index)),
                };
                if let Some(turn) = turn {
                    if !positions.insert((turn.session_id, turn.position)) {
                        return Err(MemoryError::Conflict(format!(
                            "turn {index}: position {} appears twice in one call",
                            turn.position
                        ))
                        .into());
                    }
                }
                check!(
                    seen.insert(fact.id.clone()),
                    "fact id {:?} appears twice in one call",
                    fact.id
                );
                planned.push(fact);
            }
            Ok(Some(planned))
        })();
        let mut planned = match planning {
            Ok(Some(planned)) => planned,
            Ok(None) => return Ok(None),
            Err(_) if self.core.revision() != before => return Ok(None),
            Err(error) => return Err(error),
        };
        if let Some(limit) = limit {
            let new = planned
                .iter()
                .filter(|fact| !fact.idempotent && !fact.replaces)
                .count() as u64;
            let count = self.core.document_count() as u64 + self.core.experience_units();
            if !self.core.memory_revision_matches(before) {
                return Ok(None);
            }
            if new > 0 && count.saturating_add(new) > limit {
                return Err(super::DocumentQuotaExceeded { limit }.into());
            }
        }
        let documents: Vec<DocumentInput> = planned
            .iter_mut()
            .filter_map(|fact| fact.document.take())
            .collect();
        let changed = !documents.is_empty();
        if !self
            .core
            .change_memory_documents(documents, &[], before, self.encode_mode())?
        {
            return Ok(None);
        }
        let written: Vec<&Planned> = planned.iter().filter(|fact| !fact.idempotent).collect();
        if !written.is_empty() {
            self.settle(before, u64::from(changed), |index| {
                // Other facts' stamps can name a replaced fact; when the index links it to
                // anything, only a rebuild from the store reproduces those links. An
                // unlinked one is updated in place: its old stamp out, the new one in.
                let linked = written.iter().any(|fact| {
                    fact.replaces
                        && (!index.edges(&fact.id).is_empty()
                            || !index.direct_predecessors(&fact.id).is_empty())
                });
                if linked {
                    return false;
                }
                for fact in &written {
                    if let Some(old) = &fact.previous {
                        index.remove(&fact.id, old);
                    }
                }
                let batch: HashMap<&str, (Millis, Millis)> = written
                    .iter()
                    .map(|f| (f.id.as_str(), (f.stamp.effective_from(), f.stamp.ingest)))
                    .collect();
                for fact in &written {
                    let lookup = |id: &str| {
                        batch.get(id).copied().or_else(|| {
                            fact.stamp
                                .subject
                                .as_deref()
                                .and_then(|subject| index.member(subject, id))
                        })
                    };
                    // `lookup` borrows the index immutably, so resolve before inserting.
                    let known: HashMap<String, (Millis, Millis)> = fact
                        .stamp
                        .superseded_by
                        .iter()
                        .filter_map(|id| lookup(id).map(|times| (id.clone(), times)))
                        .collect();
                    index.insert(&fact.id, &fact.stamp, &|id| known.get(id).copied());
                }
                true
            });
        }
        let outcomes: Vec<Remembered> = planned
            .iter()
            .map(|fact| Remembered {
                id: fact.id.clone(),
                created: !fact.idempotent,
                supersedes: fact.stamp.supersedes.clone(),
                superseded_by: fact.stamp.superseded_by.clone(),
                ingest_time: fact.stamp.ingest,
            })
            .collect();
        if let Some(observer) = &self.observer {
            for (fact, outcome) in planned.iter().zip(&outcomes) {
                if outcome.created {
                    observer.on_remembered(outcome, &fact.input);
                }
            }
        }
        Ok(Some(outcomes))
    }

    fn plan_one(
        &self,
        earlier: &[Planned],
        mut input: RememberInput,
        now: Millis,
    ) -> Result<Planned> {
        check!(
            !input.text.trim().is_empty() && input.text.len() <= MAX_TEXT_BYTES,
            "text must contain 1..={MAX_TEXT_BYTES} bytes"
        );
        if let (Some(from), Some(to)) = (input.valid_from, input.valid_to) {
            check!(from < to, "validFrom must be before validTo");
        }
        let user_metadata = match input.metadata.take() {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map,
            Some(_) => invalid!("metadata must be a JSON object"),
        };
        check!(
            !user_metadata.contains_key(KEY),
            "metadata key {KEY:?} is reserved"
        );
        let Names {
            subject,
            aliases,
            mut entities,
        } = Names::new(
            input.subject.as_deref(),
            input.aliases.as_deref().unwrap_or_default(),
            input.entities.as_deref().unwrap_or_default(),
        )?;
        if let Some(extractor) = &self.entities {
            for entity in extractor.entities(&input.text) {
                if let Ok(entity) = label(&entity, "entity") {
                    push_unique(&mut entities, entity);
                }
            }
        }
        check_entities(&entities)?;
        let mut explicit = Vec::new();
        for id in input.supersedes.iter().flatten() {
            check!(valid_id(id), "supersedes holds an invalid fact id");
            push_unique(&mut explicit, id.clone());
        }
        explicit.sort_unstable();
        check!(
            explicit.len() <= MAX_LINKS,
            "at most {MAX_LINKS} supersedes"
        );
        if let Some(turn) = &input.turn {
            let session = &turn.session_id;
            check!(
                !session.is_empty()
                    && session.len() <= MAX_SESSION_BYTES
                    && !session.chars().any(char::is_control),
                "sessionId must be 1..={MAX_SESSION_BYTES} bytes without control characters"
            );
        }
        let metadata_bytes = serde_json::to_vec(&user_metadata)?;
        let embedding_bytes: Vec<u8> = input
            .embedding
            .iter()
            .flatten()
            .flat_map(|value| value.to_bits().to_le_bytes())
            .collect();
        let times = [input.event_time, input.valid_from, input.valid_to].map(time_part);
        let (old_ids, names) = (explicit.join("\u{1}"), entities.join("\u{1}"));
        let mut parts: Vec<&[u8]> = vec![
            input.text.as_bytes(),
            &metadata_bytes,
            &times[0],
            &times[1],
            &times[2],
            subject.as_deref().unwrap_or("").as_bytes(),
            old_ids.as_bytes(),
            names.as_bytes(),
            input.source_uri.as_deref().unwrap_or("").as_bytes(),
            &embedding_bytes,
        ];
        // A part is added only for a turn, so other facts keep their ids and retries.
        let position = input
            .turn
            .as_ref()
            .map(|turn| turn.position.to_string())
            .unwrap_or_default();
        if let Some(turn) = &input.turn {
            parts.extend([
                b"turn".as_slice(),
                turn.session_id.as_bytes(),
                position.as_bytes(),
                turn.role.name().as_bytes(),
            ]);
        }
        let other_names = aliases.join("\u{1}");
        if !aliases.is_empty() {
            parts.extend([b"aliases".as_slice(), other_names.as_bytes()]);
        }
        let hash = stable_hash(&parts);
        let id = match input.id.as_deref() {
            Some(id) => {
                check!(
                    valid_id(id),
                    "id must be 1..={MAX_ID_BYTES} bytes, without control characters or the \"hms:\" prefix"
                );
                id.to_owned()
            }
            None => match &input.turn {
                Some(turn) => super::default_turn_id(&turn.session_id, turn.position),
                None => format!("mem:{hash}"),
            },
        };
        check!(!explicit.contains(&id), "a fact cannot supersede itself");

        let mut replaces = false;
        let mut previous = None;
        let mut idempotent_stamp = None;
        if let Some(info) = self.core.get_document_info(&id)? {
            match Stamp::from_parts(&info.version, &info.metadata) {
                Some(stamp) if stamp.hash.as_deref() == Some(hash.as_str()) => {
                    idempotent_stamp = Some(stamp);
                }
                existing => {
                    if self.config.on_id_conflict != IdConflict::Replace {
                        return Err(MemoryError::Conflict(format!(
                            "fact {id:?} already exists with different content; use another id \
                             or set onIdConflict to \"replace\""
                        ))
                        .into());
                    }
                    check!(
                        existing.is_some() || self.index.read().edges(&id).is_empty(),
                        "document {id:?} is not a memory fact and is superseded by others"
                    );
                    replaces = true;
                    previous = existing;
                }
            }
        }
        if let Some(stamp) = idempotent_stamp {
            return Ok(Planned {
                id,
                input,
                stamp,
                idempotent: true,
                replaces: false,
                previous: None,
                document: None,
            });
        }

        if let Some(turn) = &input.turn {
            let index = self.index.read();
            let other = index
                .occupant(&turn.session_id, turn.position)
                .filter(|other| *other != id);
            if let Some(other) = other {
                return Err(MemoryError::Conflict(format!(
                    "position {} of session {:?} holds turn {other:?}",
                    turn.position, turn.session_id
                ))
                .into());
            }
        }

        for old in &explicit {
            check!(
                self.core.has_document(old) || earlier.iter().any(|fact| &fact.id == old),
                "cannot supersede unknown fact {old:?}"
            );
        }
        let mut supersedes = explicit;
        let mut superseded_by: Vec<String> = Vec::new();
        if self.supersession_active {
            if let Some(subject) = &subject {
                let mut group: Vec<FactView> = self
                    .index
                    .read()
                    .members(subject)
                    .into_iter()
                    .filter(|member| member.id != id)
                    .map(|member| FactView {
                        id: member.id,
                        subject: Some(subject.clone()),
                        effective_from: member.effective,
                        ingest_time: member.ingest,
                    })
                    .collect();
                for fact in earlier
                    .iter()
                    .filter(|f| f.stamp.subject.as_ref() == Some(subject))
                {
                    group.retain(|member| member.id != fact.id);
                    group.push(FactView {
                        id: fact.id.clone(),
                        subject: Some(subject.clone()),
                        effective_from: fact.stamp.effective_from(),
                        ingest_time: fact.stamp.ingest,
                    });
                }
                group.sort_by(|a, b| {
                    (a.effective_from, a.ingest_time, &a.id).cmp(&(
                        b.effective_from,
                        b.ingest_time,
                        &b.id,
                    ))
                });
                let incoming = FactView {
                    id: id.clone(),
                    subject: Some(subject.clone()),
                    effective_from: input.valid_from.or(input.event_time).unwrap_or(now),
                    ingest_time: now,
                };
                let resolution = self.supersession.resolve(&incoming, &group);
                for linked in resolution
                    .supersedes
                    .iter()
                    .chain(&resolution.superseded_by)
                {
                    check!(
                        group.iter().any(|member| &member.id == linked),
                        "supersession policy returned {linked:?}, which is not a stored fact of subject {subject:?}"
                    );
                }
                for old in resolution.supersedes {
                    push_unique(&mut supersedes, old);
                }
                for newer in resolution.superseded_by {
                    push_unique(&mut superseded_by, newer);
                }
                supersedes.sort_unstable();
                superseded_by.sort_unstable();
            }
        }
        for old in &supersedes {
            check!(
                !self.index.read().supersedes_transitively(old, &id),
                "superseding {old:?} would make a cycle"
            );
        }
        for newer in &superseded_by {
            check!(
                !self.index.read().supersedes_transitively(&id, newer),
                "being superseded by {newer:?} would make a cycle"
            );
        }

        let stamp = Stamp {
            ingest: now,
            event: input.event_time,
            valid_from: input.valid_from,
            valid_to: input.valid_to,
            subject,
            supersedes,
            superseded_by,
            entities,
            aliases,
            hash: Some(hash),
            turn: input.turn.clone(),
        };
        let mut metadata = Value::Object(user_metadata);
        let version = apply_placement(&stamp, &mut metadata);
        let document = DocumentInput {
            id: id.clone(),
            text: input.text.clone(),
            source_uri: input.source_uri.clone(),
            version,
            metadata: Some(metadata),
            chunk_words: Some(CHUNK_WORDS),
            overlap_words: Some(0),
            store_text: Some(true),
            embeddings: input.embedding.clone().map(|embedding| vec![embedding]),
            title_weight: None,
        };
        let chunks = chunk_document(&document)
            .map_err(|e| MemoryError::Invalid(format!("invalid fact: {e}")))?;
        check!(
            chunks.len() == 1,
            "text must fit one chunk of at most {CHUNK_WORDS} words; remember it as several facts"
        );
        Ok(Planned {
            id,
            input,
            stamp,
            idempotent: false,
            replaces,
            previous,
            document: Some(document),
        })
    }

    /// Removes facts. Idempotent: repeating a call removes nothing more. Removal is one
    /// journal transaction per 4096 facts (1024 with auditing on, which commits one audit
    /// record per fact in the same transaction), so a crash between transactions leaves a prefix
    /// removed and the same call finishes the rest.
    ///
    /// Without `include_chain` only the matched facts go, and a removed successor makes its
    /// predecessor current again. The text segment is zeroed and synced before this returns.
    ///
    /// With `purge` (the default) the delete is also recorded durably as a purge before it
    /// commits, so a crash cannot leave the deleted text without an obligation to erase it.
    /// With `synchronous` the store then compacts and overwrites what the compaction replaced
    /// before returning (`purged` is `true`: no current file of the store holds the deleted
    /// text; blocks freed earlier are not overwritten unless
    /// [`WarmConfig::scrub_every_compaction`](crate::core::WarmConfig) was set, see
    /// `docs/reference/deletion-semantics.md`). Otherwise the
    /// scrub is deferred: it runs when `DEFERRED_BATCH` purges are waiting, at the next
    /// `compact`, `compact_scrubbing` or writable open, whichever comes first, and covers every
    /// deferred purge at once (`purged` is `false` unless this call ran it). Without `purge`
    /// the journal keeps the deleted frames until some later compaction.
    pub fn forget(&self, scope: &ForgetScope, options: &ForgetOptions) -> Result<ForgetReport> {
        if let ForgetScope::Episode { episode } = scope {
            return self.forget_episode(episode, options);
        }
        let mut completed = BTreeSet::new();
        for _ in 0..WRITE_ATTEMPTS {
            let Some(before) = self.planning_revision()? else {
                continue;
            };
            match self.forget_at_revision(scope, options, before, &mut completed) {
                Ok(Some(report)) => return Ok(report),
                Ok(None) => {}
                Err(error) => return Err(error),
            }
        }
        Err(MemoryError::Concurrent(
            "memory changed during forgetting; retry to finish any committed prefix".into(),
        )
        .into())
    }

    /// Ends a purge whose deletes committed: scrubs now when asked to, otherwise leaves the
    /// durable ticket for the next scrubbing compaction. Whether the text is erased.
    fn end_purge(&self, ticket: crate::core::PurgeTicket, options: &ForgetOptions) -> Result<bool> {
        if options.synchronous {
            self.core.finish_purge(ticket)?;
            Ok(true)
        } else {
            self.core.defer_purge(ticket)
        }
    }

    pub(super) fn forget_at_revision(
        &self,
        scope: &ForgetScope,
        options: &ForgetOptions,
        before: u64,
        completed: &mut BTreeSet<String>,
    ) -> Result<Option<ForgetReport>> {
        let mut ids = self.resolve_scope(scope)?;
        if options.include_chain {
            let index = self.index.read();
            let mut chained = BTreeSet::new();
            for id in &ids {
                chained.extend(index.component(id));
            }
            ids = chained;
        }
        let mut stamps: Vec<(String, Stamp)> = Vec::new();
        for id in &ids {
            if let Some(info) = self.core.get_document_info(id)? {
                stamps.push((
                    id.clone(),
                    Stamp::from_parts(&info.version, &info.metadata).unwrap_or_default(),
                ));
            }
        }
        let forgotten: Vec<String> = stamps.iter().map(|(id, _)| id.clone()).collect();
        if options.dry_run || forgotten.is_empty() {
            if !self.core.memory_revision_matches(before) {
                return Ok(None);
            }
            let forgotten = if options.dry_run {
                forgotten
            } else {
                completed.iter().cloned().collect()
            };
            let purged = if !options.dry_run && !completed.is_empty() {
                crate::core::error::after_commit(
                    "forgotten-text synchronization",
                    self.core.sync_text_segment(),
                )?;
                let purged = if options.purge {
                    // The deletes are already committed (an earlier attempt), so the purge
                    // can be marked and ended in one step.
                    let ticket = self.core.mark_purge_pending()?;
                    crate::core::error::after_commit(
                        "forgotten-data purge",
                        self.end_purge(ticket, options),
                    )?
                } else {
                    false
                };
                if let Some(observer) = &self.observer {
                    observer.on_forgotten(&forgotten);
                }
                purged
            } else {
                false
            };
            return Ok(Some(ForgetReport {
                forgotten,
                dry_run: options.dry_run,
                purged,
            }));
        }
        let ticket = if options.purge {
            // Durable before the first delete commits, so a crash from here on is finished by
            // the next open.
            Some(self.core.mark_purge_pending()?)
        } else {
            None
        };
        let rewrites = self.bridge_survivors(&forgotten)?;
        let mut revision = before;
        let mut commits = 0;
        // Survivors are re-linked before anything is deleted: a crash between the two leaves
        // extra but valid links, and the same call finishes the job.
        for batch in rewrites.chunks(MAX_BATCH) {
            if !self.core.change_memory_documents(
                batch.to_vec(),
                &[],
                revision,
                self.encode_mode(),
            )? {
                return Ok(None);
            }
            revision = revision.wrapping_add(1);
            commits += 1;
        }
        // The text is still erased when the audit log cannot be written; the error comes last.
        let mut undelivered = None;
        for batch in forgotten.chunks(self.core.forget_batch()) {
            let Some(done) = self.core.forget_memory_documents(batch, revision)? else {
                return Ok(None);
            };
            completed.extend(batch.iter().cloned());
            revision = revision.wrapping_add(done.advanced);
            commits += done.advanced;
            undelivered = done.undelivered;
            if undelivered.is_some() {
                break;
            }
        }
        crate::core::error::after_commit(
            "forgotten-text synchronization",
            self.core.sync_text_segment(),
        )?;
        if rewrites.is_empty() && undelivered.is_none() {
            self.settle(before, commits, |index| {
                for (id, stamp) in &stamps {
                    index.remove(id, stamp);
                }
                true
            });
        } else {
            self.index.write().revision = None;
        }
        let mut purged = false;
        if ticket.is_none() {
            if let Some(error) = undelivered {
                return Err(error);
            }
        } else if let Some(ticket) = ticket {
            let ended = crate::core::error::after_commit(
                "forgotten-data purge",
                self.end_purge(ticket, options),
            );
            if let Some(error) = undelivered {
                return Err(error);
            }
            purged = ended?;
            if purged {
                self.index.write().revision = None;
            }
        }
        let forgotten: Vec<String> = completed.iter().cloned().collect();
        if let Some(observer) = &self.observer {
            observer.on_forgotten(&forgotten);
        }
        Ok(Some(ForgetReport {
            forgotten,
            dry_run: false,
            purged,
        }))
    }

    /// Rewrites of the surviving facts whose links run through facts about to be removed, so
    /// that removing a fact from the middle of a chain does not make an older version current
    /// again: each survivor that superseded a removed fact now supersedes what that fact did.
    fn bridge_survivors(&self, forgotten: &[String]) -> Result<Vec<DocumentInput>> {
        let dead: BTreeSet<String> = forgotten.iter().cloned().collect();
        let index = self.index.read();
        let mut affected: BTreeSet<String> = BTreeSet::new();
        for id in forgotten {
            affected.extend(
                index
                    .edges(id)
                    .iter()
                    .map(|edge| &edge.by)
                    // An older fact that arrived late names its superseder.
                    .chain(index.direct_predecessors(id))
                    .filter(|other| !dead.contains(*other))
                    .cloned(),
            );
        }
        drop(index);
        let mut rewrites = Vec::new();
        for survivor in affected {
            let Some(parts) = self.core.document_parts(&survivor)? else {
                continue;
            };
            let Some(mut stamp) = Stamp::from_parts(&parts.version, &parts.metadata) else {
                continue;
            };
            let mut supersedes: BTreeSet<String> = stamp
                .supersedes
                .iter()
                .filter(|id| !dead.contains(*id))
                .cloned()
                .collect();
            // Only a fact that superseded a removed one takes over what that one superseded.
            let superseded_dead = {
                let index = self.index.read();
                index
                    .direct_predecessors(&survivor)
                    .iter()
                    .any(|id| dead.contains(id))
            };
            if superseded_dead {
                supersedes.extend(self.index.read().bridge(&survivor, &dead));
            }
            let supersedes: Vec<String> = supersedes.into_iter().collect();
            let hints: Vec<String> = stamp
                .superseded_by
                .iter()
                .filter(|id| !dead.contains(*id))
                .cloned()
                .collect();
            let mut current = stamp.supersedes.clone();
            current.sort_unstable();
            if supersedes == current && hints == stamp.superseded_by {
                continue;
            }
            stamp.supersedes = supersedes;
            stamp.superseded_by = hints;
            let mut metadata = parts.metadata;
            let version = apply_placement(&stamp, &mut metadata);
            rewrites.push(DocumentInput {
                id: survivor,
                text: parts.text.unwrap_or_default(),
                source_uri: parts.source_uri,
                version,
                metadata: Some(metadata),
                chunk_words: Some(CHUNK_WORDS),
                overlap_words: Some(0),
                store_text: Some(true),
                embeddings: parts.embedding.map(|embedding| vec![embedding]),
                title_weight: None,
            });
        }
        Ok(rewrites)
    }

    fn resolve_scope(&self, scope: &ForgetScope) -> Result<BTreeSet<String>> {
        match scope {
            ForgetScope::Episode { .. } => Ok(BTreeSet::new()),
            ForgetScope::Ids { ids } => {
                check!(
                    ids.iter().all(|id| valid_id(id)),
                    "ids must be valid fact ids"
                );
                Ok(ids.iter().cloned().collect())
            }
            ForgetScope::Subject { subject } => Ok(self
                .index
                .read()
                .subject_ids(subject.trim())
                .into_iter()
                .collect()),
            ForgetScope::Entity { entity } => Ok(self
                .index
                .read()
                .entity_ids(entity.trim())
                .iter()
                .cloned()
                .collect()),
            ForgetScope::IngestedBefore { time } => {
                self.scan_ids(|_, stamp| stamp.is_some_and(|stamp| stamp.ingest < *time))
            }
            ForgetScope::EventBefore { time } => self.scan_ids(|_, stamp| {
                stamp.is_some_and(|stamp| {
                    stamp.event.or(stamp.valid_from).unwrap_or(stamp.ingest) < *time
                })
            }),
            ForgetScope::Matching { filter } => {
                let Some(filter) = filter.as_object().filter(|f| !f.is_empty()) else {
                    invalid!("filter must be a non-empty JSON object");
                };
                check!(
                    !filter.contains_key(KEY),
                    "metadata key {KEY:?} is reserved"
                );
                let mut ids = BTreeSet::new();
                self.core.try_scan_documents(None, None, |document| {
                    if Stamp::from_parts(document.version, document.metadata).is_some()
                        && filter
                            .iter()
                            .all(|(key, value)| document.metadata.get(key) == Some(value))
                    {
                        ids.insert(document.id.to_owned());
                    }
                    Ok(())
                })?;
                Ok(ids)
            }
        }
    }

    fn scan_ids(&self, keep: impl Fn(&str, Option<&Stamp>) -> bool) -> Result<BTreeSet<String>> {
        let mut ids = BTreeSet::new();
        self.core.try_scan_documents(None, None, |document| {
            let stamp = Stamp::from_parts(document.version, document.metadata);
            if stamp.is_some() && keep(document.id, stamp.as_ref()) {
                ids.insert(document.id.to_owned());
            }
            Ok(())
        })?;
        Ok(ids)
    }
}
