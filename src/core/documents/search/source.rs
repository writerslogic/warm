// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use super::*;

/// What [`LexicalScratch::rank`] reads: the live store, or a mapped checkpoint of one.
pub(in super::super) trait LexicalSource {
    type List<'a>: PostingSet
    where
        Self: 'a;
    fn slot_count(&self) -> usize;
    fn chunk_count(&self) -> usize;
    fn word_count(&self) -> usize;
    /// The instance and generation cached norms are valid for.
    fn state(&self) -> (super::super::index::StoreIdentity, u64);
    fn postings(&self, form: usize, term: &str) -> Option<Self::List<'_>>;
    fn slot_word_count(&self, slot: usize) -> u32;
    /// `(document id, chunk index)` of the chunk in `slot`, the tie order of equal scores.
    fn slot_order(&self, slot: usize) -> (&str, usize);
    /// The hits of ranked `(score, slot)` pairs.
    fn hits(&self, ranked: &[(f64, u32)]) -> Vec<LexicalHit> {
        let hits = ranked.iter().map(|&(score, slot)| {
            let (document, chunk_index) = self.slot_order(slot as usize);
            LexicalHit {
                document_id: document.to_owned(),
                chunk_index,
                score,
            }
        });
        hits.collect()
    }
    /// The order of [`Self::slot_order`] as one integer, when this source can give it.
    fn slot_tie_key(&self, _slot: usize) -> Option<u64> {
        None
    }
    /// The checkpoint whose postings carry impacts, when this source is one: its queries may
    /// be pruned by block-max bounds (see [`super::super::impact`]).
    fn impact_image(&self) -> Option<&super::super::image::ServingImage> {
        None
    }
    /// The length normalization of every slot under `bm25` and `average`, when this source
    /// stores it for exactly those constants.
    fn stored_norms(&self, _bm25: Bm25, _average: f64) -> Option<&[f64]> {
        None
    }
    /// The weights of `list` stored under the constants of [`Self::stored_norms`].
    fn stored_weights<'a>(&'a self, _list: &Self::List<'a>) -> Option<StoredWeights<'a>> {
        None
    }
}

/// A posting list's (slot, BM25 weight) pairs as the checkpoint stores them, little endian, in
/// posting order.
#[derive(Clone, Copy)]
pub(in super::super) struct StoredWeights<'a> {
    pub(in super::super) slots: &'a [[u8; 4]],
    pub(in super::super) weights: &'a [[u8; 8]],
}

impl StoredWeights<'_> {
    #[inline(always)]
    pub(super) fn iter(&self) -> impl Iterator<Item = (usize, f64)> + '_ {
        self.slots.iter().zip(self.weights).map(|(slot, weight)| {
            (
                u32::from_le_bytes(*slot) as usize,
                f64::from_le_bytes(*weight),
            )
        })
    }
}

/// A term's postings as [`LexicalScratch::rank`] reads them.
pub(in super::super) trait PostingSet {
    fn len(&self) -> usize;
    fn for_each(&self, f: impl FnMut(usize, u32));
}

impl PostingSet for Postings<'_> {
    fn len(&self) -> usize {
        Postings::len(self)
    }

    fn for_each(&self, f: impl FnMut(usize, u32)) {
        Postings::for_each(self, f);
    }
}

impl PostingSet for &PostingList {
    fn len(&self) -> usize {
        PostingList::len(self)
    }

    fn for_each(&self, f: impl FnMut(usize, u32)) {
        PostingList::for_each(self, f);
    }
}

impl LexicalSource for DocumentStore {
    type List<'a> = &'a PostingList;

    fn slot_count(&self) -> usize {
        self.slot_count
    }

    fn chunk_count(&self) -> usize {
        self.chunk_count
    }

    fn word_count(&self) -> usize {
        self.word_count
    }

    fn state(&self) -> (super::super::index::StoreIdentity, u64) {
        (self.identity, self.generation)
    }

    fn postings(&self, form: usize, term: &str) -> Option<&PostingList> {
        self.postings[form].get(term)
    }

    fn slot_word_count(&self, slot: usize) -> u32 {
        DocumentStore::slot_word_count(self, slot)
    }

    fn slot_order(&self, slot: usize) -> (&str, usize) {
        DocumentStore::slot_order(self, slot)
    }
}

/// The slots of the documents a search excludes, and what they add to the statistics.
pub(super) struct ExcludedSlots {
    slots: Vec<u64>,
    chunks: usize,
    words: usize,
}

impl ExcludedSlots {
    pub(super) fn new(slot_count: usize) -> Self {
        Self {
            slots: vec![0; slot_count.div_ceil(64)],
            chunks: 0,
            words: 0,
        }
    }

    pub(super) fn add(&mut self, slot: usize, words: usize) {
        self.slots[slot / 64] |= 1 << (slot % 64);
        self.chunks += 1;
        self.words += words;
    }

    /// Adds the documents of `store` named in `ids`, whose slots start at `first`.
    pub(super) fn add_live(&mut self, store: &DocumentStore, ids: &HashSet<String>, first: usize) {
        for id in ids {
            if let (Some(document), Some(slots)) = (store.documents.get(id), store.slots.get(id)) {
                for (&slot, chunk) in slots.iter().zip(&document.chunks) {
                    self.add(first + slot, chunk.word_count);
                }
            }
        }
    }

    fn contains(&self, slot: usize) -> bool {
        self.slots[slot / 64] & (1 << (slot % 64)) != 0
    }
}

/// `inner` as if the excluded documents were not stored.
pub(super) struct Excluding<'a, S> {
    pub(super) inner: &'a S,
    pub(super) excluded: ExcludedSlots,
}

impl<S: LexicalSource> LexicalSource for Excluding<'_, S> {
    type List<'a>
        = Gathered
    where
        Self: 'a;

    fn slot_count(&self) -> usize {
        self.inner.slot_count()
    }
    fn chunk_count(&self) -> usize {
        self.inner.chunk_count() - self.excluded.chunks
    }
    fn word_count(&self) -> usize {
        self.inner.word_count() - self.excluded.words
    }
    fn state(&self) -> (super::super::index::StoreIdentity, u64) {
        self.inner.state()
    }
    fn postings(&self, form: usize, term: &str) -> Option<Gathered> {
        let list = self.inner.postings(form, term)?;
        let mut kept = Vec::with_capacity(list.len());
        list.for_each(|slot, frequency| {
            if !self.excluded.contains(slot) {
                kept.push((slot as u32, frequency));
            }
        });
        Some(Gathered(kept))
    }
    fn slot_word_count(&self, slot: usize) -> u32 {
        self.inner.slot_word_count(slot)
    }
    fn slot_order(&self, slot: usize) -> (&str, usize) {
        self.inner.slot_order(slot)
    }
}

pub(super) struct FilteredPostings<'a> {
    pub(super) list: &'a PostingList,
    pub(super) slots: &'a [bool],
    pub(super) count: usize,
}

impl PostingSet for FilteredPostings<'_> {
    fn len(&self) -> usize {
        self.count
    }

    fn for_each(&self, mut f: impl FnMut(usize, u32)) {
        self.list.for_each(|slot, frequency| {
            if self.slots[slot] {
                f(slot, frequency);
            }
        });
    }
}

pub(super) struct FilteredLexical<'a> {
    pub(super) store: &'a DocumentStore,
    pub(super) slots: &'a [bool],
    pub(super) dfs: &'a [BTreeMap<String, usize>; 2],
    pub(super) count: usize,
    pub(super) words: usize,
    pub(super) identity: super::super::index::StoreIdentity,
}

impl LexicalSource for FilteredLexical<'_> {
    type List<'a>
        = FilteredPostings<'a>
    where
        Self: 'a;

    fn slot_count(&self) -> usize {
        self.slots.len()
    }
    fn chunk_count(&self) -> usize {
        self.count
    }
    fn word_count(&self) -> usize {
        self.words
    }
    fn state(&self) -> (super::super::index::StoreIdentity, u64) {
        (self.identity, self.store.generation)
    }
    fn slot_word_count(&self, slot: usize) -> u32 {
        self.store.slot_word_count(slot)
    }
    fn slot_order(&self, slot: usize) -> (&str, usize) {
        self.store.slot_order(slot)
    }

    fn postings(&self, form: usize, term: &str) -> Option<Self::List<'_>> {
        Some(FilteredPostings {
            list: self.store.postings[form].get(term)?,
            slots: self.slots,
            count: self.dfs[form][term],
        })
    }
}
