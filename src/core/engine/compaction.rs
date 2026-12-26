// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use serde::Serialize;

use super::background_compaction::{CompactionStage, JobState, Stop};
use super::{mutation::Mutation, WarmCore};

use crate::core::documents::StoredDocument;
use crate::core::storage::{Replaced, StagedArena};

/// Removes an abandoned staging generation; disarmed once publication begins.
struct StagingDir<'a> {
    core: &'a WarmCore,
    path: std::path::PathBuf,
    armed: std::cell::Cell<bool>,
}

impl<'a> StagingDir<'a> {
    fn new(core: &'a WarmCore, path: std::path::PathBuf) -> Self {
        Self {
            core,
            path,
            armed: std::cell::Cell::new(true),
        }
    }
    fn path(&self) -> &std::path::Path {
        &self.path
    }
    fn disarm(&self) {
        self.armed.set(false);
    }
}

impl Drop for StagingDir<'_> {
    fn drop(&mut self) {
        if self.armed.get() {
            // An abandoned generation is never published, and a leftover is scrubbed or ignored
            // by the next compaction, so a failed removal only costs disk space.
            self.core.discard_dir(&self.path);
        }
    }
}

/// Limits of the documents one compaction frame holds: enough that they share most terms, few
/// enough that building one holds the store's read lock for about a millisecond.
const FRAME_GROUP_DOCUMENTS: usize = 1024;
const FRAME_GROUP_BYTES: usize = 256 * 1024;

struct Snapshot<'a> {
    checkpoint: (String, usize),
    mutations: Vec<Mutation>,
    documents: Vec<Arc<StoredDocument>>,
    /// The store's text segment at snapshot time: chunk text moved there is written back
    /// inline into the compaction frames.
    text: Option<Arc<crate::core::documents::TextSegment>>,
    /// The document store as the new generation's checkpoint (sealed for an encrypted store),
    /// in place of `documents` frames, when the store takes one (`image::encode_checkpoint`).
    document_checkpoint: Option<DocumentCheckpoint<'a>>,
    /// The bookmark dropped by a purge that left no document.
    dropped_bookmark: Option<Arc<[u8]>>,
    /// The reorder outcome and estimate to report once the generation is published.
    reorder: Option<(ReorderOutcome, usize)>,
}

/// The document checkpoint of a compaction: encoded in memory for the caller to write, or
/// already streamed to the staging generation (durable there).
enum DocumentCheckpoint<'a> {
    Bytes(Vec<u8>),
    /// Written (durably) to `scratch`, a directory beside the staging generation, since the
    /// staging directory must stay empty until its arena exists; moved in by the compaction.
    Streamed {
        len: u64,
        scratch: ScratchDir<'a>,
    },
}

/// A directory removed with it, whatever became of what it held.
struct ScratchDir<'a> {
    core: &'a WarmCore,
    path: std::path::PathBuf,
}

impl Drop for ScratchDir<'_> {
    fn drop(&mut self) {
        self.core.discard_dir(&self.path);
    }
}

impl DocumentCheckpoint<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            Self::Streamed { len, .. } => *len as usize,
        }
    }
}

/// Estimated heap and inline bytes of a cloned record other than a live vector: its inline
/// size plus its JSON-encoded length.
fn retained_bytes(mutation: &Mutation) -> Result<usize> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(size_of::<Mutation>());
    serde_json::to_writer(&mut count, mutation)?;
    Ok(count.0)
}

/// Whether a compaction reorders the document slots (see [`WarmCore::compact`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReorderRequest {
    /// A compaction the engine or a schedule starts: no reorder, nothing reported.
    None,
    /// An explicit compaction with `document_checkpoint.reorder` off: no reorder, reported.
    Disabled,
    /// When the estimate is within `document_checkpoint.reorder_memory_budget`.
    WithinBudget,
    /// Whatever the estimate.
    Forced,
}

/// What a compaction did about the document slot order ([`WarmCore::last_reorder`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReorderOutcome {
    /// No explicit compaction has run.
    #[default]
    NotRequested,
    /// `document_checkpoint.reorder` is off.
    Disabled,
    /// The last reorder still covers more than three quarters of the slots.
    NotDue,
    /// The checkpoint was written in bisection order.
    Reordered,
    /// Skipped: the estimate was over `document_checkpoint.reorder_memory_budget`.
    OverBudget,
    /// Skipped: the store has fewer than 1024 documents.
    NotApplicable,
    /// Skipped: the store writes no checkpoint (`document_checkpoint.enabled` off, state
    /// other than documents such as relations, triples, rules or atoms, chunk vectors, or a
    /// schema older than checkpoints), so a reorder would not be persisted.
    NoCheckpoint,
}

/// The outcome of the last explicit compaction's reorder, with the working-memory estimate it
/// was decided on (zero when none was computed) and the budget.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReorderReport {
    pub outcome: ReorderOutcome,
    pub estimate_bytes: usize,
    pub budget_bytes: usize,
}

impl ReorderRequest {
    /// The report of a compaction that does not reorder for `outcome`, or none for a
    /// compaction nobody asked for by name.
    fn skipped(self, outcome: ReorderOutcome) -> Option<(ReorderOutcome, usize)> {
        match self {
            ReorderRequest::None => None,
            ReorderRequest::Disabled => Some((ReorderOutcome::Disabled, 0)),
            ReorderRequest::WithinBudget | ReorderRequest::Forced => Some((outcome, 0)),
        }
    }
}

/// The slot order a streamed checkpoint is merged in, if any, and the reorder outcome and
/// estimate to report once the compaction publishes.
type PlannedReorder = (
    Option<crate::core::documents::SlotOrder>,
    Option<(ReorderOutcome, usize)>,
);

fn planned_over(estimate: usize, budget: Option<usize>) -> bool {
    budget.is_some_and(|budget| estimate > budget)
}

#[derive(Serialize)]
enum DocumentMutation<'a> {
    Document(crate::core::documents::DocumentWithText<'a>),
}

impl WarmCore {
    /// Compacts. Purges waiting for a scrub (`defer_purge`) make this a scrubbing compaction.
    /// Without one, and without `scrub_every_compaction`, the old generation is unlinked
    /// without being overwritten: this does not erase.
    ///
    /// Writers wait for the snapshot (including any reorder and streamed checkpoint) and the
    /// publication; searches keep running. With `document_checkpoint.reorder` (the default), a
    /// store writing a checkpoint first puts its slots in document order (see
    /// [`Self::reorder_documents`]) when it was never reordered or a quarter of its slots were
    /// written since, which takes several times as long (`docs/file-format/index.md`,
    /// "Document order"). A store with compressed text or encryption renumbers its slots in
    /// memory, and searches also wait while it does. `document_checkpoint.reorder = false` turns
    /// the reorder off, [`Self::compact_without_reorder`] skips it for one call, and
    /// [`Self::last_reorder`] reports what the call did.
    pub fn compact(&self) -> Result<()> {
        self.ensure_writable()?;
        if self.purge.status().committed > 0 {
            return self.compact_scrubbing();
        }
        // Whether a reorder is due is decided under the compaction's lease, in
        // `reorder_for_checkpoint`.
        let request = if self.config.document_checkpoint.reorder {
            ReorderRequest::WithinBudget
        } else {
            ReorderRequest::Disabled
        };
        self.compact_reordering(request).map(drop)
    }

    /// [`Self::compact`] without the reorder: the compaction folds, `flush`, closing,
    /// warm-server's scheduled pass and snapshots run. Writers still wait for its snapshot and
    /// publication, and [`Self::last_reorder`] is left as it was.
    pub fn compact_without_reorder(&self) -> Result<()> {
        if self.purge.status().committed > 0 {
            return self.compact_scrubbing();
        }
        self.compact_impl(|| {}, || {}, false, &JobState::foreground())
    }

    /// Compacts with the document slots in bisection order whether or not a reorder is due or
    /// within `document_checkpoint.reorder_memory_budget` (see `docs/file-format/index.md`,
    /// "Document order"). Writers wait for it as for [`Self::compact`]. Returns whether the
    /// written checkpoint is reordered: a store that takes no checkpoint, has purges waiting
    /// (the scrubbing compaction runs instead) or holds fewer than 1024 documents is compacted
    /// as it is, and the call returns false.
    pub fn reorder_documents(&self) -> Result<bool> {
        if self.purge.status().committed > 0 {
            self.compact_scrubbing()?;
            return Ok(false);
        }
        let report = self.compact_reordering(ReorderRequest::Forced)?;
        Ok(report.is_some_and(|report| report.outcome == ReorderOutcome::Reordered))
    }

    /// What the last [`Self::compact`] or [`Self::reorder_documents`] that published a
    /// generation did about the slot order.
    pub fn last_reorder(&self) -> ReorderReport {
        self.image.reorder.lock().clone()
    }

    /// An explicit compaction with `request`, and the reorder report it recorded on publishing.
    fn compact_reordering(&self, request: ReorderRequest) -> Result<Option<ReorderReport>> {
        let report = self.compact_documents(
            || {},
            || {},
            false,
            &JobState::foreground().reordering(request),
        )?;
        self.experience_checkpoint()?;
        Ok(report)
    }

    fn reorder_report(&self, (outcome, estimate_bytes): (ReorderOutcome, usize)) -> ReorderReport {
        ReorderReport {
            outcome,
            estimate_bytes,
            budget_bytes: self.config.document_checkpoint.reorder_memory_budget,
        }
    }

    /// Under the compaction lease, before the checkpoint is written, for a store that writes
    /// one: the slot order a streamed checkpoint is merged in, or for a store the compaction
    /// rebuilt in memory, the slots renumbered in place (only memory changes: the journal and
    /// the published checkpoint stay as they were until the compaction publishes, so a crash
    /// before then reopens to the old order). `streamed` says which of the two the compaction
    /// writes. Also returns the outcome and estimate to report once the compaction publishes
    /// (none for a compaction that does not report).
    fn reorder_for_checkpoint(&self, job: &JobState, streamed: bool) -> Result<PlannedReorder> {
        let request = job.reorder_request();
        if matches!(request, ReorderRequest::None | ReorderRequest::Disabled) {
            return Ok((None, request.skipped(ReorderOutcome::Disabled)));
        }
        if request == ReorderRequest::WithinBudget && !self.documents.read().reorder_due() {
            return Ok((None, Some((ReorderOutcome::NotDue, 0))));
        }
        let budget = (request == ReorderRequest::WithinBudget)
            .then_some(self.config.document_checkpoint.reorder_memory_budget);
        if streamed {
            let planned =
                crate::core::documents::checkpoint_slot_order(&self.documents.read(), budget)?;
            let (estimate, order) = planned.unwrap_or((0, None));
            let outcome = match (&order, planned_over(estimate, budget)) {
                (Some(_), _) => ReorderOutcome::Reordered,
                (None, true) => ReorderOutcome::OverBudget,
                (None, false) => ReorderOutcome::NotApplicable,
            };
            #[cfg(test)]
            if order.is_some() {
                crate::core::storage::compaction_crash_point("reordered");
            }
            return Ok((order, Some((outcome, estimate))));
        }
        let estimate = self.documents.read().reorder_estimate();
        if planned_over(estimate, budget) {
            return Ok((None, Some((ReorderOutcome::OverBudget, estimate))));
        }
        let Some(order) = self.documents.read().bisection_order()? else {
            return Ok((None, Some((ReorderOutcome::NotApplicable, estimate))));
        };
        self.documents.write().apply_slot_order(&order);
        #[cfg(test)]
        crate::core::storage::compaction_crash_point("reordered");
        Ok((None, Some((ReorderOutcome::Reordered, estimate))))
    }

    /// Compacts and then physically erases what the compaction replaced: the old generation
    /// and any unreferenced leftovers are overwritten with zeros and synced before they are
    /// unlinked. The text segment is scrubbed per deleted document at delete time.
    ///
    /// Afterwards nothing derived depends on the purged documents or on the order documents
    /// arrived in (see `canonicalize_derived_state`), so every query, status field
    /// other than the opaque counters, and current engine file other than the generation's
    /// name match a store that never held them and was purged at the same point. Blocks freed
    /// before this call, and copies of the directory, are not overwritten.
    ///
    /// Clears the `purge.pending` ticket of every purge whose deletes had committed when the
    /// compaction began, and no other.
    pub fn compact_scrubbing(&self) -> Result<()> {
        self.ensure_writable()?;
        let _gate = self.scrub_gate.lock();
        self.scrub_covering_committed()
    }

    /// Caller holds `scrub_gate`.
    fn scrub_covering_committed(&self) -> Result<()> {
        // Collected before the snapshot: every delete of these tickets precedes it.
        let covered = self.purge.committed();
        let result = self
            .sync_text_segment()
            .and_then(|()| self.compact_impl(|| {}, || {}, true, &JobState::foreground()))
            .and_then(|()| self.purge.clear(&covered));
        if let Err(error) = &result {
            self.purge.record_failure(error);
        }
        result
    }

    /// Whether a purge began and no scrubbing compaction has covered it yet.
    pub(crate) fn purge_pending(&self) -> bool {
        self.purge.status().pending > 0
    }

    /// The purges waiting for a scrubbing compaction, and why the last attempt to finish them
    /// failed (a store opened with a full disk reports the interrupted purge here).
    pub fn purge_status(&self) -> super::PurgeStatus {
        self.purge.status()
    }

    /// Records, durably and before the delete is committed, that deleted text must be purged:
    /// if the process dies before a scrubbing compaction ends, the next open finishes the
    /// purge. Delete, then end the purge with [`Self::finish_purge`] (erased before it
    /// returns) or [`Self::defer_purge`] (erased by the next scrubbing compaction or open).
    pub fn mark_purge_pending(&self) -> Result<super::PurgeTicket> {
        let id = self.purge.mark()?;
        Ok(super::PurgeTicket::new(id, Arc::clone(&self.purge)))
    }

    /// Ends a purge whose deletes have committed, scrubbing before it returns. A scrubbing
    /// compaction that another thread completed since the mark already covered this purge, and
    /// then nothing more is done.
    pub fn finish_purge(&self, ticket: super::PurgeTicket) -> Result<()> {
        ticket.ledger().commit(ticket.id());
        let _gate = self.scrub_gate.lock();
        if !ticket.ledger().contains(ticket.id()) {
            return Ok(());
        }
        self.scrub_covering_committed()
    }

    /// Ends a purge whose deletes have committed without scrubbing: the ticket stays durable
    /// and a later scrubbing compaction, `compact`, or the next open erases the text. Once
    /// `DEFERRED_BATCH` purges are waiting this call scrubs them all in one compaction.
    /// Returns whether the text of this purge was erased before the call returned.
    pub fn defer_purge(&self, ticket: super::PurgeTicket) -> Result<bool> {
        let id = ticket.id();
        ticket.ledger().commit(id);
        if self.purge.status().committed < super::purge::DEFERRED_BATCH {
            return Ok(false);
        }
        let _gate = self.scrub_gate.lock();
        if self.purge.contains(id) {
            self.scrub_covering_committed()?;
        }
        Ok(!self.purge.contains(id))
    }

    /// Rebuilds the state a delete leaves shaped by history rather than by the live set: the
    /// text segment (zeroed records of deleted text, offsets that count it) and the slots, in
    /// id order as a reopen of the compacted journal lays them out; a published vector
    /// snapshot, whose graph still holds the deleted rows' vertices and the edges they shaped
    /// (rebuilt with the same graph choice); and the dense document index a delete dropped.
    fn canonicalize_derived_state(&self, documents: bool) -> Result<()> {
        if documents {
            self.canonicalize_documents()?;
        }
        if let Some(snapshot) = self.vector_index.get() {
            let graph_min_rows = if snapshot.has_graph() { 0 } else { usize::MAX };
            self.rebuild_vector_index_waiting(graph_min_rows)?;
        }
        let rebuild_dense = {
            let mut documents = self.documents.write();
            documents.discard_stale_dense_index();
            documents.dense_index_recommended()
        };
        if rebuild_dense {
            self.train_dense_index()?;
        }
        Ok(())
    }

    /// The text segment and slots of [`Self::canonicalize_derived_state`].
    fn canonicalize_documents(&self) -> Result<()> {
        self.hydrate_documents()?;
        let _transaction = self.mutation_gate.maintenance();
        self.documents.write().rebuild_canonical(
            &self.storage_path.join("documents.text"),
            self.config.scrub_every_compaction,
        )
    }

    /// Whether files a compaction retires are zeroed and synced before they are unlinked: a
    /// scrubbing compaction, any compaction while a purge waits, and every compaction with
    /// `scrub_every_compaction`.
    fn overwrites_retired(&self, scrub: bool) -> bool {
        scrub || self.config.scrub_every_compaction || self.purge.status().pending > 0
    }

    /// Removes a directory a compaction no longer needs. Whether to overwrite it is asked now,
    /// not when it was made: it can hold a record whose purge began meanwhile. A failed
    /// removal leaves a `gen-` directory, which the next compaction removes.
    fn discard_dir(&self, path: &std::path::Path) {
        if !self.overwrites_retired(false) {
            let _ = std::fs::remove_dir_all(path);
        } else if let Err(error) = crate::core::durable_file::scrub_remove_dir(path) {
            if path.exists() {
                tracing::warn!(%error, "abandoned compaction files not overwritten");
            }
        }
    }

    /// What becomes of the generation a compaction replaces. Asked under the writers' lease: a
    /// delete whose purge still waits marked it before it could commit.
    ///
    /// The checkpoint this store is served from is mapped, so it is never overwritten. A
    /// compaction that overwrites leaves it first (`compaction_snapshot`); it is still served
    /// here only if a purge began since, and that purge's own scrubbing compaction then
    /// overwrites the generation kept for it.
    fn replaced_generation(&self, scrub: bool) -> Result<Replaced> {
        if !self.overwrites_retired(scrub) {
            return Ok(Replaced::Removed);
        }
        if !self.documents.read().has_base() {
            return Ok(Replaced::Overwritten);
        }
        ensure!(
            !scrub,
            "a scrubbing compaction is served from the checkpoint it replaces"
        );
        Ok(Replaced::Kept)
    }

    /// Compacts the documents, then writes the experience checkpoint in the same step.
    pub(super) fn compact_impl(
        &self,
        after_snapshot: impl FnOnce(),
        before_publication: impl FnOnce(),
        scrub: bool,
        job: &JobState,
    ) -> Result<()> {
        self.ensure_writable()?;
        self.compact_documents(after_snapshot, before_publication, scrub, job)?;
        self.experience_checkpoint()
    }

    /// The document compaction; returns the reorder report it recorded, if `job` reports one.
    fn compact_documents(
        &self,
        after_snapshot: impl FnOnce(),
        before_publication: impl FnOnce(),
        scrub: bool,
        job: &JobState,
    ) -> Result<Option<ReorderReport>> {
        let _compaction = if job.background() {
            self.compaction.try_lock().ok_or(Stop::Busy)?
        } else {
            self.compaction.lock()
        };
        job.set_stage(CompactionStage::Snapshot);
        job.check_cancel()?;
        self.load_omitted_vectors()?;
        if !self.overwrites_retired(scrub) {
            // A compaction that overwrites what it retires does so for leftovers too
            // (`scrub_unreferenced`); any other one just removes them.
            match self.arena.remove_unreferenced_generations() {
                Ok(bytes) => job
                    .stale_bytes
                    .store(bytes, std::sync::atomic::Ordering::Release),
                Err(error) => tracing::warn!(%error, "stale arena generation cleanup failed"),
            }
        }
        // A checkpoint records the slots as they are, so a scrubbing compaction that writes one
        // lays them out canonically first: its checkpoint is then the one a store that never
        // held the purged documents writes.
        let canonical_first = scrub && self.takes_checkpoint();
        if canonical_first {
            self.canonicalize_documents()?;
        }
        let staging = StagingDir::new(self, self.arena.new_generation_dir()?);
        let staged_name = staging
            .path()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .context("staging generation has no name")?;
        let snapshot = self.compaction_snapshot(&staged_name, staging.path(), scrub, job)?;
        let streamed = matches!(
            snapshot.document_checkpoint,
            Some(DocumentCheckpoint::Streamed { .. })
        );
        let wrote_checkpoint = snapshot.document_checkpoint.is_some();
        let (generation, mut cursor) = snapshot.checkpoint;
        after_snapshot();
        job.set_stage(CompactionStage::Staging);
        job.frames_total.store(
            (snapshot.mutations.len() + snapshot.documents.len()) as u64,
            Relaxed,
        );
        let mut arena = StagedArena::new(staging.path(), Some(&self.arena))?;
        let checkpoint_len = snapshot
            .document_checkpoint
            .as_ref()
            .map_or(0, DocumentCheckpoint::len);
        match &snapshot.document_checkpoint {
            Some(DocumentCheckpoint::Bytes(bytes)) => {
                job.check_disk(arena.capacity_after_frame(0), checkpoint_len)?;
                // Durable (file and directory synced) before the generation can be published.
                crate::core::durable_file::atomic_write(
                    &staging.path().join(super::image::FILE),
                    bytes,
                )?;
                job.bytes_written.store(checkpoint_len as u64, Relaxed);
            }
            Some(DocumentCheckpoint::Streamed { scratch, .. }) => {
                job.check_disk(arena.capacity_after_frame(0), checkpoint_len)?;
                // Already synced under its own name; renaming it in is atomic, and
                // `prepare_compacted` syncs this directory, making the move durable before the
                // generation can publish.
                std::fs::rename(
                    scratch.path.join(super::image::FILE),
                    staging.path().join(super::image::FILE),
                )?;
                job.bytes_written.store(checkpoint_len as u64, Relaxed);
            }
            None => {}
        }
        let only_a_bookmark =
            wrote_checkpoint && matches!(snapshot.mutations.as_slice(), [Mutation::Bookmark(_)]);
        let mut payload = Vec::new();
        for mutation in snapshot.mutations {
            let payload = self.transaction_payload(&[mutation])?;
            self.stage_frame(
                &mut arena,
                &self.maybe_encrypt(&payload)?,
                checkpoint_len,
                job,
            )?;
        }
        let mut documents = snapshot.documents.as_slice();
        while !documents.is_empty() {
            let mut count = self.frame_group(documents)?;
            // A document deleted since the snapshot has had its text zeroed; the delete is in
            // the tail, which the replay below applies, so it is simply not carried over.
            let kept = loop {
                let store = self.documents.read();
                let kept: Vec<&StoredDocument> = documents[..count]
                    .iter()
                    .map(AsRef::as_ref)
                    .filter(|document| !store.is_deleted(document))
                    .collect();
                match kept.as_slice() {
                    [] => {}
                    [document]
                        if self.journal == super::journal::JournalFormat::Json
                            || !super::journal::carried_by_binary(document) =>
                    {
                        // The JSON form carries any document; a binary store reads both.
                        payload.clear();
                        payload.extend_from_slice(super::mutation::TRANSACTION_MAGIC);
                        serde_json::to_writer(
                            &mut payload,
                            &[DocumentMutation::Document(
                                crate::core::documents::DocumentWithText {
                                    document,
                                    segment: snapshot.text.as_deref(),
                                },
                            )],
                        )?;
                    }
                    several => {
                        payload = super::journal::binary_documents_payload(
                            several,
                            snapshot.text.as_deref(),
                        )?;
                    }
                }
                if kept.len() > 1 && payload.len() > super::replay::OPEN_FRAME_BYTES {
                    count /= 2;
                    continue;
                }
                break kept.len();
            };
            // Progress counts each document, and staging a frame counts one.
            let staged = usize::from(kept > 0);
            job.frames_written
                .fetch_add((count - staged) as u64, Relaxed);
            if kept > 0 {
                self.stage_frame(
                    &mut arena,
                    &self.maybe_encrypt(&payload)?,
                    checkpoint_len,
                    job,
                )?;
            }
            documents = &documents[count..];
        }
        let mut prepared = arena.prepare()?;
        let carried = if only_a_bookmark {
            prepared.stats().used_bytes
        } else {
            0
        };
        job.set_stage(CompactionStage::CatchingUp);
        let mut tail_check = |capacity: usize, _raw: usize| -> Result<()> {
            job.check_disk(capacity, checkpoint_len)?;
            job.tail_frames.fetch_add(1, Relaxed);
            Ok(())
        };
        for _ in 0..2 {
            job.check_cancel()?;
            let end = {
                let _transaction = self.mutation_gate.maintenance();
                self.compaction_end(&generation)?
            };
            self.arena.replay_compaction_tail_checked(
                &mut prepared,
                &mut cursor,
                end,
                &mut tail_check,
            )?;
            job.throttle();
        }
        #[cfg(test)]
        crate::core::storage::compaction_crash_point("caught-up");
        before_publication();
        job.check_cancel()?;
        job.set_stage(CompactionStage::Publishing);
        // The point of no return: from the final lease on, cancellation is not observed.
        let _transaction = self.mutation_gate.maintenance();
        let end = self.compaction_end(&generation)?;
        self.arena.replay_compaction_tail_checked(
            &mut prepared,
            &mut cursor,
            end,
            &mut tail_check,
        )?;
        if job.require_reclaim() {
            let written = prepared.stats().used_bytes.saturating_add(checkpoint_len);
            let live_checkpoint = std::fs::metadata(self.arena.data_dir().join(super::image::FILE))
                .map_or(0, |meta| meta.len() as usize);
            let live = end.saturating_add(live_checkpoint);
            if written >= live {
                return Err(Stop::NoProgress(format!(
                    "the compacted generation ({written} bytes) is not smaller than the live one ({live} bytes)"
                ))
                .into());
            }
        }
        let audit_intent = self.audit_intent(crate::core::audit::AuditOp::Compact, "");
        if let Some(intent) = &audit_intent {
            let mutations = [Mutation::AuditPending(intent.clone())];
            self.validate_audit_transitions(&mutations)?;
            prepared.append_frame(&self.maybe_encrypt(&self.transaction_payload(&mutations)?)?)?;
        }
        job.bytes_written.store(
            (prepared.stats().used_bytes.saturating_add(checkpoint_len)) as u64,
            Relaxed,
        );
        match self.arena.generation_disk_bytes() {
            Ok(bytes) => job.disk_before.store(bytes, Relaxed),
            Err(error) => tracing::warn!(%error, "live generation size unavailable"),
        }
        let retired = self.replaced_generation(scrub)?;
        staging.disarm();
        // Built views must not keep the state a purge removes resident.
        self.history_cache.lock().clear();
        let replaced = self.arena.replace_with_compacted(prepared, retired);
        if self.arena.checkpoint().0 != staged_name {
            replaced?;
            anyhow::bail!("the compacted generation was not published");
        }
        // Published: a generation that could not be overwritten is reported once the engine's
        // own state has followed.
        job.published
            .store(true, std::sync::atomic::Ordering::Release);
        // Recorded only now, under the compaction lock: a compaction that stops, fails or is
        // cancelled before publishing leaves the last report standing, and a reorder counts
        // only when the generation holds the checkpoint it was written into.
        let reorder = snapshot.reorder.map(|(outcome, estimate)| {
            let outcome = if outcome == ReorderOutcome::Reordered && !wrote_checkpoint {
                ReorderOutcome::NoCheckpoint
            } else {
                outcome
            };
            let report = self.reorder_report((outcome, estimate));
            *self.image.reorder.lock() = report.clone();
            report
        });
        if streamed && job.tail_frames.load(Relaxed) == 0 {
            // Nothing was written since the snapshot, so the published checkpoint is the
            // whole store: serve from it and let the index in memory go. With a tail the store
            // keeps what it holds (still complete), and the next fold takes it.
            if let Err(error) = self.serve_published_checkpoint() {
                tracing::warn!(%error, "serving the folded checkpoint failed; keeping the index in memory");
            }
        }
        *self.history_floor.write() = self.initial_history_floor();
        self.journal_image.reset();
        self.image.note_carried(carried);
        if let Some(dropped) = &snapshot.dropped_bookmark {
            // A newer one is in the tail and stays.
            self.bookmark
                .write()
                .take_if(|live| Arc::ptr_eq(live, dropped));
        }
        if let Some(intent) = audit_intent {
            self.audit_pending.write().push_back(intent);
        }
        crate::core::audit_effects::crash_point("compacted");
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        // The arena pointer has moved, so writers may continue: the lease ends here. Index
        // persistence binds the checkpoint read under the lease, holds the shards only while
        // encoding, and writes the files with no lock held; the persist call that follows
        // then finds identical metadata and writes nothing.
        let checkpoint = self.arena.checkpoint();
        _transaction.release();
        crate::core::error::after_commit("overwriting the replaced generation", replaced)?;
        job.set_stage(CompactionStage::Persisting);
        #[cfg(test)]
        crate::core::storage::compaction_crash_point("released");
        match self.arena.generation_disk_bytes() {
            Ok(bytes) => job.disk_after.store(bytes, Relaxed),
            Err(error) => tracing::warn!(%error, "compacted generation size unavailable"),
        }
        crate::core::error::after_commit(
            "compaction index persistence",
            self.persist_indices_detached(checkpoint),
        )?;
        crate::core::error::after_commit(
            "compaction index persistence",
            self.persist_indices(&self.shards.read()),
        )?;
        self.finish_audit(crate::core::audit::AuditOp::Compact, "")?;
        if scrub {
            // Still under the compaction lock: a concurrent compaction must not capture
            // documents whose text offsets the canonical rebuild is replacing.
            crate::core::error::after_commit(
                "compaction derived-state reconciliation",
                self.canonicalize_derived_state(!canonical_first),
            )?;
        }
        #[cfg(test)]
        crate::core::storage::compaction_crash_point("finished");
        Ok(reorder)
    }

    /// Writes one staged frame within the job's disk budget, observing cancellation and the
    /// CPU budget between frames (no lock is held here).
    /// How many of the first `documents` to put in one frame, by the size of what they hold.
    fn frame_group(&self, documents: &[Arc<StoredDocument>]) -> Result<usize> {
        let (mut bytes, mut count) = (0, 0);
        for document in documents.iter().take(FRAME_GROUP_DOCUMENTS) {
            bytes += document.id.len()
                + document.version.len()
                + document.source_uri.as_ref().map_or(0, |uri| uri.len())
                + serde_json::to_vec(&document.metadata)?.len();
            for chunk in &document.chunks {
                // The span stands for the text, or for the terms of a chunk stored without it.
                bytes += (chunk.end_byte - chunk.start_byte) as usize
                    + size_of_val(chunk.vector.indices())
                    + chunk.embedding.as_ref().map_or(0, |e| 4 * e.len());
            }
            if bytes > FRAME_GROUP_BYTES
                || self.journal != super::journal::JournalFormat::Binary
                || !super::journal::carried_by_binary(document)
            {
                break;
            }
            count += 1;
        }
        Ok(count.max(1))
    }

    fn stage_frame(
        &self,
        arena: &mut StagedArena,
        payload: &[u8],
        checkpoint_len: usize,
        job: &JobState,
    ) -> Result<()> {
        job.check_cancel()?;
        job.check_disk(arena.capacity_after_frame(payload.len()), checkpoint_len)?;
        arena.write_slice(payload)?;
        let written = job.frames_written.fetch_add(1, Relaxed) + 1;
        job.bytes_written.fetch_add(
            (payload.len() + crate::core::storage::HEADER_SIZE) as u64,
            Relaxed,
        );
        #[cfg(test)]
        if written == 1 {
            crate::core::storage::compaction_crash_point("staging");
        }
        let _ = written;
        job.throttle();
        Ok(())
    }

    fn compaction_snapshot(
        &self,
        staged_name: &str,
        staging: &std::path::Path,
        scrub: bool,
        job: &JobState,
    ) -> Result<Snapshot<'_>> {
        // A store served from its checkpoint is rebuilt before any lock is held (the snapshot
        // below reads the store under the shards guard) unless its checkpoint can be streamed:
        // then the merge reads the checkpoint where it lies. The decision is checked again
        // under the lease, since a writer may have made the checkpoint unmergeable meanwhile, or
        // begun a purge: a checkpoint that is to be overwritten must not stay mapped.
        let streams = !scrub && self.streams_checkpoints();
        let mut attempts = 0;
        let (_transaction, shards) = loop {
            let streamable = |this: &Self| {
                streams && {
                    let documents = this.documents.read();
                    documents.can_merge_checkpoint()
                        && !(documents.has_base() && this.overwrites_retired(false))
                }
            };
            if !streamable(self) {
                self.hydrate_documents()?;
            }
            let transaction = self.mutation_gate.maintenance();
            let shards = self.shards.read();
            let served = self.documents.read().has_base();
            if !served || (shards.count() == 0 && streamable(self)) {
                break (transaction, shards);
            }
            drop(shards);
            drop(transaction);
            attempts += 1;
            ensure!(
                attempts < 4,
                "document store kept changing during compaction"
            );
        };
        let shard_vectors = shards.count();
        let mut retained = 0u64;
        let mut vectors = Vec::new();
        let composite_ids: HashSet<_> = self
            .composite_memory
            .as_ref()
            .map(|memory| {
                memory
                    .inner()
                    .all_vectors()
                    .into_iter()
                    .map(|(_, id, _)| id)
                    .collect()
            })
            .unwrap_or_default();
        shards.try_for_each_shard(|shard| {
            for (id, vector) in shard.vectors.read().iter() {
                if !id.starts_with(crate::core::documents::CHUNK_PREFIX)
                    && !composite_ids.contains(id)
                {
                    job.account_memory(
                        &mut retained,
                        size_of::<Mutation>() + id.len() + vector.indices.len() * size_of::<u32>(),
                    )?;
                    vectors.push((id.clone(), vector.clone()));
                }
            }
            Ok(())
        })?;
        // The shard map's iteration order depends on its insertion and removal history; id
        // order makes the compacted journal a function of the live vectors alone.
        vectors.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let atoms = self
            .atom_memory
            .as_ref()
            .map(|memory| memory.inner().all_vectors());
        let atom_ids: HashSet<_> = atoms
            .iter()
            .flatten()
            .map(|(_, id, _)| id.as_str())
            .collect();
        let mut mutations = Vec::new();
        for (id, vector) in vectors {
            let absent_atom =
                (atoms.is_some() && !atom_ids.contains(id.as_str())).then(|| id.clone());
            mutations.push(Mutation::Vector { id, vector });
            if let Some(id) = absent_atom {
                anyhow::ensure!(
                    self.schema >= crate::core::format::MEANING_MAINTENANCE_SCHEMA_VERSION,
                    "preserving scoped meaning state requires schema 5; use warm-format upgrade"
                );
                mutations.push(Mutation::DeleteAtom { id });
            }
        }
        drop(atom_ids);
        // Only a store that writes a checkpoint keeps a reorder; `takes_checkpoint` would
        // take the shards this frame holds.
        let (order, reorder) = if shard_vectors == 0 && self.writes_checkpoints() {
            let streamed = streams && self.documents.read().can_merge_checkpoint();
            self.reorder_for_checkpoint(job, streamed)?
        } else {
            (
                None,
                job.reorder_request().skipped(ReorderOutcome::NoCheckpoint),
            )
        };
        let (documents, text, document_checkpoint) = {
            let store = self.documents.read();
            let checkpoint = if shard_vectors == 0 && streams && store.can_merge_checkpoint() {
                let mut scratch_path = staging.as_os_str().to_owned();
                scratch_path.push(".fold");
                let scratch = ScratchDir {
                    core: self,
                    path: scratch_path.into(),
                };
                std::fs::create_dir_all(&scratch.path)?;
                match self.stream_checkpoint(&store, &scratch.path, staged_name, order.as_ref())? {
                    Some(len) => Some(DocumentCheckpoint::Streamed { len, scratch }),
                    None => {
                        ensure!(
                            !store.has_base(),
                            "the document checkpoint exceeds the format's 4 GiB section limit"
                        );
                        None
                    }
                }
            } else if shard_vectors == 0 {
                self.encode_checkpoint(&store, staged_name)?
                    .map(DocumentCheckpoint::Bytes)
            } else {
                None
            };
            let documents: Vec<_> = if checkpoint.is_some() {
                Vec::new()
            } else {
                store.shared_values().collect()
            };
            job.account_memory(
                &mut retained,
                documents.len() * size_of::<Arc<StoredDocument>>()
                    + match &checkpoint {
                        Some(DocumentCheckpoint::Bytes(bytes)) => bytes.len(),
                        _ => 0,
                    },
            )?;
            (documents, store.text_segment(), checkpoint)
        };
        mutations.extend(self.graph.snapshot().into_iter().map(Mutation::Relation));
        mutations.extend(
            self.graph
                .type_snapshot()
                .into_iter()
                .map(Mutation::RelationType),
        );
        if let Some(atoms) = atoms {
            mutations.extend(
                atoms
                    .into_iter()
                    .map(|(_, id, vector)| Mutation::Atom { id, vector }),
            );
        }
        if let Some(composites) = &self.composite_memory {
            mutations.extend(
                composites
                    .inner()
                    .all_vectors()
                    .into_iter()
                    .map(|(_, id, vector)| Mutation::Composite { id, vector }),
            );
        }
        if let Some(triples) = &self.triple_store {
            mutations.extend(triples.snapshot().into_iter().map(Mutation::StoredTriple));
        }
        if let Some(rules) = &self.rule_store {
            mutations.extend(rules.all_rules().into_iter().map(Mutation::Rule));
        }
        mutations.extend(
            self.derived
                .read()
                .iter()
                .map(|(id, children)| Mutation::Derived {
                    id: id.clone(),
                    children: children.clone(),
                }),
        );
        mutations.extend(
            self.audit_pending
                .read()
                .iter()
                .cloned()
                .map(Mutation::AuditPending),
        );
        let mut dropped_bookmark = None;
        if let Some(bookmark) = self.bookmark.read().clone() {
            if scrub && crate::core::documents::count(&self.documents.read()) == 0 {
                dropped_bookmark = Some(bookmark);
            } else {
                mutations.push(Mutation::Bookmark(bookmark));
            }
        }
        // Every other record is cloned in its group above; its estimate is its encoded length.
        let vector_records = mutations
            .iter()
            .take_while(|m| matches!(m, Mutation::Vector { .. } | Mutation::DeleteAtom { .. }))
            .count();
        for mutation in &mutations[vector_records..] {
            job.account_memory(&mut retained, retained_bytes(mutation)?)?;
        }
        Ok(Snapshot {
            checkpoint: self.arena.checkpoint(),
            mutations,
            documents,
            text,
            document_checkpoint,
            dropped_bookmark,
            reorder,
        })
    }

    fn compaction_end(&self, generation: &str) -> Result<usize> {
        let checkpoint = self.arena.checkpoint();
        ensure!(
            checkpoint.0 == generation,
            "arena generation changed during compaction"
        );
        Ok(checkpoint.1)
    }

    /// Persists the indices for `checkpoint` without holding the writer lease: the shards are
    /// read only while the indices are encoded, and the files are written afterwards.
    fn persist_indices_detached(&self, checkpoint: (String, usize)) -> Result<()> {
        let encoded = self.encode_indices(&self.shards.read(), checkpoint)?;
        self.write_indices(encoded)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    use crate::core::documents::{DocumentInput, SearchOptions};
    use crate::core::WarmConfig;
    use serde_json::json;

    #[test]
    fn audit_intents_survive_snapshot_and_concurrent_compaction_tail() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut config = WarmConfig::default();
        config.security.audit_enabled = true;
        config.document_checkpoint.enabled = false;
        let mut core = WarmCore::new(
            256,
            Some(dir.path().display().to_string()),
            Some(config.clone()),
        )?;
        core.audit_effects
            .as_mut()
            .unwrap()
            .make_read_only(dir.path())?;
        let write = |id: &str| {
            let error = core
                .memorize(id.into(), crate::EntangledHVec::new_deterministic(256, 7))
                .unwrap_err();
            assert!(error.is::<crate::CommittedMutationError>());
        };
        write("snapshot");
        let error = core
            .compact_impl(|| write("tail"), || {}, false, &JobState::foreground())
            .unwrap_err();
        assert!(error.is::<crate::CommittedMutationError>());
        let intents: Vec<_> = core
            .audit_pending
            .read()
            .iter()
            .map(|intent| intent.0.clone())
            .collect();
        assert_eq!(intents.len(), 3);
        drop(core);
        let core = WarmCore::new(256, Some(dir.path().display().to_string()), Some(config))?;
        assert_eq!(core.audit_since(0)?, intents);
        assert_eq!(core.shards.read().count(), 2);
        assert_eq!(core.pending_audit_effects(), 0);
        Ok(())
    }

    pub(in crate::core::engine) fn config() -> WarmConfig {
        super::super::fixture_config(2)
    }

    pub(in crate::core::engine) fn configurations() -> impl Iterator<Item = WarmConfig> {
        [false, true]
            .into_iter()
            .filter(|encrypted| !encrypted || cfg!(feature = "security"))
            .map(|encrypted| {
                let mut config = config();
                config.security.encryption_enabled = encrypted;
                if encrypted {
                    config.security.encryption_passphrase =
                        Some("compaction-replay-fixture".into());
                }
                config
            })
    }

    pub(in crate::core::engine) fn document(id: &str, version: &str) -> DocumentInput {
        serde_json::from_value(json!({
            "id": id, "version": version, "text": "needle durable source",
            "sourceUri": format!("source:{version}"), "metadata": {"version": version},
            "embeddings": [[1.0, 0.0]],
        }))
        .unwrap()
    }

    #[test]
    fn canonical_rebuild_retains_pending_scrubs_until_cleanup_succeeds() -> Result<()> {
        for flush_first in [false, true] {
            for mut config in configurations() {
                config.document_checkpoint.enabled = false;
                let directory = tempfile::tempdir()?;
                let core = WarmCore::new(
                    64,
                    Some(directory.path().display().to_string()),
                    Some(config),
                )?;
                core.memorize_document(document("deleted", "old"))?;
                core.memorize_document(document("kept", "live"))?;
                let path = directory.path().join("documents.text");
                let old_file = std::fs::File::open(&path)?;
                let mut expected = std::fs::read(&path)?;
                let span = core.documents.read().get("deleted").unwrap().chunks[0]
                    .text_at
                    .unwrap();
                let start = span.0 as usize;
                let end = start + span.1 as usize;
                expected[start..end].fill(0);
                core.sync_text_segment()?;
                let error = core
                    .compact_impl(
                        || {
                            core.documents.write().make_text_read_only(&path).unwrap();
                            let deleted = core.delete_document("deleted").unwrap_err();
                            assert!(deleted.is::<crate::CommittedMutationError>());
                        },
                        || {},
                        true,
                        &JobState::foreground(),
                    )
                    .expect_err("canonical replacement discarded failed scrub cleanup");
                assert!(error.is::<crate::CommittedMutationError>());
                assert!(format!("{error:#}").contains("scrubbing chunk text"));
                assert!(core.get_document("deleted")?.is_none());
                let failed_segment = core.documents.read().text_segment().unwrap();
                assert!(failed_segment.is_scrubbed(span.0, span.1));
                assert!(failed_segment.sync().is_err());
                assert_ne!(&std::fs::read(&path)?[start..end], &expected[start..end]);
                assert_eq!(
                    core.get_document("kept")?.unwrap().text.as_deref(),
                    Some("needle durable source")
                );

                core.documents.write().restore_text_writes(&path)?;
                let recovered = core.documents.read().text_segment().unwrap();
                if flush_first {
                    core.flush()?;
                    assert_eq!(std::fs::read(&path)?, expected);
                }
                core.canonicalize_documents()?;
                assert!(!Arc::ptr_eq(
                    &recovered,
                    &core.documents.read().text_segment().unwrap()
                ));
                let mut old_bytes = vec![0; expected.len()];
                crate::core::durable_file::positioned_read(&old_file, &mut old_bytes, 0)?;
                assert_eq!(old_bytes, expected);
                assert_eq!(
                    core.get_document("kept")?.unwrap().text.as_deref(),
                    Some("needle durable source")
                );
                assert!(core.get_document("deleted")?.is_none());
            }
        }
        Ok(())
    }

    #[test]
    fn scrubbing_releases_deleted_dense_owners_even_below_training_threshold() -> Result<()> {
        for count in [128, 129] {
            for config in configurations() {
                let directory = tempfile::tempdir()?;
                let path = directory.path().display().to_string();
                let core = WarmCore::new(1024, Some(path.clone()), Some(config.clone()))?;
                core.memorize_documents(
                    (0..count)
                        .map(|i| document(&format!("row-{i:03}"), "1"))
                        .collect(),
                )?;
                core.train_document_index()?;
                let owner = Arc::clone(core.documents.read().get("row-000").unwrap());
                core.delete_document("row-000")?;
                assert!(Arc::strong_count(&owner) > 1);
                core.compact_scrubbing()?;
                assert_eq!(Arc::strong_count(&owner), 1);
                assert_eq!(core.documents.read().dense_index_trained(), count > 128);
                drop(core);
                let reopened = WarmCore::new(1024, Some(path), Some(config))?;
                assert!(!reopened.has_document("row-000"));
                assert_eq!(reopened.document_count(), count - 1);
            }
        }
        Ok(())
    }

    #[test]
    fn published_compaction_failure_reports_a_committed_outcome_and_reopens() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = Some(dir.path().display().to_string());
        let core = WarmCore::new(256, path.clone(), Some(config()))?;
        core.memorize_document(document("kept", "v1"))?;
        let before = core.revision();
        let error = core
            .compact_impl(
                || {},
                || {
                    std::fs::create_dir(dir.path().join("indices.json")).unwrap();
                },
                false,
                &JobState::foreground(),
            )
            .unwrap_err();
        assert!(error.is::<crate::CommittedMutationError>(), "{error:#}");
        assert!(core.revision() != before);
        assert!(core.has_document("kept"));
        std::fs::remove_dir(dir.path().join("indices.json"))?;
        drop(core);
        let core = WarmCore::new(256, path, Some(config()))?;
        assert_eq!(
            core.get_document("kept").unwrap().unwrap().text.as_deref(),
            Some("needle durable source")
        );
        core.compact()?;
        Ok(())
    }

    pub(in crate::core::engine) fn seed(core: &WarmCore) -> Result<()> {
        core.memorize_document(document("replace", "old"))?;
        core.memorize_document(document("delete", "old"))?;
        core.memorize("vector".into(), core.encode_text("original"))?;
        core.memorize("remove".into(), core.encode_text("removed"))?;
        core.add_relation(&serde_json::from_value(json!({
            "sourceId": "a", "relationType": "knows", "targetId": "b",
            "properties": null, "validFrom": 0, "validTo": 0,
        }))?)?;
        Ok(())
    }

    pub(in crate::core::engine) fn mutate(core: &WarmCore) -> Result<()> {
        core.memorize_documents(vec![document("replace", "new"), document("insert", "new")])?;
        core.delete_document("delete")?;
        core.memorize("vector".into(), core.encode_text("replacement"))?;
        core.delete("remove")?;
        core.remove_relation("a", "knows", "b")?;
        Ok(())
    }

    pub(in crate::core::engine) fn assert_current(core: &WarmCore) -> Result<serde_json::Value> {
        let options = SearchOptions {
            embedding: Some(vec![1.0, 0.0]),
            source_uri: Some("source:new".into()),
            filter: Some(json!({"version": "new"})),
            ..Default::default()
        };
        let results = core.search_documents("needle", &options)?;
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| r.version == "new"
            && r.source_uri.as_deref() == Some("source:new")
            && r.semantic_score == Some(1.0)));
        assert_eq!(core.relation_count(), 0);
        assert_eq!(core.vector_count(), 3);
        assert_eq!(
            core.query(&core.encode_text("replacement"), 1).unwrap()[0].id,
            "vector"
        );
        Ok(serde_json::to_value(results)?)
    }

    #[test]
    fn compaction_replays_acknowledged_writes_and_preserves_batch_frames() -> Result<()> {
        for config in configurations() {
            let directory = tempfile::tempdir()?;
            let path = directory.path().display().to_string();
            let core = Arc::new(WarmCore::new(
                1024,
                Some(path.clone()),
                Some(config.clone()),
            )?);
            seed(&core)?;
            let writer_core = Arc::clone(&core);
            let (start_tx, start_rx) = mpsc::channel();
            let (done_tx, done_rx) = mpsc::channel();
            let writer = std::thread::spawn(move || -> Result<()> {
                start_rx.recv()?;
                mutate(&writer_core)?;
                assert_current(&writer_core)?;
                done_tx.send(())?;
                Ok(())
            });
            let compacted = core.compact_impl(
                || {
                    start_tx.send(()).unwrap();
                    done_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("compaction snapshot blocked mutations or queries");
                },
                || {},
                false,
                &JobState::foreground(),
            );
            writer.join().unwrap()?;
            compacted?;
            let expected = assert_current(&core)?;
            let mut offset = 0;
            let mut batch_frames = 0;
            while offset < core.arena.stats().used_bytes {
                let (data, _) = core.arena_read_frame(offset)?;
                let operations = super::super::journal::decode(&data)?;
                if operations.len() == 2 {
                    batch_frames += 1;
                    assert!(operations
                        .iter()
                        .all(|op| matches!(op, Mutation::Document(_))));
                }
                offset = core.arena.next_offset(offset)?;
            }
            assert_eq!(batch_frames, 1);
            drop(core);
            let restored = WarmCore::new(1024, Some(path), Some(config))?;
            assert_eq!(assert_current(&restored)?, expected);
        }
        Ok(())
    }

    #[test]
    fn compaction_snapshot_shares_document_payloads_after_replacement() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let core = WarmCore::new(
            1024,
            Some(directory.path().display().to_string()),
            Some(config()),
        )?;
        core.memorize_document(document("replace", "old"))?;
        let snapshot = core.compaction_snapshot(
            "gen-test",
            std::path::Path::new("."),
            true,
            &JobState::foreground(),
        )?;
        let owner = core.documents.read().shared_values().next().unwrap();
        assert!(Arc::ptr_eq(&owner, &snapshot.documents[0]));
        let dense_pointer = owner.chunks[0].embedding.as_ref().unwrap().as_ptr();
        core.memorize_document(document("replace", "new"))?;
        assert_eq!(snapshot.documents[0].version, "old");
        assert_eq!(
            snapshot.documents[0].chunks[0]
                .embedding
                .as_ref()
                .unwrap()
                .as_ptr(),
            dense_pointer
        );
        Ok(())
    }

    #[test]
    fn compaction_replay_crash_child() -> Result<()> {
        let Ok(root) = crate::compatibility::var("WARM_TEST_CORE_REPLAY_ROOT") else {
            return Ok(());
        };
        let encrypted =
            crate::compatibility::var("WARM_TEST_CORE_REPLAY_ENCRYPTED").as_deref() == Ok("true");
        let config = configurations()
            .find(|config| config.security.encryption_enabled == encrypted)
            .unwrap();
        let core = WarmCore::new(1024, Some(root), Some(config))?;
        seed(&core)?;
        core.compact_impl(
            || mutate(&core).unwrap(),
            || {},
            false,
            &JobState::foreground(),
        )
    }

    #[test]
    fn compaction_replayed_writes_survive_each_publication_interruption() -> Result<()> {
        for config in configurations() {
            for phase in ["staged", "published", "mapped"] {
                let directory = tempfile::tempdir()?;
                let output = std::process::Command::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "core::engine::compaction::tests::compaction_replay_crash_child",
                    ])
                    .env("WARM_TEST_CORE_REPLAY_ROOT", directory.path())
                    .env(
                        "WARM_TEST_CORE_REPLAY_ENCRYPTED",
                        config.security.encryption_enabled.to_string(),
                    )
                    .env("WARM_TEST_COMPACTION_PHASE", phase)
                    .output()?;
                assert_eq!(output.status.code(), Some(73), "{phase}: {output:?}");
                let core = WarmCore::new(
                    1024,
                    Some(directory.path().display().to_string()),
                    Some(config.clone()),
                )?;
                assert_current(&core)?;
                core.memorize_document(document("after-recovery", "recovered"))?;
                core.compact()?;
            }
        }
        Ok(())
    }

    fn lexical(id: &str, version: &str, text: &str) -> DocumentInput {
        serde_json::from_value(json!({"id": id, "version": version, "text": text})).unwrap()
    }

    fn lexical_options() -> crate::core::documents::IngestOptions {
        crate::core::documents::IngestOptions {
            encode: crate::core::documents::EncodeMode::Lexical,
            ..Default::default()
        }
    }

    /// Hits of a few queries over every lexical fixture document, scores as bits.
    fn lexical_answers(core: &WarmCore) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for query in ["alpha", "beta gamma", "delta", "after"] {
            for hit in core.search_documents(query, &SearchOptions::default())? {
                out.push(format!(
                    "{query}:{}:{}:{:x}",
                    hit.document_id,
                    hit.version,
                    hit.score.to_bits()
                ));
            }
        }
        Ok(out)
    }

    #[test]
    fn checkpoint_compaction_crash_child() -> Result<()> {
        let Ok(root) = crate::compatibility::var("WARM_TEST_CHECKPOINT_ROOT") else {
            return Ok(());
        };
        let encrypted =
            crate::compatibility::var("WARM_TEST_CHECKPOINT_ENCRYPTED").as_deref() == Ok("true");
        let mut config = configurations()
            .find(|config| config.security.encryption_enabled == encrypted)
            .unwrap();
        config.embedding_space = None;
        // The parent wrote the first checkpoint; this compaction replaces it and is cut short.
        let core = WarmCore::new(1024, Some(root), Some(config))?;
        let options = lexical_options();
        core.compact_impl(
            || {
                core.memorize_documents_with(vec![lexical("replace", "2", "beta beta")], &options)
                    .unwrap();
                core.delete_document("delete").unwrap();
            },
            || {},
            false,
            &JobState::foreground(),
        )
    }

    /// A checkpoint compaction interrupted at each publication step reopens to the state every
    /// acknowledged write reached, exactly as a store without checkpoints replays it.
    #[test]
    fn checkpoint_compaction_survives_each_publication_interruption() -> Result<()> {
        for config in configurations() {
            let mut config = config;
            config.embedding_space = None;
            let reference = {
                let directory = tempfile::tempdir()?;
                let mut plain = config.clone();
                plain.document_checkpoint.enabled = false;
                let core = WarmCore::new(
                    1024,
                    Some(directory.path().display().to_string()),
                    Some(plain),
                )?;
                let options = lexical_options();
                core.memorize_documents_with(
                    vec![
                        lexical("keep", "1", "alpha beta gamma"),
                        lexical("replace", "2", "beta beta"),
                    ],
                    &options,
                )?;
                lexical_answers(&core)?
            };
            for phase in ["staged", "published", "mapped"] {
                let directory = tempfile::tempdir()?;
                {
                    let core = WarmCore::new(
                        1024,
                        Some(directory.path().display().to_string()),
                        Some(config.clone()),
                    )?;
                    core.memorize_documents_with(
                        vec![
                            lexical("keep", "1", "alpha beta gamma"),
                            lexical("replace", "1", "alpha delta"),
                            lexical("delete", "1", "gamma delta delta"),
                        ],
                        &lexical_options(),
                    )?;
                    core.compact()?;
                }
                let output = std::process::Command::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "core::engine::compaction::tests::checkpoint_compaction_crash_child",
                    ])
                    .env("WARM_TEST_CHECKPOINT_ROOT", directory.path())
                    .env(
                        "WARM_TEST_CHECKPOINT_ENCRYPTED",
                        config.security.encryption_enabled.to_string(),
                    )
                    .env("WARM_TEST_COMPACTION_PHASE", phase)
                    .output()?;
                assert_eq!(output.status.code(), Some(73), "{phase}: {output:?}");
                let generation = crate::core::durable_file::arena_generation(
                    &directory.path().join("vectors_data.bin"),
                )?;
                assert!(
                    generation.join(super::super::image::FILE).exists(),
                    "{phase}: the live generation holds a checkpoint"
                );
                let core = WarmCore::new(
                    1024,
                    Some(directory.path().display().to_string()),
                    Some(config.clone()),
                )?;
                assert_eq!(lexical_answers(&core)?, reference, "{phase}");
                assert!(!core.has_document("delete"), "{phase}");
            }
        }
        Ok(())
    }

    #[test]
    fn concurrent_compactors_serialize_without_losing_intervening_mutations() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().display().to_string();
        let core = Arc::new(WarmCore::new(1024, Some(path.clone()), Some(config()))?);
        seed(&core)?;
        let other_core = Arc::clone(&core);
        let (start_tx, start_rx) = mpsc::channel();
        let other = std::thread::spawn(move || -> Result<()> {
            start_rx.recv()?;
            other_core.compact()
        });
        core.compact_impl(
            || {
                start_tx.send(()).unwrap();
                assert!(core.compaction.try_lock().is_none());
                mutate(&core).unwrap();
            },
            || {},
            false,
            &JobState::foreground(),
        )?;
        other.join().unwrap()?;
        let expected = assert_current(&core)?;
        drop(core);
        let restored = WarmCore::new(1024, Some(path), Some(config()))?;
        assert_eq!(assert_current(&restored)?, expected);
        Ok(())
    }

    #[test]
    fn replay_rejects_partial_frames_and_accepts_exact_capture_boundaries() -> Result<()> {
        for delta in [-1_isize, 0, 1] {
            let directory = tempfile::tempdir()?;
            let core = WarmCore::new(1024, Some(directory.path().display().to_string()), None)?;
            let mut cursor = core.arena.stats().used_bytes;
            core.memorize("after".into(), core.encode_text("acknowledged"))?;
            let stage = tempfile::tempdir_in(directory.path())?;
            let staged = StagedArena::new(stage.path(), None)?.finish()?;
            let mut prepared = staged.prepare_compacted()?;
            let end = core
                .arena
                .stats()
                .used_bytes
                .checked_add_signed(delta)
                .unwrap();
            let result = core
                .arena
                .replay_compaction_tail(&mut prepared, &mut cursor, end);
            assert_eq!(result.is_ok(), delta == 0);
            assert!(!core.storage_path.join("vectors_data.bin/CURRENT").exists());
            assert_eq!(
                core.query(&core.encode_text("acknowledged"), 1).unwrap()[0].id,
                "after"
            );
        }
        Ok(())
    }

    #[test]
    fn compaction_writes_after_catchup_survive_publication_and_restart() -> Result<()> {
        for config in configurations() {
            let directory = tempfile::tempdir()?;
            let path = directory.path().display().to_string();
            let core = WarmCore::new(1024, Some(path.clone()), Some(config.clone()))?;
            let initial = crate::EntangledHVec::new_deterministic(1024, 1);
            let during = crate::EntangledHVec::new_deterministic(1024, 2);
            let late = crate::EntangledHVec::new_deterministic(1024, 3);
            assert_ne!(initial.indices(), late.indices());
            assert_ne!(during.indices(), late.indices());
            core.memorize("vector".into(), initial)?;
            core.compact_impl(
                || core.memorize("vector".into(), during).unwrap(),
                || {
                    core.memorize("vector".into(), late.clone()).unwrap();
                    core.memorize_document(document("late", "late")).unwrap();
                },
                false,
                &JobState::foreground(),
            )?;
            let expected =
                serde_json::to_value(core.search_documents("needle", &Default::default())?)?;
            assert_eq!(expected[0]["version"], "late");
            drop(core);
            let restored = WarmCore::new(1024, Some(path), Some(config))?;
            assert_eq!(
                restored
                    .shards
                    .read()
                    .get_vector("vector")
                    .unwrap()
                    .indices(),
                late.indices()
            );
            assert_eq!(
                serde_json::to_value(restored.search_documents("needle", &Default::default())?)?,
                expected
            );
        }
        Ok(())
    }

    fn add(core: &WarmCore, id: &str, text: &str) -> Result<()> {
        core.memorize_document_with(
            lexical(id, "1", text),
            &crate::core::documents::IngestOptions {
                encode: crate::core::documents::EncodeMode::Lexical,
                ..Default::default()
            },
        )?;
        Ok(())
    }

    /// An unencrypted store served from the checkpoint of its live generation.
    fn served(dir: &std::path::Path, scrub_every: bool) -> Result<WarmCore> {
        let open = || {
            let mut config = WarmConfig::unencrypted();
            config.scrub_every_compaction = scrub_every;
            WarmCore::new(256, Some(dir.display().to_string()), Some(config))
        };
        let core = open()?;
        for n in 0..20 {
            add(
                &core,
                &format!("d{n:02}"),
                &format!("keepword text number{n}"),
            )?;
        }
        core.compact()?;
        drop(core);
        let core = open()?;
        assert!(core.documents.read().has_base(), "served from a checkpoint");
        Ok(core)
    }

    /// The files of `dir`, held open so that they can be read once unlinked.
    fn hold(dir: &std::path::Path) -> Vec<std::fs::File> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| std::fs::File::open(entry.unwrap().path()).unwrap())
            .collect()
    }

    fn holds(files: &mut [std::fs::File], needle: &str) -> bool {
        use std::io::{Read, Seek};
        files.iter_mut().any(|file| {
            let mut bytes = Vec::new();
            file.rewind().unwrap();
            file.read_to_end(&mut bytes).unwrap();
            bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
        })
    }

    fn assert_readable(core: &WarmCore, ids: std::ops::Range<usize>) -> Result<()> {
        for n in ids {
            let text = core.get_document(&format!("d{n:02}"))?.unwrap().text;
            assert_eq!(text.as_deref(), Some(&*format!("keepword text number{n}")));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_compaction_overwrites_a_served_checkpoint_only_after_leaving_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = served(dir.path(), true)?;
        let mut old = hold(&core.arena.data_dir());
        assert!(holds(&mut old, "number7"));
        core.compact_impl(
            || add(&core, "tail", "written meanwhile").unwrap(),
            || {},
            false,
            &JobState::foreground(),
        )?;
        assert_readable(&core, 0..20)?;
        assert!(!holds(&mut old, "number7"), "the old generation is zeroed");
        core.compact()?;
        assert_readable(&core, 0..20)
    }

    #[cfg(unix)]
    #[test]
    fn a_purge_begun_during_a_compaction_overwrites_the_served_generation_itself() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = served(dir.path(), false)?;
        let mut old = hold(&core.arena.data_dir());
        let mut ticket = None;
        core.compact_impl(
            || {
                ticket = Some(core.mark_purge_pending().unwrap());
                core.delete_document("d00").unwrap();
            },
            || {},
            false,
            &JobState::foreground(),
        )?;
        assert_readable(&core, 1..20)?;
        assert!(holds(&mut old, "number7"), "still served, so not zeroed");
        core.finish_purge(ticket.unwrap())?;
        assert!(!holds(&mut old, "number"), "the purge zeroed it");
        assert_eq!(core.purge_status().pending, 0);
        assert_readable(&core, 1..20)
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_compaction_overwrites_what_it_staged_while_a_purge_waits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut config = WarmConfig::unencrypted();
        config.document_checkpoint.enabled = false;
        let path = Some(dir.path().display().to_string());
        let core = WarmCore::new(256, path, Some(config))?;
        add(&core, "secret", "forgettable")?;
        add(&core, "kept", "retained")?;
        core.compact()?;
        let live = core.arena.data_dir();
        let job = JobState::foreground();
        // The journal stores a word as its stem and ending.
        let (mut staged, mut ticket) = (Vec::new(), None);
        let stopped = core.compact_impl(
            || {},
            || {
                for entry in std::fs::read_dir(live.parent().unwrap()).unwrap() {
                    let path = entry.unwrap().path();
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    if name.starts_with("gen-") && path != live {
                        staged.extend(hold(&path));
                    }
                }
                assert!(holds(&mut staged, "forgett"), "it was staged");
                ticket = Some(core.mark_purge_pending().unwrap());
                core.delete_document("secret").unwrap();
                job.request_cancel();
            },
            false,
            &job,
        );
        assert!(stopped.is_err(), "the compaction was cancelled");
        assert!(!holds(&mut staged, "forgett"), "the staged copy is zeroed");
        core.finish_purge(ticket.unwrap())?;
        assert!(core.get_document("kept")?.is_some());
        Ok(())
    }

    /// What a document holds beside its text counts too: together these exceed a frame's limit.
    #[test]
    fn compaction_splits_documents_with_large_metadata() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let open = || {
            WarmCore::new(
                256,
                Some(dir.path().display().to_string()),
                Some(crate::core::WarmConfig::unencrypted()),
            )
        };
        let core = open()?;
        let note = "n".repeat(60_000);
        for batch in 0..10 {
            let documents = (0..100)
                .map(|i| {
                    serde_json::from_value(serde_json::json!({
                        "id": format!("d{batch}-{i}"), "text": "short", "metadata": {"note": note},
                    }))
                })
                .collect::<serde_json::Result<Vec<_>>>()?;
            core.memorize_documents(documents)?;
        }
        core.compact()?;
        drop(core);
        let stored = open()?.get_document("d9-99")?.unwrap();
        assert_eq!(stored.metadata["note"], serde_json::json!(note));
        Ok(())
    }

    /// Documents share compaction frames up to the byte limit, one over it has its own, and all
    /// of them read back.
    #[test]
    fn compaction_groups_documents_into_frames() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let open = || {
            WarmCore::new(
                256,
                Some(dir.path().display().to_string()),
                Some(crate::core::WarmConfig::unencrypted()),
            )
        };
        let text = |i: usize| match i {
            7 => format!(
                "large {}",
                "words that repeat ".repeat(FRAME_GROUP_BYTES / 18 + 1)
            ),
            _ => format!("document {i} shares most of its words with the others"),
        };
        let core = open()?;
        for i in 0..40 {
            core.memorize_document(serde_json::from_value(
                serde_json::json!({"id": format!("d{i}"), "text": text(i)}),
            )?)?;
        }
        core.delete_document("d3")?;
        let read = |core: &WarmCore| -> anyhow::Result<Vec<_>> {
            (0..40)
                .map(|i| {
                    Ok(core
                        .get_document(&format!("d{i}"))?
                        .map(|d| (d.text, d.chunk_count)))
                })
                .collect()
        };
        let stored = read(&core)?;
        let before = core.arena.stats().used_bytes;
        core.compact()?;
        assert!(core.arena.stats().used_bytes < before);
        let (mut offset, mut frames) = (0, 0);
        while offset < core.arena.stats().used_bytes {
            offset = core.arena.next_offset(offset)?;
            frames += 1;
        }
        assert!((2..=3).contains(&frames), "{frames} frames");
        drop(core);
        let core = open()?;
        assert!(read(&core)? == stored);
        assert!(stored[3].is_none() && stored[7].is_some());
        Ok(())
    }
}
