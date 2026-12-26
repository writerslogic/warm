//! Range bounds of long lists (derived section kind 5).
//!
//! Per list and per range of [`RANGE`] slots, the most the list weighs there at idf one under
//! the checkpoint's BM25 constants and average chunk length, as one byte: zero for a range
//! without a posting, else the weight in steps of [`range_step`], rounded up. A query of several
//! terms passes over the ranges whose bounds cannot sum to its threshold (see `impact::sieve`).
//! Like the other bounds of the section, the bytes are trusted as far as the postings are.
//!
//! The ranked lists with a posting for every 128 slots or more have them, taken longest first
//! while their bytes stay within 1/16 of the postings section: a function of the checkpoint
//! alone, which open checks. A checkpoint the pruned ranker does not serve has none. They are
//! computed when the checkpoint is written and read in place; a query of a checkpoint without
//! them does without.
//!
//! Block layout, little endian: average bits, range width and list count `E` (`u64` each), `E`
//! skip-table offsets (`u64`, ascending), then per list one byte per range.

use anyhow::{ensure, Context, Result};

use super::{ListSpan, Section, ServingImage};
use crate::core::documents::impact::{range_step, range_tops, RANGE};
use crate::core::documents::search::serves_unpruned;
use crate::core::documents::Bm25;

/// Directory kind of this block in the derived section.
pub(super) const KIND: u64 = 5;

/// A list has range bounds from a posting per this many slots.
const SPARSEST: usize = 128;

/// Bytes of the header before the skip-table offsets.
const HEADER: usize = 24;

/// Where each list's bounds are: skip-table offset and offset in the derived section, ascending
/// by skip-table offset.
pub(super) type RangeIndex = Vec<(usize, usize)>;

impl ServingImage {
    /// Bytes of one list's bounds.
    fn range_len(&self) -> usize {
        self.slots.div_ceil(RANGE)
    }

    /// The lists that have range bounds, ascending by skip-table offset.
    fn range_lists(&self) -> Vec<ListSpan> {
        // Tests exercise the bounds on stores far below the pruned ranker's floor.
        if (serves_unpruned(self.slots) && !cfg!(test)) || !self.table_bm25.simple() {
            return Vec::new();
        }
        let mut spans: Vec<ListSpan> = self
            .ranked
            .iter()
            .filter(|span| span.entry.count as usize >= self.slots.div_ceil(SPARSEST))
            .copied()
            .collect();
        spans.sort_unstable_by(|a, b| b.entry.count.cmp(&a.entry.count).then(a.skip.cmp(&b.skip)));
        spans.truncate(self.section(Section::Postings).len() / 16 / (8 + self.range_len()).max(1));
        spans.sort_unstable_by_key(|span| span.skip);
        spans
    }

    /// The block of kind [`KIND`], or `None` when no list has range bounds. `norms` is the
    /// length normalization by word count.
    pub(super) fn range_block(&self, norms: &[f64]) -> Option<Vec<u8>> {
        let spans = self.range_lists();
        let (bm25, average) = (self.table_bm25, self.norm_average());
        let step = range_step(average, bm25)?;
        if spans.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(HEADER + spans.len() * (8 + self.range_len()));
        for value in [average.to_bits(), RANGE as u64, spans.len() as u64] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for span in &spans {
            out.extend_from_slice(&(span.skip as u64).to_le_bytes());
        }
        let weight = |slot: u32, frequency: u32| {
            let words = self.slot(slot as usize).0;
            let norm = match norms.get(words as usize) {
                Some(&norm) => norm,
                None => bm25.norm(f64::from(words), average),
            };
            bm25.weight(1.0, f64::from(frequency), norm)
        };
        let start = out.len();
        out.resize(start + spans.len() * self.range_len(), 0);
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(8);
        let work =
            std::sync::Mutex::new(spans.iter().zip(out[start..].chunks_mut(self.range_len())));
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let next = work.lock().expect("no panic holds the lock").next();
                    let Some((span, bytes)) = next else { break };
                    let list = self.span_postings(span);
                    bytes.copy_from_slice(&range_tops(&list, self.slots, step, weight));
                });
            }
        });
        Some(out)
    }

    /// Where the bounds stored in `block`, which starts `block_at` bytes into the derived
    /// section, are. What a query indexes with is checked against the checkpoint's own lists.
    pub(super) fn parse_ranges(&self, block: &[u8], block_at: usize) -> Result<RangeIndex> {
        let word = |at: usize| -> Result<u64> {
            let bytes = block
                .get(at..at + 8)
                .context("derived range bounds are truncated")?;
            Ok(u64::from_le_bytes(bytes.try_into()?))
        };
        ensure!(
            word(0)? == self.norm_average().to_bits() && word(8)? == RANGE as u64,
            "derived range bounds were made for another checkpoint"
        );
        let spans = self.range_lists();
        ensure!(
            word(16)? == spans.len() as u64
                && block.len() == HEADER + spans.len() * (8 + self.range_len()),
            "derived range bounds are not the checkpoint's longest lists"
        );
        let first = block_at + HEADER + 8 * spans.len();
        spans
            .iter()
            .enumerate()
            .map(|(i, span)| {
                ensure!(
                    word(HEADER + 8 * i)? == span.skip as u64,
                    "derived range bounds address a list that has none"
                );
                Ok((span.skip, first + i * self.range_len()))
            })
            .collect()
    }

    #[cfg(test)]
    pub(in super::super) fn range_lists_stored(&self) -> usize {
        self.ranges.len()
    }

    /// The range bounds of the list whose skip table is `skips`, one of this checkpoint's lists,
    /// when it has them and they were made for `bm25` at `average` words.
    pub(in super::super) fn range_tops(
        &self,
        skips: &[u8],
        bm25: Bm25,
        average: f64,
    ) -> Option<&[u8]> {
        if self.ranges.is_empty()
            || !self.tables_for(bm25)
            || average.to_bits() != self.norm_average().to_bits()
        {
            return None;
        }
        let offset = self.skip_offset(skips)?;
        let found = self
            .ranges
            .binary_search_by_key(&offset, |entry| entry.0)
            .ok()?;
        let at = self.ranges[found].1;
        Some(&self.derived_bytes()?[at..at + self.range_len()])
    }
}
