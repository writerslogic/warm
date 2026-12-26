// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::Context;

use super::dense::{DenseChange, DenseIndex, MAX_ROWS, MIN_ROWS};
use super::positions::Positions;
use super::postings::PostingLists;
use super::screen::ScreenTable;
use super::text::TextSegment;
use super::{SearchOptions, StoredChunk, StoredDocument, VectorState};

/// Tells store instances apart for caches keyed by `generation`, which counts per instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StoreIdentity(u64);

impl Default for StoreIdentity {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// Latest mutations per ID, covered from `from` through `through`. A newer capture permits
/// reclamation; older snapshots then fall back. No deleted document owners are retained.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(super) struct VectorChanges {
    from: Option<u64>,
    through: u64,
    captured: u64,
    id_bytes: usize,
    changes: BTreeMap<String, u64>,
}

#[cfg(not(target_arch = "wasm32"))]
impl VectorChanges {
    fn reset(&mut self, generation: u64) {
        self.from = Some(generation);
        self.through = generation;
        self.captured = generation;
        self.id_bytes = 0;
        self.changes.clear();
    }

    pub(super) fn capture(&mut self, generation: u64) {
        if self.from.is_none() || self.through != generation {
            self.reset(generation);
        }
        self.captured = generation;
    }

    fn record<'a>(
        &mut self,
        previous: u64,
        generation: u64,
        ids: impl IntoIterator<Item = &'a str>,
    ) {
        use super::dense::{MAX_DELTA_DOCUMENTS, MAX_DELTA_ID_BYTES};
        if self.from.is_none() {
            return;
        }
        assert!(
            generation > previous,
            "vector changes must advance generation"
        );
        if self.through != previous {
            self.reset(previous);
        }
        self.through = generation;
        for id in ids {
            if let Some(last) = self.changes.get_mut(id) {
                *last = generation;
                continue;
            }
            if self.changes.len() == MAX_DELTA_DOCUMENTS
                || id.len() > MAX_DELTA_ID_BYTES.saturating_sub(self.id_bytes)
            {
                self.changes.retain(|_, last| *last > self.captured);
                self.id_bytes = self.changes.keys().map(String::len).sum();
                self.from = Some(self.captured);
            }
            if self.changes.len() == MAX_DELTA_DOCUMENTS
                || id.len() > MAX_DELTA_ID_BYTES.saturating_sub(self.id_bytes)
            {
                self.reset(generation);
                return;
            }
            self.id_bytes += id.len();
            self.changes.insert(id.to_owned(), generation);
        }
    }

    pub(super) fn since(
        &self,
        snapshot: u64,
        generation: u64,
    ) -> Option<impl Iterator<Item = &str>> {
        (self.from.is_some_and(|from| from <= snapshot)
            && snapshot <= generation
            && self.through == generation)
            .then(|| {
                self.changes
                    .iter()
                    .filter(move |(_, last)| **last > snapshot)
                    .map(|(id, _)| id.as_str())
            })
    }
}

#[derive(Default)]
pub(crate) struct DocumentStore {
    /// With `generation`, names one state of the lexical index (every mutation advances
    /// `generation`).
    pub(super) identity: StoreIdentity,
    pub(super) documents: BTreeMap<String, Arc<StoredDocument>>,
    vector_record_count: usize,
    pub(super) postings: [PostingLists; 2],
    pub(super) slots: BTreeMap<String, Vec<usize>>,
    pub(super) slot_count: usize,
    pub(super) chunk_count: usize,
    pub(super) word_count: usize,
    pub(super) nonpositional_chunks: usize,
    /// See [`Self::omit_vectors`].
    pub(super) omits_vectors: bool,
    pub(super) multichunk_documents: BTreeSet<String>,
    pub(super) generation: u64,
    pub(super) dense_index: Option<Arc<DenseIndex>>,
    pub(super) dense_changes: BTreeMap<String, DenseChange>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) vector_changes: crate::core::sync::RwLock<VectorChanges>,
    pub(super) embedded_documents: BTreeSet<String>,
    embedded_count: usize,
    owners: Vec<Option<(Arc<StoredDocument>, usize)>>,
    /// Word count of the chunk in each slot, so lexical scoring never touches the document.
    word_counts: Vec<u32>,
    /// Shared immutable position records by slot; empty while no positional chunks are live.
    position_sources: Vec<Option<Arc<Positions>>>,
    free: BTreeSet<usize>,
    sources: BTreeMap<String, BTreeSet<String>>,
    metadata: BTreeMap<(String, String), BTreeSet<String>>,
    #[cfg(not(target_arch = "wasm32"))]
    vectra_filters: crate::core::vector_records::vectra_filter::Index,
    /// Chunk text lives here, not in the documents, once attached.
    text: Option<Arc<TextSegment>>,
    /// Chunks memorized with deferred encoding whose vectors are not installed yet.
    pending_chunks: usize,
    /// Chunks memorized lexical-only (never in the vector index).
    lexical_chunks: usize,
    /// Serializes the store's lazy encoders, so a backlog is encoded once, not per caller.
    encode_gate: Arc<crate::core::sync::Mutex<()>>,
    /// The checkpoint this store is served from, whose live documents count as the store's
    /// (`overlay`): the store holds only documents written since.
    pub(super) base: Option<super::overlay::Base>,
    /// Leading slots the last document reorder laid out ([`Self::apply_slot_order`]), as the
    /// checkpoint records them; the slots written since follow them.
    pub(super) ordered_slots: usize,
    /// Estimated resident bytes of the documents installed since the store was created
    /// (see [`Self::resident_estimate`]); never lowered by deletes, which keeps it an upper bound.
    resident_estimate: usize,
    /// Quantized embeddings for unfiltered hybrid queries. Kept in step with the slots by every
    /// write (a row per embedded chunk), never built or changed by a query; present from
    /// [`SCREEN_TABLE_MIN_CHUNKS`] chunks, for a store not served over a checkpoint.
    screen: Option<Arc<ScreenTable>>,
}

/// Documents below which [`DocumentStore::reorder_slots`] leaves a store in its order.
pub(crate) const REORDER_MIN_DOCUMENTS: usize = 1024;
/// A compaction reorders once one slot in this many was written after the last reorder's.
pub(crate) const REORDER_DUE_SHARE: usize = 4;
use super::image::REORDER_MAX_EDGES;

/// Ends the process when dropped; forgotten once the state it guards is consistent again.
struct AbortOnUnwind;

impl Drop for AbortOnUnwind {
    fn drop(&mut self) {
        std::process::abort();
    }
}

/// Rows of embedded chunks below which a store is scored by a plain scan and keeps no screen table.
const SCREEN_TABLE_MIN_CHUNKS: usize = 2048;

#[cfg(test)]
impl DocumentStore {
    pub(crate) fn make_text_read_only(&mut self, path: &std::path::Path) -> anyhow::Result<()> {
        let segment = self.text.as_ref().context("fixture needs a text segment")?;
        self.text = Some(Arc::new(segment.read_only_copy(path)?));
        Ok(())
    }

    pub(crate) fn restore_text_writes(&mut self, path: &std::path::Path) -> anyhow::Result<()> {
        let segment = self.text.as_ref().context("fixture needs a text segment")?;
        self.text = Some(Arc::new(segment.writable_copy(path)?));
        Ok(())
    }

    pub(crate) fn memory_census(&self) -> super::census::MemoryCensus {
        use std::mem::{size_of, size_of_val};
        let mut census = super::census::MemoryCensus::default();
        for postings in &self.postings {
            postings.record_memory(&mut census);
        }
        census.count("documents", self.documents.len());
        census.count("chunks", self.chunk_count);
        census.bytes(
            "slots.owners.capacity",
            self.owners.capacity() * size_of::<Option<(Arc<StoredDocument>, usize)>>(),
        );
        census.bytes(
            "slots.word_counts.capacity",
            self.word_counts.capacity() * size_of::<u32>(),
        );
        census.bytes(
            "slots.position_sources.capacity",
            self.position_sources.capacity() * size_of::<Option<Arc<Positions>>>(),
        );
        for source in self.position_sources.iter().flatten() {
            source.record_memory(&mut census);
        }
        census.bytes(
            "documents.map.payload",
            self.documents
                .iter()
                .map(|(id, document)| size_of_val(id) + size_of_val(document) + id.capacity())
                .sum(),
        );
        census.bytes(
            "slots.map.payload",
            self.slots
                .iter()
                .map(|(id, slots)| {
                    size_of_val(id)
                        + size_of_val(slots)
                        + id.capacity()
                        + slots.capacity() * size_of::<usize>()
                })
                .sum(),
        );
        census.bytes("slots.free.payload", self.free.len() * size_of::<usize>());
        for document in self.documents.values() {
            census.bytes(
                "documents.arc_records",
                size_of::<StoredDocument>() + 2 * size_of::<usize>(),
            );
            census.bytes(
                "documents.strings",
                document.id.capacity()
                    + document.version.capacity()
                    + document.source_uri.as_ref().map_or(0, String::capacity),
            );
            census.count(
                "documents.with_metadata",
                usize::from(!document.metadata.is_null()),
            );
            census.bytes(
                "chunks.capacity",
                document.chunks.capacity() * size_of::<StoredChunk>(),
            );
            for chunk in &document.chunks {
                census.bytes(
                    "chunks.strings",
                    chunk.id.capacity() + chunk.text.as_ref().map_or(0, String::capacity),
                );
                census.bytes(
                    "chunks.vector_indices.capacity",
                    chunk.vector.indices.capacity() * size_of::<u32>(),
                );
                census.count(
                    "chunks.with_embedding",
                    usize::from(chunk.embedding.is_some()),
                );
                chunk.terms.record_memory(&mut census);
            }
        }
        census.count("unmeasured.metadata_entries", self.metadata.len());
        census.count("unmeasured.source_entries", self.sources.len());
        census.count(
            "unmeasured.multichunk_documents",
            self.multichunk_documents.len(),
        );
        census.count(
            "unmeasured.embedded_documents",
            self.embedded_documents.len(),
        );
        census.count(
            "unmeasured.dense_index",
            usize::from(self.dense_index.is_some()),
        );
        census
    }
}

/// Bytes the estimate adds per chunk and per distinct term of a chunk.
const RESIDENT_PER_CHUNK: usize = 512;
const RESIDENT_PER_TERM: usize = 40;

/// A random starting value for a process-local mutation counter, below 2^53 so increments
/// cannot overflow. A counter that starts here still advances by one per mutation for the
/// caches and handles comparing two readings, but one reading says nothing about how many
/// mutations (inserts and deletes since open) came before it.
pub(crate) fn opaque_counter_start() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    // 53 random bits: values stay exact as JSON numbers read by JavaScript.
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
        >> 11
}

/// Where a canonical rebuild that overwrites what it replaces moves the old segment first.
pub(crate) fn retired_text_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut retired = path.as_os_str().to_owned();
    retired.push(".retired");
    retired.into()
}

/// Where [`DocumentStore::rebuild_canonical`] stages the segment that replaces `path`. A
/// leftover from an interrupted purge holds live text in plaintext; open scrubs it.
pub(crate) fn canonical_staging_path(path: &std::path::Path) -> std::path::PathBuf {
    path.with_extension("text.canonical")
}
/// [`DocumentStore::overlay`]: a checkpoint, its dead document ids, the documents written since.
pub(crate) type Overlay = (
    Arc<super::ServingImage>,
    Vec<String>,
    Vec<Arc<StoredDocument>>,
);

/// A chunk's word count is bounded by the 8 MiB document limit, so it fits a `u32`.
pub(super) fn slot_words(count: usize) -> u32 {
    u32::try_from(count).expect("chunk word count over u32")
}

fn scalar_key(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Null => Some("n".into()),
        serde_json::Value::Bool(v) => Some(format!("b{v}")),
        serde_json::Value::String(v) => Some(format!("s{v}")),
        serde_json::Value::Number(v) if v.is_i64() || v.is_u64() => Some(format!("i{v}")),
        _ => None,
    }
}

/// Index keys of a metadata value: its scalar key, or for a list every distinct element's.
fn metadata_keys(value: &serde_json::Value) -> BTreeSet<String> {
    match value {
        serde_json::Value::Array(items) => items.iter().filter_map(scalar_key).collect(),
        value => scalar_key(value).into_iter().collect(),
    }
}

/// A stored document serialized exactly as the derived form of [`StoredDocument`] with every
/// chunk's text inline, resolving text moved to a segment; the journal and compaction frames
/// carry documents this way, so a restart sees the same bytes as a fresh commit.
pub(crate) struct DocumentWithText<'a> {
    pub(crate) document: &'a StoredDocument,
    pub(crate) segment: Option<&'a TextSegment>,
}

impl serde::Serialize for DocumentWithText<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let d = self.document;
        let mut s = serializer.serialize_struct("StoredDocument", 5)?;
        s.serialize_field("id", &d.id)?;
        s.serialize_field("source_uri", &d.source_uri)?;
        s.serialize_field("version", &d.version)?;
        s.serialize_field("metadata", &d.metadata)?;
        let chunks: Vec<ChunkWithText<'_>> = d
            .chunks
            .iter()
            .map(|chunk| ChunkWithText {
                chunk,
                segment: self.segment,
            })
            .collect();
        s.serialize_field("chunks", &chunks)?;
        s.end()
    }
}

struct ChunkWithText<'a> {
    chunk: &'a StoredChunk,
    segment: Option<&'a TextSegment>,
}

impl serde::Serialize for ChunkWithText<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let c = self.chunk;
        let mut s = serializer.serialize_struct("StoredChunk", 9)?;
        s.serialize_field("id", &c.id)?;
        let text = try_text_of(c, self.segment).map_err(<S::Error as serde::ser::Error>::custom)?;
        s.serialize_field("text", &text)?;
        s.serialize_field("start_byte", &c.start_byte)?;
        s.serialize_field("end_byte", &c.end_byte)?;
        s.serialize_field("vector", &c.vector)?;
        s.serialize_field("embedding", &c.embedding)?;
        s.serialize_field("terms", &c.terms)?;
        s.serialize_field("word_count", &c.word_count)?;
        s.serialize_field("stemmed", &c.stemmed)?;
        if !c.vector_state.is_encoded() {
            s.serialize_field("vector_state", &c.vector_state)?;
        }
        s.end()
    }
}

/// A chunk's text from its inline copy or the segment holding it.
pub(super) fn try_text_of(
    chunk: &StoredChunk,
    segment: Option<&TextSegment>,
) -> anyhow::Result<Option<String>> {
    match (&chunk.text, chunk.text_at) {
        (Some(text), _) => Ok(Some(text.clone())),
        (None, Some((at, len, checksum))) => Ok(Some(
            segment
                .context("chunk text moved to a segment the store no longer has")?
                .read(at, len, checksum)?,
        )),
        (None, None) => Ok(None),
    }
}

/// Whether the segment record holding a chunk's text was scrubbed (its document replaced or
/// deleted since the chunk was captured).
pub(super) fn text_scrubbed(chunk: &StoredChunk, segment: Option<&TextSegment>) -> bool {
    chunk.text.is_none()
        && chunk
            .text_at
            .zip(segment)
            .is_some_and(|((at, len, _), segment)| segment.is_scrubbed(at, len))
}

fn remove_secondary<K: Ord>(map: &mut BTreeMap<K, BTreeSet<String>>, key: &K, id: &str) {
    let posting = map.get_mut(key).expect("missing document filter posting");
    assert!(posting.remove(id), "missing document from filter posting");
    if posting.is_empty() {
        map.remove(key);
    }
}

fn set_position_source(
    sources: &mut Vec<Option<Arc<Positions>>>,
    slot_count: usize,
    slot: usize,
    positions: &Option<Arc<Positions>>,
) {
    if positions.is_none() && sources.is_empty() {
        return;
    }
    sources.resize_with(slot_count, || None);
    sources[slot] = positions.clone();
}

/// Moves `slot`'s postings from `old` to `new`; `words` already holds the new chunk's length.
fn replace_postings(
    postings: &mut [PostingLists; 2],
    old: &StoredChunk,
    new: &StoredChunk,
    slot: usize,
    words: &[u32],
) {
    for term in old.terms.keys() {
        if old.stemmed != new.stemmed || !new.terms.contains_key(term) {
            postings[usize::from(old.stemmed)].remove(term, slot, words);
        }
    }
    let mut old_terms = (&old.terms).into_iter().enumerate().peekable();
    for (index, (term, &frequency)) in (&new.terms).into_iter().enumerate() {
        while old_terms.peek().is_some_and(|(_, (old, _))| *old < term) {
            old_terms.next();
        }
        let ordinal = if new.terms.positions.is_some() {
            index as u32 + 1
        } else {
            0
        };
        let list = &mut postings[usize::from(new.stemmed)];
        let previous = old_terms
            .peek()
            .filter(|(_, (old_term, _))| old.stemmed == new.stemmed && *old_term == term);
        if let Some(&(old_index, (_, &old_frequency))) = previous {
            if new.word_count < old.word_count {
                list.invalidate_length(term, slot);
            }
            let old_ordinal = if old.terms.positions.is_some() {
                old_index as u32 + 1
            } else {
                0
            };
            if frequency != old_frequency || ordinal != old_ordinal {
                list.set_entry(term, slot, frequency, Some(ordinal), words);
            }
        } else {
            list.insert_with_ordinal(term, slot, frequency, ordinal, words);
        }
    }
}

impl DocumentStore {
    pub(crate) fn embedded_count(&self) -> usize {
        self.embedded_count
    }

    /// Chunks whose deferred encoding has not been installed yet.
    pub(crate) fn pending_vector_count(&self) -> usize {
        self.pending_chunks
    }

    /// Chunks memorized lexical-only.
    pub(crate) fn lexical_vector_count(&self) -> usize {
        self.lexical_chunks
    }

    /// The lock lazy encoders of this store take for the duration of a backlog.
    pub(crate) fn encode_gate(&self) -> Arc<crate::core::sync::Mutex<()>> {
        Arc::clone(&self.encode_gate)
    }

    fn count_vector_state(&mut self, state: VectorState, added: bool) {
        let counter = match state {
            VectorState::Encoded => return,
            VectorState::Pending => &mut self.pending_chunks,
            VectorState::Lexical => &mut self.lexical_chunks,
        };
        let next = if added {
            counter.checked_add(1)
        } else {
            counter.checked_sub(1)
        };
        *counter = next.expect("document vector state count out of range");
    }

    /// Applies the net change of pending and lexical chunk counts of a replacement.
    fn shift_vector_states(&mut self, pending: isize, lexical: isize) {
        self.pending_chunks = self
            .pending_chunks
            .checked_add_signed(pending)
            .expect("document vector state count out of range");
        self.lexical_chunks = self
            .lexical_chunks
            .checked_add_signed(lexical)
            .expect("document vector state count out of range");
    }

    pub(crate) fn dense_index_trained(&self) -> bool {
        self.dense_index
            .as_ref()
            .is_some_and(|index| index.generation == self.generation)
    }

    pub(crate) fn dense_index_recommended(&self) -> bool {
        self.dense_index.is_none() && (MIN_ROWS..=MAX_ROWS).contains(&self.embedded_count)
    }

    pub(crate) fn discard_stale_dense_index(&mut self) {
        if !self.dense_index_trained() {
            self.dense_index = None;
            self.dense_changes.clear();
        }
    }

    fn advance_generation(&mut self) {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("document generation overflow");
    }

    fn track_dense_change(&mut self, id: &str, chunks: usize, previous: Option<&StoredDocument>) {
        use super::dense::{MAX_DELTA_CHUNKS, MAX_DELTA_DOCUMENTS, MAX_DELTA_ID_BYTES};
        if self.dense_index.is_none() {
            return;
        }
        let documents =
            self.dense_changes.len() + usize::from(!self.dense_changes.contains_key(id));
        let rows = self
            .dense_changes
            .values()
            .map(|change| change.chunks)
            .sum::<usize>()
            - self.dense_changes.get(id).map_or(0, |change| change.chunks);
        let bytes = self.dense_changes.keys().map(String::len).sum::<usize>()
            + if self.dense_changes.contains_key(id) {
                0
            } else {
                id.len()
            };
        if documents > MAX_DELTA_DOCUMENTS
            || chunks > MAX_DELTA_CHUNKS.saturating_sub(rows)
            || bytes > MAX_DELTA_ID_BYTES
        {
            self.dense_index = None;
            self.dense_changes.clear();
        } else if let Some(change) = self.dense_changes.get_mut(id) {
            change.chunks = chunks;
        } else {
            // Keep the first replaced owner: every captured index pins its indexed allocations.
            self.dense_changes.insert(
                id.to_owned(),
                DenseChange {
                    chunks,
                    previous_owner: previous
                        .map(|document| document as *const StoredDocument as usize),
                },
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn values(&self) -> impl Iterator<Item = &StoredDocument> {
        self.documents.values().map(Arc::as_ref)
    }

    pub(crate) fn shared_values(&self) -> impl Iterator<Item = Arc<StoredDocument>> + '_ {
        self.documents.values().cloned()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn shared_values_from(
        &self,
        from: &str,
    ) -> impl Iterator<Item = Arc<StoredDocument>> + '_ {
        self.documents
            .range::<str, _>((std::ops::Bound::Included(from), std::ops::Bound::Unbounded))
            .map(|(_, document)| Arc::clone(document))
    }

    /// A chunk's text from its inline copy or this store's text segment.
    pub(crate) fn try_chunk_text(&self, chunk: &StoredChunk) -> anyhow::Result<Option<String>> {
        try_text_of(chunk, self.text.as_deref())
    }

    /// Whether document `id` is stored, here or live in the checkpoint under the store.
    pub(crate) fn contains_key(&self, id: &str) -> bool {
        self.documents.contains_key(id)
            || self
                .base
                .as_ref()
                .is_some_and(|base| base.live(id).is_some())
    }

    /// A store of no documents of its own over the checkpoint `base`.
    pub(crate) fn over(base: super::overlay::Base) -> Self {
        Self {
            base: Some(base),
            ..Self::opened()
        }
    }

    /// Estimated resident bytes of what this store holds: per chunk a record and its slot
    /// entries, per distinct term of a chunk its share of the postings and the chunk's term
    /// table. Measured against the process's resident memory in `docs/file-format/index.md`.
    pub(crate) fn resident_estimate(&self) -> usize {
        self.resident_estimate
    }

    /// What a streaming checkpoint merge reads under this store: `Some(None)` for a store with
    /// no checkpoint under it, `Some(Some(image))` for one over an intact checkpoint, `None`
    /// when a checkpoint document is dead (the merge copies documents wholesale).
    pub(crate) fn merge_base(&self) -> Option<Option<&super::image::ServingImage>> {
        match &self.base {
            None => Some(None),
            Some(base) if base.intact() => Some(Some(&*base.image)),
            Some(_) => None,
        }
    }

    /// Whether [`super::merge_checkpoint`] can write this store's checkpoint.
    pub(crate) fn can_merge_checkpoint(&self) -> bool {
        self.merge_base()
            .is_some_and(|base| super::image::can_merge(base, self))
    }

    /// Lets an image be written of a store with encoded chunks, without their vectors. Only for
    /// an image the journal stands behind.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn omit_vectors(&mut self) {
        self.omits_vectors = true;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn holds_vectors(&self) -> bool {
        self.documents.values().any(|document| {
            document
                .chunks
                .iter()
                .any(|chunk| chunk.vector_state.is_encoded())
        })
    }

    /// Bytes of the checkpoint under this store, for the fold schedule; 0 when there is none.
    pub(crate) fn base_bytes(&self) -> usize {
        self.base
            .as_ref()
            .map_or(0, |base| base.image.schedule_bytes())
    }

    /// Whether the store is served from a checkpoint (see [`Self::over`]).
    pub(crate) fn has_base(&self) -> bool {
        self.base.is_some()
    }

    /// For a store served from a checkpoint: the checkpoint, the ids of its dead documents, and
    /// the documents written since, in id order.
    pub(crate) fn overlay(&self) -> Option<Overlay> {
        let base = self.base.as_ref()?;
        let dead = base
            .dead_ordinals()
            .map(|ordinal| base.image.id(ordinal).to_owned())
            .collect();
        Some((
            Arc::clone(&base.image),
            dead,
            self.documents.values().cloned().collect(),
        ))
    }

    /// Marks checkpoint document `id` dead if it is live there; true if it was.
    fn kill_base(&mut self, id: &str) -> bool {
        let Some(base) = self.base.as_mut() else {
            return false;
        };
        let Some(ordinal) = base.live(id) else {
            return false;
        };
        base.kill(ordinal);
        #[cfg(not(target_arch = "wasm32"))]
        let previous = self.generation;
        self.generation = self
            .generation
            .checked_add(1)
            .expect("document generation overflow");
        #[cfg(not(target_arch = "wasm32"))]
        self.vector_changes
            .write()
            .record(previous, self.generation, [id]);
        true
    }

    /// The screen table for queries of `dimensions`: kept current by the writes, so a query only
    /// reads it. `None` below `SCREEN_TABLE_MIN_CHUNKS` chunks, for a store served over a
    /// checkpoint, and for queries of another length than the table's.
    pub(super) fn screen_table(&self, dimensions: usize) -> Option<Arc<ScreenTable>> {
        self.screen
            .as_ref()
            .filter(|table| table.dimensions() == dimensions)
            .map(Arc::clone)
    }

    /// Whether the kept screen table equals one built from the slots now (a write that left a
    /// row behind makes them differ), and whether a table exists exactly when it should.
    #[cfg(test)]
    pub(super) fn screen_matches_rebuild(&self) -> bool {
        let mut fresh = self.clone_screen_state();
        fresh.refresh_screen();
        match (&self.screen, &fresh.screen) {
            (Some(kept), Some(built)) => **kept == **built,
            (None, None) => true,
            _ => false,
        }
    }

    /// A store with this one's slots and no screen table, for [`Self::screen_matches_rebuild`].
    #[cfg(test)]
    fn clone_screen_state(&self) -> Self {
        Self {
            owners: self.owners.clone(),
            chunk_count: self.chunk_count,
            embedded_count: self.embedded_count,
            ..Self::default()
        }
    }

    /// Sets the screen row of `slot` (a write under way keeps the table in step).
    fn screen_set(&mut self, slot: usize, embedding: Option<&super::Embedding>) {
        if let Some(table) = &mut self.screen {
            Arc::make_mut(table).set(slot, embedding);
        }
    }

    /// Creates or drops the screen table once a write has settled: dropped for a store served
    /// over a checkpoint or below the chunk threshold; else built, from the first embedded
    /// chunk's dimension, when the store crosses the threshold.
    fn refresh_screen(&mut self) {
        if self.base.is_some() || self.chunk_count < SCREEN_TABLE_MIN_CHUNKS {
            self.screen = None;
            return;
        }
        if self.screen.is_some() || self.embedded_count == 0 {
            return;
        }
        let dimensions = self
            .owners
            .iter()
            .flatten()
            .find_map(|(document, chunk)| document.chunks[*chunk].embedding.as_ref())
            .map_or(0, |embedding| embedding.len());
        if dimensions == 0 || dimensions > super::screen::MAX_DIMENSIONS {
            return;
        }
        self.screen = Some(Arc::new(ScreenTable::build(
            self.owners.len(),
            dimensions,
            self.owners.iter().enumerate().filter_map(|(slot, owner)| {
                let (document, chunk) = owner.as_ref()?;
                Some((slot, document.chunks[*chunk].embedding.as_ref()?))
            }),
        )));
    }

    pub(crate) fn get(&self, id: &str) -> Option<&Arc<StoredDocument>> {
        self.documents.get(id)
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn only_vector_records(&self) -> bool {
        self.base.is_none() && self.vector_record_count == self.documents.len()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn vector_search_only_records(&self) -> bool {
        // Checkpoint images have no embeddings; all searchable rows are in the overlay.
        self.vector_record_count == self.documents.len()
    }

    pub(crate) fn metadata_candidates(
        &self,
        filter: Option<&serde_json::Value>,
    ) -> Option<&BTreeSet<String>> {
        static EMPTY: BTreeSet<String> = BTreeSet::new();
        let mut smallest: Option<&BTreeSet<String>> = None;
        for (key, value) in filter
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(value) = super::indexed_equality(value).and_then(scalar_key) {
                let Some(ids) = self.metadata.get(&(key.clone(), value)) else {
                    return Some(&EMPTY);
                };
                if smallest.is_none_or(|best| ids.len() < best.len()) {
                    smallest = Some(ids);
                }
            }
        }
        smallest
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn vectra_filter_candidates(
        &self,
        filter: &crate::core::vector_records::vectra_filter::Filter,
    ) -> anyhow::Result<Option<&BTreeSet<String>>> {
        self.vectra_filters.validate()?;
        Ok(self.vectra_filters.candidates(filter))
    }

    pub(super) fn candidate_ids<'a>(
        &'a self,
        options: &'a SearchOptions,
    ) -> Option<Vec<&'a String>> {
        let mut smallest = self.metadata_candidates(options.filter.as_ref());
        if let Some(uri) = &options.source_uri {
            let Some(ids) = self.sources.get(uri) else {
                return Some(Vec::new());
            };
            if smallest.is_none_or(|best| ids.len() < best.len()) {
                smallest = Some(ids);
            }
        }
        if let Some(ids) = options
            .document_ids
            .as_ref()
            .filter(|ids| smallest.is_none_or(|best| ids.len() < best.len()))
        {
            let ids: BTreeSet<_> = ids.iter().collect();
            return Some(
                ids.into_iter()
                    .filter(|id| self.documents.contains_key(*id))
                    .collect(),
            );
        }
        smallest.map(|ids| ids.iter().collect())
    }

    #[cfg(test)]
    pub(crate) fn insert(&mut self, id: String, document: impl Into<Arc<StoredDocument>>) {
        let document = document.into();
        assert_eq!(id, document.id, "document key differs from document ID");
        self.insert_batch(vec![document])
            .expect("fixture document insertion");
    }

    /// Inserts `documents` in order, reaching the state the same inserts one at a time
    /// reach: slots are assigned in document and chunk order, chunk text goes to the segment
    /// in that order, and a document that replaces a stored one (or repeats an id earlier in
    /// the batch) takes the replacement path at its turn. The maximal runs of new, distinct
    /// documents between those are indexed in bulk (`postings::index_chunks`).
    pub(crate) fn insert_batch(
        &mut self,
        mut documents: Vec<Arc<StoredDocument>>,
    ) -> anyhow::Result<()> {
        Self::share_document_terms(&mut documents.iter_mut().collect::<Vec<_>>());
        let documents = documents
            .into_iter()
            .map(|document| self.stripped(document))
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.install_batch(documents)
    }

    /// Puts the terms of each batch of whole-article documents on one dictionary, which the
    /// journal frame and the postings are then built from by id.
    pub(crate) fn share_document_terms(documents: &mut [&mut Arc<StoredDocument>]) {
        for group in documents.chunks_mut(super::MAX_BATCH_ITEMS) {
            if group
                .iter()
                .all(|d| d.chunks.iter().all(|c| c.terms.is_whole_document()))
            {
                super::packed_terms::StoredTerms::share_documents(group);
            }
        }
    }

    fn install_batch(&mut self, documents: Vec<Arc<StoredDocument>>) -> anyhow::Result<()> {
        for document in &documents {
            self.kill_base(&document.id);
        }
        let mut group: Vec<Arc<StoredDocument>> = Vec::with_capacity(documents.len());
        let mut grouped: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut failure = None;
        for document in documents {
            if !grouped.insert(document.id.clone()) {
                self.install_new(std::mem::take(&mut group));
                grouped.clear();
                grouped.insert(document.id.clone());
            }
            if self.documents.contains_key(&document.id) {
                self.install_new(std::mem::take(&mut group));
                if let Err(error) = self.replace(document) {
                    failure.get_or_insert(error);
                }
            } else {
                group.push(document);
            }
        }
        self.install_new(group);
        self.refresh_screen();
        failure.map_or(Ok(()), Err)
    }

    /// The store holding `documents` (id order, text already moved to `text` when attached),
    /// each chunk in the slot its list gives, with `postings` already built for exactly those
    /// chunks: the state a checkpoint records, holes and all. Slots no chunk occupies are free.
    pub(super) fn restore(
        documents: Vec<(Arc<StoredDocument>, Vec<usize>)>,
        slot_count: usize,
        postings: [PostingLists; 2],
        text: Option<Arc<TextSegment>>,
    ) -> Self {
        let mut store = Self {
            postings,
            slot_count,
            text,
            owners: vec![None; slot_count],
            word_counts: vec![0; slot_count],
            ..Self::opened()
        };
        for (document, slots) in documents {
            for (index, (chunk, &slot)) in document.chunks.iter().zip(&slots).enumerate() {
                store.nonpositional_chunks += usize::from(chunk.terms.positions.is_none());
                store.count_vector_state(chunk.vector_state, true);
                assert!(
                    store.owners[slot]
                        .replace((Arc::clone(&document), index))
                        .is_none(),
                    "document slot already owned"
                );
                store.word_counts[slot] = slot_words(chunk.word_count);
                set_position_source(
                    &mut store.position_sources,
                    store.slot_count,
                    slot,
                    &chunk.terms.positions,
                );
                store.chunk_count += 1;
                store.word_count += chunk.word_count;
            }
            if document.chunks.len() > 1 {
                store.multichunk_documents.insert(document.id.clone());
            }
            store.insert_filters(&document);
            store.slots.insert(document.id.clone(), slots);
            store.generation += 1;
            store.vector_record_count += usize::from(document.vector_record);
            store.documents.insert(document.id.clone(), document);
        }
        store.free = (0..slot_count)
            .filter(|&slot| store.owners[slot].is_none())
            .collect();
        store.refresh_screen();
        store
    }

    /// Word count of the chunk occupying `slot`.
    pub(super) fn slot_word_count(&self, slot: usize) -> u32 {
        self.word_counts[slot]
    }

    /// The positional record of the chunk in `slot`, when it has one.
    pub(super) fn position_source(&self, slot: usize) -> Option<&Positions> {
        self.position_sources.get(slot)?.as_deref()
    }

    #[cfg(test)]
    pub(super) fn slot_positions(&self, slot: usize) -> &Positions {
        self.position_sources[slot]
            .as_deref()
            .expect("positional slot has no source")
    }

    fn trim_position_sources(&mut self) {
        if self.nonpositional_chunks == self.chunk_count {
            self.position_sources = Vec::new();
        } else {
            self.position_sources.truncate(self.slot_count);
        }
    }

    /// The `(document id, chunk index)` ranking ties are broken by, for the chunk in `slot`.
    pub(super) fn slot_order(&self, slot: usize) -> (&str, usize) {
        let (document, chunk) = self.owners[slot]
            .as_ref()
            .expect("unoccupied document slot");
        (&document.id, *chunk)
    }

    pub(super) fn borrowed_chunk(&self, slot: usize) -> (&StoredDocument, usize) {
        let (document, index) = self.owners[slot]
            .as_ref()
            .expect("unoccupied document slot");
        (document.as_ref(), *index)
    }

    pub(super) fn owned_chunk(&self, slot: usize) -> (Arc<StoredDocument>, usize) {
        let (document, chunk) = self.owners[slot]
            .as_ref()
            .expect("unoccupied document slot");
        (Arc::clone(document), *chunk)
    }

    /// Keeps chunk text in the segment at `path` (created or truncated now) instead of in
    /// memory; the caller replays the journal afterwards, which refills it.
    pub(crate) fn attach_text_segment(
        &mut self,
        path: &std::path::Path,
        #[cfg(feature = "security")] cipher: Option<Arc<crate::core::security::EncryptionManager>>,
    ) -> anyhow::Result<()> {
        assert!(
            self.documents.is_empty(),
            "text segment attached to a populated store"
        );
        self.text = Some(Arc::new(TextSegment::create(
            path,
            #[cfg(feature = "security")]
            cipher,
        )?));
        Ok(())
    }

    /// The text segment, for readers that outlive the store lock.
    pub(crate) fn text_segment(&self) -> Option<Arc<TextSegment>> {
        self.text.clone()
    }

    /// Moves inline chunk text into the segment, when one is attached.
    fn stripped(&mut self, document: Arc<StoredDocument>) -> anyhow::Result<Arc<StoredDocument>> {
        let Some(segment) = self.text.as_deref() else {
            return Ok(document);
        };
        segment.append_document(document)
    }

    /// Installs `document` (text already stripped) over the stored document with its id: in
    /// place when the chunk count matches, otherwise by removal and a fresh insert.
    fn replace(&mut self, document: Arc<StoredDocument>) -> anyhow::Result<()> {
        let id = document.id.clone();
        if let Some(previous) = self
            .documents
            .get(&id)
            .filter(|old| old.chunks.len() == document.chunks.len())
            .cloned()
        {
            return self.replace_shared(id, previous, document);
        }
        let scrubbed = if let Some(old) = self.remove(&id) {
            self.scrub_replaced(&old, &document)
        } else {
            Ok(())
        };
        self.install_new(vec![document]);
        scrubbed
    }

    /// Indexes documents absent from the store, with distinct ids and text already stripped,
    /// in order: slots are assigned chunk by chunk exactly as single inserts assign them (the
    /// smallest free slots, then new ones), so the group's chunks are in ascending slot order
    /// and their postings build in one bulk pass.
    fn install_new(&mut self, group: Vec<Arc<StoredDocument>>) {
        if group.is_empty() {
            return;
        }
        let total = group.iter().map(|document| document.chunks.len()).sum();
        let mut indexed: Vec<(usize, &StoredChunk)> = Vec::with_capacity(total);
        for document in &group {
            debug_assert!(
                !self.documents.contains_key(&document.id),
                "bulk insert over a stored document"
            );
            let mut slots = Vec::with_capacity(document.chunks.len());
            let mut embedded = false;
            for (chunk_index, chunk) in document.chunks.iter().enumerate() {
                self.resident_estimate += RESIDENT_PER_CHUNK
                    + RESIDENT_PER_TERM * chunk.terms.keys().len()
                    + document.id.len();
                self.nonpositional_chunks += usize::from(chunk.terms.positions.is_none());
                self.count_vector_state(chunk.vector_state, true);
                if chunk.embedding.is_some() {
                    self.embedded_count = self
                        .embedded_count
                        .checked_add(1)
                        .expect("document embedded count overflow");
                    embedded = true;
                }
                let slot = self.free.pop_first().unwrap_or_else(|| {
                    let slot = self.slot_count;
                    self.slot_count = self
                        .slot_count
                        .checked_add(1)
                        .expect("document slot overflow");
                    self.owners.push(None);
                    self.word_counts.push(0);
                    slot
                });
                assert!(
                    self.owners[slot]
                        .replace((Arc::clone(document), chunk_index))
                        .is_none(),
                    "document slot already owned"
                );
                self.word_counts[slot] = slot_words(chunk.word_count);
                self.screen_set(slot, chunk.embedding.as_ref());
                set_position_source(
                    &mut self.position_sources,
                    self.slot_count,
                    slot,
                    &chunk.terms.positions,
                );
                self.chunk_count = self
                    .chunk_count
                    .checked_add(1)
                    .expect("document chunk count overflow");
                self.word_count = self
                    .word_count
                    .checked_add(chunk.word_count)
                    .expect("document word count overflow");
                indexed.push((slot, chunk));
                slots.push(slot);
            }
            if document.chunks.len() > 1 {
                self.multichunk_documents.insert(document.id.clone());
            }
            self.slots.insert(document.id.clone(), slots);
            if embedded {
                assert!(
                    self.embedded_documents.insert(document.id.clone()),
                    "duplicate embedded document"
                );
            }
            self.insert_filters(document);
        }
        super::postings::index_chunks(&mut self.postings, &indexed, &self.word_counts);
        // One generation step per document, as single inserts take.
        #[cfg(not(target_arch = "wasm32"))]
        let previous = self.generation;
        self.generation = self
            .generation
            .checked_add(group.len() as u64)
            .expect("document generation overflow");
        #[cfg(not(target_arch = "wasm32"))]
        self.vector_changes.write().record(
            previous,
            self.generation,
            group.iter().map(|document| document.id.as_str()),
        );
        for document in group {
            self.track_dense_change(&document.id, document.chunks.len(), None);
            self.vector_record_count += usize::from(document.vector_record);
            self.documents.insert(document.id.clone(), document);
        }
    }

    fn insert_filters(&mut self, document: &StoredDocument) {
        #[cfg(not(target_arch = "wasm32"))]
        self.vectra_filters.insert(document);
        if let Some(uri) = &document.source_uri {
            self.sources
                .entry(uri.clone())
                .or_default()
                .insert(document.id.clone());
        }
        if let Some(metadata) = document.metadata.as_object() {
            for (key, value) in metadata {
                for value in metadata_keys(value) {
                    self.metadata
                        .entry((key.clone(), value))
                        .or_default()
                        .insert(document.id.clone());
                }
            }
        }
    }

    fn remove_filters(&mut self, document: &StoredDocument) {
        #[cfg(not(target_arch = "wasm32"))]
        self.vectra_filters.remove(document);
        if let Some(uri) = &document.source_uri {
            remove_secondary(&mut self.sources, uri, &document.id);
        }
        if let Some(metadata) = document.metadata.as_object() {
            for (key, value) in metadata {
                for value in metadata_keys(value) {
                    remove_secondary(&mut self.metadata, &(key.clone(), value), &document.id);
                }
            }
        }
    }

    fn replace_shared(
        &mut self,
        id: String,
        previous: Arc<StoredDocument>,
        document: Arc<StoredDocument>,
    ) -> anyhow::Result<()> {
        self.remove_filters(&previous);
        self.insert_filters(&document);
        let mut old_embedded = false;
        let mut new_embedded = false;
        let mut pending_delta: isize = 0;
        let mut lexical_delta: isize = 0;
        let slots = self.slots.get(&id).expect("document missing slot map");
        assert_eq!(
            slots.len(),
            document.chunks.len(),
            "document slot count mismatch"
        );
        for (index, ((old, new), &slot)) in previous
            .chunks
            .iter()
            .zip(&document.chunks)
            .zip(slots)
            .enumerate()
        {
            let owner = self.owners[slot]
                .as_mut()
                .expect("document slot has no owner");
            assert!(
                Arc::ptr_eq(&owner.0, &previous),
                "document slot owner mismatch"
            );
            assert_eq!(owner.1, index, "document slot chunk mismatch");
            *owner = (Arc::clone(&document), index);
            self.nonpositional_chunks = self
                .nonpositional_chunks
                .checked_sub(usize::from(old.terms.positions.is_none()))
                .and_then(|n| n.checked_add(usize::from(new.terms.positions.is_none())))
                .expect("non-positional chunk count overflow");
            for (state, delta) in [(old.vector_state, -1), (new.vector_state, 1)] {
                match state {
                    VectorState::Encoded => {}
                    VectorState::Pending => pending_delta += delta,
                    VectorState::Lexical => lexical_delta += delta,
                }
            }
            self.word_counts[slot] = slot_words(new.word_count);
            if let Some(table) = &mut self.screen {
                Arc::make_mut(table).set(slot, new.embedding.as_ref());
            }
            set_position_source(
                &mut self.position_sources,
                self.slot_count,
                slot,
                &new.terms.positions,
            );
            self.word_count = self
                .word_count
                .checked_sub(old.word_count)
                .and_then(|count| count.checked_add(new.word_count))
                .expect("document word count overflow");
            self.embedded_count = self
                .embedded_count
                .checked_sub(usize::from(old.embedding.is_some()))
                .and_then(|count| count.checked_add(usize::from(new.embedding.is_some())))
                .expect("document embedded count overflow");
            old_embedded |= old.embedding.is_some();
            new_embedded |= new.embedding.is_some();
            replace_postings(&mut self.postings, old, new, slot, &self.word_counts);
        }
        self.shift_vector_states(pending_delta, lexical_delta);
        self.trim_position_sources();
        if old_embedded && !new_embedded {
            assert!(
                self.embedded_documents.remove(&id),
                "missing embedded document"
            );
        } else if !old_embedded && new_embedded {
            assert!(
                self.embedded_documents.insert(id.clone()),
                "duplicate embedded document"
            );
        }
        self.advance_generation();
        #[cfg(not(target_arch = "wasm32"))]
        self.vector_changes
            .write()
            .record(self.generation - 1, self.generation, [id.as_str()]);
        self.track_dense_change(&id, document.chunks.len(), Some(&previous));
        let scrubbed = self.scrub_replaced(&previous, &document);
        self.vector_record_count = self
            .vector_record_count
            .checked_sub(usize::from(previous.vector_record))
            .and_then(|count| count.checked_add(usize::from(document.vector_record)))
            .expect("vector record count overflow");
        self.documents.insert(id, document);
        scrubbed
    }

    /// Whether `document` is no longer a live document: absent from the store, or with chunk
    /// text that a delete has zeroed since the caller captured it.
    pub(crate) fn is_deleted(&self, document: &StoredDocument) -> bool {
        !self.documents.contains_key(&document.id)
            || self.text.as_deref().is_some_and(|segment| {
                document
                    .chunks
                    .iter()
                    .filter_map(|c| c.text_at)
                    .any(|(at, len, _)| segment.is_scrubbed(at, len))
            })
    }

    /// Zeroes the text records of `old` that its replacement `new` no longer uses, so updated
    /// text does not outlive the update in the segment.
    fn scrub_replaced(&self, old: &StoredDocument, new: &StoredDocument) -> anyhow::Result<()> {
        let Some(segment) = self.text.as_deref() else {
            return Ok(());
        };
        let mut failure = None;
        for span in old.chunks.iter().filter_map(|c| c.text_at) {
            if new.chunks.iter().all(|c| c.text_at != Some(span)) {
                if let Err(error) = segment.queue_scrub(span.0, span.1) {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Removes a document and schedules its text for scrubbing; the caller drains cleanup.
    #[cfg(test)]
    pub(crate) fn remove_scrubbed(
        &mut self,
        id: &str,
    ) -> anyhow::Result<Option<Arc<StoredDocument>>> {
        let removed = self.remove(id);
        self.scrub_removed(removed)
    }

    /// Hides the segment text of `removed` and schedules physical cleanup.
    pub(crate) fn scrub_removed(
        &self,
        removed: Option<Arc<StoredDocument>>,
    ) -> anyhow::Result<Option<Arc<StoredDocument>>> {
        let mut failure = None;
        if let (Some(document), Some(segment)) = (&removed, self.text.as_deref()) {
            for (at, len, _) in document.chunks.iter().filter_map(|c| c.text_at) {
                if let Err(error) = segment.queue_scrub(at, len) {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(removed), Err)
    }

    /// An empty store whose generation starts at [`opaque_counter_start`], so the generation a
    /// status reports does not count the mutations before it.
    pub(crate) fn opened() -> Self {
        Self {
            generation: opaque_counter_start(),
            ..Self::default()
        }
    }

    /// Rebuilds the store from its documents in id order over a fresh text segment staged
    /// beside `path` and renamed over it. Slots, postings, filters and the segment bytes become
    /// what a reopen of the compacted journal produces (it replays documents in id order), so
    /// none of them reflects a deleted document or the order documents arrived in. Readers
    /// holding the old segment keep reading the unlinked file; deleted records in it are
    /// already zero. No-op without a segment.
    pub(crate) fn rebuild_canonical(
        &mut self,
        path: &std::path::Path,
        overwrite_replaced: bool,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.base.is_none(),
            "canonical rebuild of a store still served from its checkpoint"
        );
        let Some(old) = self.text.clone() else {
            return Ok(());
        };
        old.sync()?;
        let staging = canonical_staging_path(path);
        let segment = Arc::new(old.recreate(&staging)?);
        let documents = self
            .documents
            .values()
            .map(|document| {
                let mut owned = StoredDocument::clone(document);
                for chunk in &mut owned.chunks {
                    if let Some((at, len, checksum)) = chunk.text_at.take() {
                        chunk.text = Some(old.read(at, len, checksum)?);
                    }
                }
                Ok(Arc::new(owned))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        // Built aside and installed only once the staged segment holds `path`: a failed rename
        // leaves the store reading its old segment, and a retry restages over the staging file.
        let mut rebuilt = Self {
            generation: self.generation,
            encode_gate: Arc::clone(&self.encode_gate),
            text: Some(segment),
            ..Self::default()
        };
        rebuilt.insert_batch(documents)?;
        crate::core::failpoint::hit("text-rename")?;
        if overwrite_replaced {
            // Renaming over the old file would free its blocks as they are.
            old.retire(path, retired_text_path(path))?;
            crate::core::failpoint::hit("text-retired")?;
        }
        std::fs::rename(&staging, path)?;
        *self = rebuilt;
        if let Some(parent) = path.parent() {
            crate::core::durable_file::sync_directory(parent)?;
        }
        Ok(())
    }

    /// Whether [`crate::core::WarmCore::compact`] reorders: the store was never reordered, or at
    /// least one in [`REORDER_DUE_SHARE`] of its slots (the checkpoint's under it included) was
    /// written after the last reorder's. Rewrites into freed slots are not counted, and a store
    /// of fewer slots than [`REORDER_MIN_DOCUMENTS`] is never due.
    pub(crate) fn reorder_due(&self) -> bool {
        let (ordered, slots) = match &self.base {
            Some(base) => {
                let (ordered, slots) = base.image.ordered_slots();
                (ordered, slots + self.slot_count)
            }
            None => (self.ordered_slots.min(self.slot_count), self.slot_count),
        };
        slots >= REORDER_MIN_DOCUMENTS
            && (ordered == 0 || (slots - ordered) * REORDER_DUE_SHARE >= slots)
    }

    /// Bytes [`Self::bisection_order`] and [`Self::apply_slot_order`] hold beyond the store: the
    /// forward index (at most [`REORDER_MAX_EDGES`] pairs), the per-document and per-slot tables,
    /// and one list being permuted per thread.
    pub(crate) fn reorder_estimate(&self) -> usize {
        let documents = self.slots.len();
        let min_len = (documents / 1024).clamp(2, 4096);
        let (mut pairs, mut longest) = (0usize, 0usize);
        for list in self
            .postings
            .iter()
            .flat_map(|postings| postings.long_lists(min_len))
        {
            pairs += list.len();
            longest = longest.max(list.len());
        }
        let pairs = pairs.min(REORDER_MAX_EDGES);
        pairs * 4
            + documents * 32
            + super::reorder::order_bytes(documents, pairs)
            + self.slot_count * 48
            + rayon::current_num_threads() * longest * 40
    }

    /// The document order (positions of the documents in id order) in which documents sharing
    /// terms sit together (recursive graph bisection, see `reorder`), for
    /// [`Self::apply_slot_order`]; `None` for a store under [`REORDER_MIN_DOCUMENTS`]
    /// documents, which keeps its order. Takes only `&self`, so readers keep reading.
    pub(crate) fn bisection_order(&self) -> anyhow::Result<Option<Vec<u32>>> {
        anyhow::ensure!(
            self.base.is_none(),
            "slot reorder of a store still served from its checkpoint"
        );
        if self.slots.len() < REORDER_MIN_DOCUMENTS {
            return Ok(None);
        }
        anyhow::ensure!(
            u32::try_from(self.slot_count).is_ok(),
            "slot count over u32"
        );
        Ok(Some(super::reorder::order(&self.forward_index())))
    }

    /// Renumbers the slots in `order` (from [`Self::bisection_order`] of this same store
    /// state): the chunks of `order[0]` take slots `0..`, then those of `order[1]`, so every
    /// document's chunks stay in ascending slot order and no slot is left free. Ids, chunks,
    /// text and every result are unchanged: ties break on (document id, chunk index), never on
    /// the slot.
    pub(crate) fn apply_slot_order(&mut self, order: &[u32]) {
        assert_eq!(order.len(), self.slots.len(), "slot order of another store");
        // From here the slot table and the lists disagree until both are rewritten. A panic
        // in between must not leave a store that serves either half; the journal and the
        // published checkpoint are untouched, so the process ends and the next open recovers.
        let abort = AbortOnUnwind;
        let mut map = vec![u32::MAX; self.slot_count];
        let mut slot_lists: Vec<&mut Vec<usize>> = self.slots.values_mut().collect();
        let mut next = 0u32;
        for &document in order {
            for slot in slot_lists[document as usize].iter_mut() {
                map[*slot] = next;
                *slot = next as usize;
                next += 1;
            }
        }
        drop(slot_lists);
        let count = next as usize;
        let mut owners = vec![None; count];
        let mut word_counts = vec![0; count];
        let mut position_sources = if self.position_sources.is_empty() {
            Vec::new()
        } else {
            vec![None; count]
        };
        for (old, &new) in map.iter().enumerate() {
            if new == u32::MAX {
                continue;
            }
            let new = new as usize;
            owners[new] = self.owners[old].take();
            word_counts[new] = self.word_counts[old];
            if let Some(source) = self.position_sources.get_mut(old) {
                position_sources[new] = source.take();
            }
        }
        for postings in &mut self.postings {
            postings.permute_slots(&map, &word_counts);
        }
        self.owners = owners;
        self.screen = None;
        self.word_counts = word_counts;
        self.position_sources = position_sources;
        self.free.clear();
        self.slot_count = count;
        self.ordered_slots = count;
        self.refresh_screen();
        std::mem::forget(abort);
        self.advance_generation();
        #[cfg(not(target_arch = "wasm32"))]
        self.vector_changes.write().record(
            self.generation - 1,
            self.generation,
            std::iter::empty::<&str>(),
        );
    }

    /// Each document's terms (in id order) among the lists of both forms that say something
    /// about the order: those of at least `documents / 1024` postings (at most 4096, Lucene's
    /// `minDocFreq`), and of those, when they hold more than [`REORDER_MAX_EDGES`] postings in
    /// all, the shortest that fit. The longest lists are the ones left out: they cost the most
    /// pairs and separate documents the least.
    fn forward_index(&self) -> super::reorder::ForwardIndex {
        let documents = self.slots.len();
        let mut owner = vec![u32::MAX; self.slot_count];
        let mut words = vec![0u32; documents];
        for (index, slots) in self.slots.values().enumerate() {
            let mut total = 0usize;
            for &slot in slots {
                owner[slot] = index as u32;
                total += self.word_counts[slot] as usize;
            }
            words[index] = (total / slots.len().max(1)) as u32;
        }
        let min_len = (documents / 1024).clamp(2, 4096);
        let mut lengths: Vec<usize> = self
            .postings
            .iter()
            .flat_map(|postings| postings.long_lists(min_len))
            .map(|list| list.len())
            .collect();
        lengths.sort_unstable();
        let mut max_len = usize::MAX;
        let mut total = 0usize;
        for &length in &lengths {
            total += length;
            if total > REORDER_MAX_EDGES {
                // Lists exactly as long as the one that overflows are left out with it.
                max_len = length - 1;
                break;
            }
        }
        let lists: Vec<&super::postings::PostingList> = self
            .postings
            .iter()
            .flat_map(|postings| postings.long_lists(min_len))
            .filter(|list| list.len() <= max_len)
            .collect();
        let mut offsets = vec![0usize; documents + 1];
        for list in &lists {
            list.for_each(|slot, _| offsets[owner[slot] as usize + 1] += 1);
        }
        for at in 1..offsets.len() {
            offsets[at] += offsets[at - 1];
        }
        let mut fill = offsets.clone();
        let mut terms = vec![0u32; offsets[documents]];
        for (term, list) in lists.iter().enumerate() {
            list.for_each(|slot, _| {
                let document = owner[slot] as usize;
                terms[fill[document]] = term as u32;
                fill[document] += 1;
            });
        }
        drop(fill);
        // A document whose chunks share a term holds it once.
        let mut write = 0;
        for document in 0..documents {
            let (start, end) = (offsets[document], offsets[document + 1]);
            offsets[document] = write;
            let row = &mut terms[start..end];
            row.sort_unstable();
            let mut previous = None;
            for at in start..end {
                let term = terms[at];
                if previous != Some(term) {
                    terms[write] = term;
                    write += 1;
                    previous = Some(term);
                }
            }
        }
        offsets[documents] = write;
        terms.truncate(write);
        terms.shrink_to_fit();
        super::reorder::ForwardIndex {
            offsets,
            terms,
            term_count: lists.len(),
            words,
        }
    }

    /// Removes document `id`, returning it when it was one of the store's own; a live
    /// checkpoint document is marked dead instead (and `None` returned).
    pub(crate) fn remove(&mut self, id: &str) -> Option<Arc<StoredDocument>> {
        self.remove_with(id, true)
    }

    /// Removes and scrubs (see [`Self::scrub_removed`]) a document
    /// `ServingImage::hydrate_excluding` installed without postings: everything but the posting
    /// lists, which never held it.
    pub(crate) fn remove_unindexed_scrubbed(
        &mut self,
        id: &str,
    ) -> anyhow::Result<Option<Arc<StoredDocument>>> {
        let removed = self.remove_with(id, false);
        self.scrub_removed(removed)
    }

    fn remove_with(&mut self, id: &str, indexed: bool) -> Option<Arc<StoredDocument>> {
        if !self.documents.contains_key(id) {
            self.kill_base(id);
            return None;
        }
        let document = self.documents.remove(id)?;
        self.vector_record_count = self
            .vector_record_count
            .checked_sub(usize::from(document.vector_record))
            .expect("vector record count underflow");
        self.multichunk_documents.remove(id);
        self.advance_generation();
        #[cfg(not(target_arch = "wasm32"))]
        self.vector_changes
            .write()
            .record(self.generation - 1, self.generation, [id]);
        self.track_dense_change(id, 0, Some(&document));
        if document
            .chunks
            .iter()
            .any(|chunk| chunk.embedding.is_some())
        {
            assert!(
                self.embedded_documents.remove(id),
                "missing embedded document"
            );
        }
        self.remove_filters(&document);
        let slots = self.slots.remove(id).expect("document missing slot map");
        assert_eq!(
            slots.len(),
            document.chunks.len(),
            "document slot count mismatch"
        );
        for (index, (chunk, slot)) in document.chunks.iter().zip(slots).enumerate() {
            self.nonpositional_chunks = self
                .nonpositional_chunks
                .checked_sub(usize::from(chunk.terms.positions.is_none()))
                .expect("non-positional chunk count underflow");
            self.count_vector_state(chunk.vector_state, false);
            if chunk.embedding.is_some() {
                self.embedded_count = self
                    .embedded_count
                    .checked_sub(1)
                    .expect("document embedded count underflow");
            }
            let owner = self.owners[slot]
                .take()
                .expect("document slot has no owner");
            assert_eq!(owner.0.id, id, "document slot owner mismatch");
            assert_eq!(owner.1, index, "document slot chunk mismatch");
            self.screen_set(slot, None);
            if let Some(source) = self.position_sources.get_mut(slot) {
                *source = None;
            }
            self.chunk_count = self
                .chunk_count
                .checked_sub(1)
                .expect("document chunk count underflow");
            self.word_count = self
                .word_count
                .checked_sub(chunk.word_count)
                .expect("document word count underflow");
            if indexed {
                let postings = &mut self.postings[usize::from(chunk.stemmed)];
                for term in chunk.terms.keys() {
                    postings.remove(term, slot, &self.word_counts);
                }
            }
            assert!(self.free.insert(slot), "document slot already free");
        }
        while self.slot_count > 0 && self.free.remove(&(self.slot_count - 1)) {
            self.slot_count -= 1;
        }
        self.owners.truncate(self.slot_count);
        if let Some(table) = &mut self.screen {
            Arc::make_mut(table).truncate(self.slot_count);
        }
        self.word_counts.truncate(self.slot_count);
        self.trim_position_sources();
        if self.slot_count > 1024 && self.free.len() > self.slot_count / 2 {
            let generation = self.generation;
            let text = self.text.take();
            let encode_gate = Arc::clone(&self.encode_gate);
            let documents = std::mem::take(&mut self.documents);
            *self = Self::default();
            self.generation = generation;
            self.text = text;
            self.encode_gate = encode_gate;
            let mut documents: Vec<_> = documents.into_values().collect();
            Self::share_document_terms(&mut documents.iter_mut().collect::<Vec<_>>());
            self.install_new(documents);
        }
        self.refresh_screen();
        Some(document)
    }
}

#[cfg(test)]
mod position_source_tests {
    use super::*;
    use crate::core::documents::{self, DocumentInput, EncodeMode, IngestOptions};
    use crate::core::encoding::TextEncoder;

    fn document(
        id: &str,
        text: &str,
        positional: bool,
        unstemmed: bool,
        words: usize,
    ) -> Arc<StoredDocument> {
        let input: DocumentInput = serde_json::from_value(serde_json::json!({
            "id": id, "text": text, "chunkWords": words, "overlapWords": 0, "storeText": false,
        }))
        .unwrap();
        Arc::new(
            documents::prepare_with_options(
                input,
                64,
                None,
                None,
                TextEncoder::default(),
                &IngestOptions {
                    encode: EncodeMode::Lexical,
                    positions: positional,
                    unstemmed,
                    ..Default::default()
                },
            )
            .unwrap(),
        )
    }

    fn check(store: &DocumentStore) {
        if store.nonpositional_chunks == store.chunk_count {
            assert_eq!(store.position_sources.capacity(), 0);
            return;
        }
        assert_eq!(store.position_sources.len(), store.slot_count);
        for (owner, source) in store.owners.iter().zip(&store.position_sources) {
            let expected = owner
                .as_ref()
                .and_then(|(document, index)| document.chunks[*index].terms.positions.as_ref());
            match (expected, source) {
                (Some(expected), Some(source)) => assert!(Arc::ptr_eq(expected, source)),
                (None, None) => {}
                _ => panic!("slot position source differs from its owner"),
            }
        }
        for lists in &store.postings {
            lists.assert_valid();
        }
    }

    #[test]
    fn shared_position_sources_follow_replacement_holes_and_snapshot_lifetimes() {
        let mut store = DocumentStore::default();
        store.insert(
            "plain".into(),
            document("plain", "red blue", false, true, 4096),
        );
        check(&store);
        let held = document("live", "red blue red", true, true, 4096);
        let serialized = serde_json::to_vec(&held).unwrap();
        let old_source = Arc::downgrade(held.chunks[0].terms.positions.as_ref().unwrap());
        store.insert("live".into(), Arc::clone(&held));
        check(&store);
        assert_eq!(old_source.strong_count(), 2);
        store.remove("plain");
        check(&store);
        assert!(store.position_sources[0].is_none());
        let captured = documents::capture_search(
            &store,
            vec![documents::prepare_search("red", &SearchOptions::default(), None).unwrap()],
        );
        let captured_result =
            serde_json::to_value(documents::execute_search(&captured, 0).unwrap()).unwrap();

        store.insert(
            "live".into(),
            document("live", "running foxes red", true, false, 4096),
        );
        check(&store);
        assert_eq!(old_source.strong_count(), 1);
        let changed_source = Arc::downgrade(store.position_sources[1].as_ref().unwrap());
        assert!(!std::ptr::eq(
            store.slot_positions(1),
            held.chunks[0].terms.positions.as_deref().unwrap()
        ));
        store.insert(
            "live".into(),
            document("live", "running foxes red", false, false, 4096),
        );
        check(&store);
        assert!(changed_source.upgrade().is_none());

        store.insert(
            "live".into(),
            document("live", "red blue red blue", true, true, 2),
        );
        check(&store);
        assert_eq!(store.slots["live"], vec![0, 1]);
        let tail_source = Arc::downgrade(store.position_sources[1].as_ref().unwrap());
        store.insert(
            "live".into(),
            document("live", "blue red", true, true, 4096),
        );
        check(&store);
        assert_eq!(store.slot_count, 1);
        assert!(tail_source.upgrade().is_none());
        store.insert(
            "reused".into(),
            document("reused", "red blue", true, false, 4096),
        );
        check(&store);
        store.remove("live");
        check(&store);
        assert!(store.position_sources[0].is_none());
        let removed_source = Arc::downgrade(store.position_sources[1].as_ref().unwrap());
        store.remove("reused");
        check(&store);
        assert!(removed_source.upgrade().is_none());
        assert_eq!(serde_json::to_vec(&held).unwrap(), serialized);
        assert_eq!(
            serde_json::to_value(documents::execute_search(&captured, 0).unwrap()).unwrap(),
            captured_result
        );
        drop(held);
        assert!(old_source.upgrade().is_some());
        drop(captured);
        assert!(old_source.upgrade().is_none());
    }

    #[test]
    fn shared_position_sources_restore_reindex_and_count_one_payload() {
        for count in [1023, 1024, 1025] {
            let template = document("template", "red blue red", true, true, 4096);
            let source = template.chunks[0].terms.positions.as_ref().unwrap();
            let mut store = DocumentStore::default();
            store
                .insert_batch(
                    (0..count)
                        .map(|index| {
                            let mut copied = (*template).clone();
                            copied.id = format!("d{index:04}");
                            Arc::new(copied)
                        })
                        .collect(),
                )
                .unwrap();
            check(&store);
            let census = store.memory_census();
            assert_eq!(census.positions.len(), 1);
            assert_eq!(
                census.bytes["positions.records"],
                std::mem::size_of::<Positions>()
            );
            assert_eq!(
                census.bytes["positions.arc_headers"],
                2 * std::mem::size_of::<usize>()
            );
            assert_eq!(census.bytes["positions.data"], source.data.len());
            assert_eq!(
                census.bytes["slots.position_sources.capacity"],
                store.position_sources.capacity() * std::mem::size_of::<Option<Arc<Positions>>>()
            );

            store.remove("d0001");
            let documents = store
                .documents
                .iter()
                .map(|(id, document)| (Arc::clone(document), store.slots[id].clone()))
                .collect();
            let restored = DocumentStore::restore(
                documents,
                store.slot_count,
                std::mem::take(&mut store.postings),
                None,
            );
            drop(store);
            let mut store = restored;
            check(&store);
            assert!(store.position_sources[1].is_none());
            for index in 0..=count / 2 {
                store.remove(&format!("d{index:04}"));
            }
            check(&store);
            assert_eq!(
                store.slot_count,
                if count > 1024 {
                    store.chunk_count
                } else {
                    count
                }
            );
            assert_eq!(store.memory_census().positions.len(), 1);
            let query = documents::LexicalQuery::parse("\"red blue\"").unwrap();
            let expected = documents::execute_lexical(
                &store,
                &query,
                &documents::LexicalOptions {
                    k: 10,
                    count: true,
                    execution: documents::LexicalExecution::Exhaustive,
                    ..Default::default()
                },
            )
            .unwrap();
            let owners = Arc::strong_count(source);
            assert_eq!(
                documents::execute_lexical(
                    &store,
                    &query,
                    &documents::LexicalOptions {
                        k: 10,
                        count: true,
                        ..Default::default()
                    }
                )
                .unwrap(),
                expected
            );
            assert_eq!(Arc::strong_count(source), owners);
            assert_eq!(expected.count, Some(store.documents.len()));
        }
    }
}

#[cfg(test)]
mod text_serialization_tests {
    use super::*;

    #[test]
    fn failed_retained_text_batch_preserves_document_owners() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("text");
        let prepare = |id: &str, text: &str, retain: bool| -> anyhow::Result<_> {
            Ok(Arc::new(super::super::prepare(
                serde_json::from_value(serde_json::json!({
                    "id": id, "text": text, "storeText": retain,
                }))?,
                64,
                None,
                crate::core::encoding::TextEncoder::default(),
            )?))
        };
        let mut store = DocumentStore::default();
        store.attach_text_segment(
            &path,
            #[cfg(feature = "security")]
            None,
        )?;
        store.insert_batch(vec![prepare("a", "original retained text", true)?])?;
        let original = Arc::clone(store.get("a").unwrap());
        let generation = store.generation;
        let bytes = std::fs::read(&path)?;
        store.make_text_read_only(&path)?;
        let error = store
            .insert_batch(vec![
                prepare("a", "replacement without retained bytes", false)?,
                prepare("b", "this write fails", true)?,
            ])
            .unwrap_err();
        assert!(format!("{error:#}").contains("appending chunk text"));
        assert!(Arc::ptr_eq(store.get("a").unwrap(), &original));
        assert!(store.get("b").is_none());
        assert_eq!(store.generation, generation);
        assert_eq!(store.documents.len(), 1);
        assert_eq!(std::fs::read(path)?, bytes);
        assert_eq!(
            store.try_chunk_text(&original.chunks[0])?.as_deref(),
            Some("original retained text")
        );
        Ok(())
    }

    #[test]
    fn damaged_text_cache_is_a_serialization_error_not_a_panic() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("text");
        let segment = TextSegment::create(
            &path,
            #[cfg(feature = "security")]
            None,
        )?;
        let mut document = super::super::prepare(
            serde_json::from_value(serde_json::json!({"id":"doc", "text":"alpha beta"}))?,
            64,
            None,
            crate::core::encoding::TextEncoder::default(),
        )?;
        let chunk = &mut document.chunks[0];
        chunk.text_at = Some(segment.append(chunk.text.as_deref().unwrap())?);
        chunk.text = None;
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .set_len(8)?;
        let serialized = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            serde_json::to_vec(&DocumentWithText {
                document: &document,
                segment: Some(&segment),
            })
        }))
        .expect("serializer panicked instead of returning its I/O error");
        assert!(serialized
            .unwrap_err()
            .to_string()
            .contains("reading chunk text"));
        Ok(())
    }
}
