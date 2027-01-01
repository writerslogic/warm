// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Whole-number upper bounds that rule chunks out of a window.
//!
//! Once some score is known to be needed, nearly every chunk a window touches is read only to be dropped. A
//! chunk's sum of `u16` bounds, each a term's weight scaled and rounded up, is at least its
//! scaled score, so a sum below the scaled threshold proves the chunk is no hit. The sums of a
//! window fit the first-level cache and compare many at a time; only the chunks they keep are
//! scored, exactly, from the frequencies the same pass left behind.
//!
//! Rounding: a term's scaled bound is floored and one added, so it falls short of the real one
//! by at most the relative error of an `f32` product. The ceilings sum to [`SCALED`], so all
//! terms together fall short by under a tenth, and a whole-number sum below the floor of the
//! scaled threshold ([`Sieve::need`]) belongs to a chunk below the threshold itself.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::{
    sum_bound, BlockBounds, Bm25, Bound, Dense, ImpactCursor, Postings, PruneStats, Scorer, Term,
    MAX_TERMS, NORM_CACHE, PAIR_WINDOW,
};
use crate::core::documents::image::ServingImage;
use crate::core::documents::lists::up_f32;

/// Slots per window.
const STRIDE: usize = PAIR_WINDOW as usize;
/// Slots per range, the unit whose bounds rule out parts of a window.
pub(in super::super) const RANGE: usize = 1 << SHIFT;
const SHIFT: usize = 8;
/// Ranges per window.
const RANGES: usize = STRIDE / RANGE;
/// Word-count classes of a bound table: exact below a hundred words, then a few percent wide.
const CLASSES: usize = 256;
/// Rows of a bound table: a frequency below fifteen, or fifteen and more.
const ROWS: usize = 16;
/// Entries of one term's bound table.
const TABLE: usize = ROWS * CLASSES;
/// What the terms' ceilings sum to once scaled. The room above it holds the rounding.
const SCALED: f64 = 60_000.0;
/// A lookup term is read whole over the window when it has at most this many postings there per
/// chunk still in play; otherwise its list is sought chunk by chunk.
const READ_WHOLE: usize = 16;

/// The least word count of each class and the class of each word count below [`NORM_CACHE`].
fn classes() -> &'static ([u32; CLASSES], Vec<u8>) {
    static TABLE: std::sync::OnceLock<([u32; CLASSES], Vec<u8>)> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut edges = [0u32; CLASSES];
        for class in 1..CLASSES {
            let previous = edges[class - 1];
            edges[class] = if class < 100 {
                class as u32
            } else {
                (previous + 1).max((f64::from(previous) * 1.0285).round() as u32)
            };
        }
        let of = (0..NORM_CACHE as u32)
            .map(|words| (edges.partition_point(|&edge| edge <= words) - 1) as u8)
            .collect();
        (edges, of)
    })
}

/// The class of each slot's word count, from the counts capped at `u16::MAX`.
pub(in super::super) fn slot_classes(word_counts: &[u16]) -> Vec<u8> {
    let (_, of) = classes();
    let last = of.len() - 1;
    word_counts
        .iter()
        .map(|&words| of[usize::from(words).min(last)])
        .collect()
}

/// The weight at idf one that a step of a [`range_tops`] byte stands for.
pub(in super::super) fn range_step(average: f64, bm25: Bm25) -> Option<f64> {
    Some(Bound::new(1.0, average, bm25)?.at(u32::MAX, 0) / 254.0)
}

/// Per range of [`RANGE`] slots, the most `list` weighs there at idf one, in steps of `step`
/// rounded up; zero where it has no posting.
pub(in super::super) fn range_tops(
    list: &Postings<'_>,
    slots: usize,
    step: f64,
    weight: impl Fn(u32, u32) -> f64,
) -> Vec<u8> {
    let mut tops = vec![0u8; slots.div_ceil(RANGE)];
    let mut cursor = ImpactCursor::new();
    cursor.open(list);
    cursor.drain_first(usize::MAX, |slot, frequency| {
        let top = &mut tops[slot as usize >> SHIFT];
        *top = (*top).max(((weight(slot, frequency) / step) as u8).saturating_add(1));
    });
    tops
}

/// One query's lists and constants, the same for all its windows.
pub(super) struct Lists<'q, 'a> {
    pub(super) image: &'a ServingImage,
    pub(super) postings: &'q [(Postings<'a>, f64, Bound)],
    /// Each list's [`range_tops`], where the checkpoint has them, and their step.
    pub(super) tops: &'q [Option<&'a [u8]>],
    pub(super) step: f64,
    pub(super) scorer: &'q Scorer<'a>,
    pub(super) norms: &'q [f64],
    /// The class of each slot's word count.
    pub(super) classes: &'q [u8],
    /// What a cut on summed bounds is multiplied by to cover the sums' rounding.
    pub(super) cut_factor: f64,
    /// The bonuses a hit has, one per required term.
    pub(super) base: f64,
}

impl Lists<'_, '_> {
    /// The bound of term `i` over the slots `lo..hi` from its range bounds, if it has them.
    pub(super) fn bound(&self, i: usize, lo: u32, hi: u32, ceiling: f64) -> Option<f64> {
        let tops = self.tops[i]?;
        let to = (hi as usize).div_ceil(RANGE).min(tops.len());
        // By value: the maximum of references is not vectorized.
        let top = tops[lo as usize >> SHIFT..to].iter().copied().max()?;
        let idf = self.postings[i].1;
        Some((f64::from(top) * self.step * idf * (1.0 + 1e-12)).min(ceiling))
    }
}

/// One window of a query, of at most [`STRIDE`] slots from a multiple of [`RANGE`].
pub(super) struct Window<'w, 'a> {
    pub(super) lo: u32,
    pub(super) hi: u32,
    pub(super) blocks: &'w [Option<BlockBounds<'a>>],
    /// Each term's bound over the window, zero for one without a posting in it.
    pub(super) bounds: &'w [f64],
    /// The terms one of which every hit has, the demoted ones among them.
    pub(super) essential: &'w [usize],
    pub(super) demoted: &'w [usize],
    pub(super) quiet: &'w [usize],
}

/// The query's best chunks so far.
pub(super) struct Best<'w> {
    pub(super) candidates: &'w mut Vec<(f64, u32)>,
    pub(super) heap: &'w mut BinaryHeap<Reverse<u64>>,
    pub(super) floor: &'w mut u64,
    pub(super) threshold: &'w mut f64,
    /// A score as many chunks as the query wants are sure to reach.
    pub(super) sure: f64,
    /// The chunks the query wants, and the most `heap` holds.
    pub(super) limit: usize,
}

impl Best<'_> {
    /// The score a chunk must reach.
    fn cut(&self) -> f64 {
        self.threshold.max(self.sure)
    }

    /// Takes the chunk at `slot` if its score is no less than the floor; whether the floor rose.
    fn offer(&mut self, score: f64, slot: u32) -> bool {
        let bits = score.to_bits();
        if bits.wrapping_sub(*self.floor) > f64::INFINITY.to_bits() - *self.floor {
            return false;
        }
        self.candidates.push((score, slot));
        if self.heap.len() < self.limit {
            self.heap.push(Reverse(bits));
        } else if bits == *self.floor {
            return false;
        } else {
            *self.heap.peek_mut().expect("full heap") = Reverse(bits);
        }
        if self.heap.len() < self.limit {
            return false;
        }
        *self.floor = self.heap.peek().expect("full heap").0;
        *self.threshold = f64::from_bits(*self.floor);
        true
    }
}

#[cfg_attr(test, derive(Clone))]
pub(super) struct Sieve {
    /// Weight bounds at idf one by frequency row and length class, for one BM25 shape.
    unit: Vec<f32>,
    unit_key: Option<[u64; 4]>,
    scale: f64,
    /// A required term's bonus once scaled, and the bonuses a hit has.
    bonus: u32,
    base: u32,
    /// Scaled bounds, [`TABLE`] per term and two spare for a wide read of the last.
    tables: Vec<u16>,
    /// The terms whose table this query filled, a bit each.
    ready: u64,
    /// The window's sums by offset, zero between windows.
    acc: Vec<u16>,
    /// Frequencies read in the current window by term and offset, stamped in the upper half.
    cells: Vec<u32>,
    stamp: u32,
    /// The chunks still in play and the bound of each.
    offsets: Vec<u32>,
    uppers: Vec<u32>,
    /// Scaled bounds of each term in each range of the window, [`RANGES`] per term.
    caps: Vec<u32>,
    /// The lookup terms' bounds in each range.
    rest: [u32; RANGES],
    /// The ranges some chunk of which could be a hit.
    live: [bool; RANGES],
    /// The terms looked up, strongest first, and those of them left to seek per chunk.
    others: Vec<usize>,
    open: Vec<usize>,
}

impl Default for Sieve {
    fn default() -> Self {
        Self {
            unit: Vec::new(),
            unit_key: None,
            scale: 0.0,
            bonus: 0,
            base: 0,
            tables: Vec::new(),
            ready: 0,
            acc: Vec::new(),
            cells: Vec::new(),
            stamp: 0,
            offsets: Vec::new(),
            uppers: Vec::new(),
            caps: Vec::new(),
            rest: [0; RANGES],
            live: [false; RANGES],
            others: Vec::new(),
            open: Vec::new(),
        }
    }
}

impl Sieve {
    /// Readies a query of `count` terms whose ceilings sum to `total`; false when it admits no
    /// scaled bounds.
    pub(super) fn open(
        &mut self,
        count: usize,
        needed: usize,
        total: f64,
        average: f64,
        bm25: Bm25,
    ) -> bool {
        let room = (SCALED / (needed + 1) as f64).floor() - 2.0 * count as f64;
        self.scale = room / total;
        // Above what every term's bound, rounded up, can sum to.
        self.bonus = if needed > 0 {
            room as u32 + count as u32 + 1
        } else {
            0
        };
        self.base = needed as u32 * self.bonus;
        if !(self.scale.is_finite() && self.scale > 0.0) {
            return false;
        }
        let key = [average, bm25.k1, bm25.b, bm25.one_minus_b].map(f64::to_bits);
        if self.unit_key != Some(key) {
            let Some(bound) = Bound::new(1.0, average, bm25) else {
                return false;
            };
            self.unit.clear();
            for row in 0..ROWS as u32 {
                self.unit.extend(classes().0.iter().map(|&edge| match row {
                    0 => 0.0,
                    15 => up_f32(bound.at(u32::MAX, 0)),
                    _ => up_f32(bound.at(row, edge)),
                }));
            }
            self.unit_key = Some(key);
        }
        self.ready = 0;
        if self.tables.len() < count * TABLE + 2 {
            self.tables.resize(count * TABLE + 2, 0);
        }
        if self.cells.len() < count * STRIDE {
            self.cells.resize(count * STRIDE, 0);
        }
        self.acc.resize(STRIDE, 0);
        self.caps.resize(count * RANGES, 0);
        true
    }

    /// Ranks the chunks of `window` into `best`, whose cut is above zero, and returns how many it
    /// scored. Leaves the essential terms' cursors anywhere up to the window's end.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rank<'a>(
        &mut self,
        lists: &Lists<'_, 'a>,
        window: &Window<'_, 'a>,
        terms: &mut [Term],
        cursors: &mut [ImpactCursor<'a>],
        weights: &mut [f64],
        best: &mut Best<'_>,
        stats: &mut PruneStats,
    ) -> usize {
        let count = terms.len();
        let (lo, hi) = (window.lo, window.hi);
        let effective = lists.base + best.cut();
        let mut need = self.need(best.cut() * lists.cut_factor);
        if !self.bound_ranges(lists, window, terms, need) {
            stats.skipped_windows += 1;
            return 0;
        }
        self.next_window();
        let classes = &lists.classes[lo as usize..];
        let live = self.live;
        // The window bounds of the terms before and after each one: together the others' sum.
        let (mut before, mut after) = ([0.0f64; MAX_TERMS], [0.0f64; MAX_TERMS]);
        for i in 1..count {
            before[i] = before[i - 1] + window.bounds[i - 1];
            after[count - 1 - i] = after[count - i] + window.bounds[count - i];
        }
        for &i in window.essential {
            if window.bounds[i] == 0.0 || window.demoted.contains(&i) {
                continue;
            }
            let term = &terms[i];
            self.ready(i, term.idf, term.ceiling, self.bonus_of(term));
            let others = before[i] + after[i];
            let blocks = window.blocks[i].as_ref();
            // Passed over: a block no chunk of which can reach the threshold, by its own bound
            // or by those of the ranges it lies in.
            let pass = |block: usize| {
                blocks.is_some_and(|blocks| {
                    let bound = blocks.block(block, term.bound, term.ceiling) + term.bonus;
                    sum_bound(others + bound, count) < effective
                        || blocks.span(block).is_some_and(|(first, last)| {
                            let from = first.saturating_sub(lo) as usize >> SHIFT;
                            !live[from..=(last - lo) as usize >> SHIFT].contains(&true)
                        })
                })
            };
            let mut taken = 0usize;
            stats.skipped_blocks += cursors[i].drain_below(hi, pass, |slots, frequencies, _, _| {
                taken += slots.len();
                self.add(i, lo, classes, slots, frequencies);
            });
            stats.accumulated += taken;
        }
        let mut others = std::mem::take(&mut self.others);
        let mut open = std::mem::take(&mut self.open);
        others.clear();
        open.clear();
        let looked_up = window.quiet.iter().chain(window.demoted).copied();
        others.extend(looked_up.filter(|&i| window.bounds[i] > 0.0));
        others.sort_by(|&a, &b| window.bounds[b].total_cmp(&window.bounds[a]));
        self.rest = [0; RANGES];
        for &i in &others {
            for (rest, &cap) in self.rest.iter_mut().zip(&self.caps[i * RANGES..]) {
                *rest += cap;
            }
        }
        self.gather(need);
        for &i in &others {
            if self.offsets.is_empty() {
                break;
            }
            let term = &mut terms[i];
            let postings = &lists.postings[i].0;
            self.ready(i, term.idf, term.ceiling, self.bonus_of(term));
            term.load_dense(lists.image, postings);
            if let Some(table) = term.dense.as_ref() {
                stats.table_lookups += self.offsets.len();
                self.settle_dense(i, lo, table, classes, need);
                open.push(i);
                continue;
            }
            let expected = postings.count as usize * STRIDE / lists.image.slot_total();
            if self.offsets.len() * READ_WHOLE < expected + 64 {
                open.push(i);
                continue;
            }
            cursors[i].seek_in(lo, window.blocks[i].as_ref());
            cursors[i].drain_below(
                hi,
                |_| false,
                |slots, frequencies, _, _| self.keep(i, lo, slots, frequencies),
            );
            self.settle_read(i, classes, need);
        }
        stats.survivors += self.offsets.len();
        let mut scored = 0usize;
        'chunks: for (&offset, &upper) in self.offsets.iter().zip(&self.uppers) {
            let mut upper = upper;
            if upper < need {
                continue;
            }
            let slot = lo + offset;
            let norm = lists.scorer.norm(lists.norms, slot);
            for &i in &open {
                let table = terms[i].dense.as_ref();
                let tf = match table.map(|table| table.get(slot as usize)) {
                    Some(15) | None => {
                        stats.cursor_lookups += 1;
                        cursors[i].seek_in(slot, window.blocks[i].as_ref());
                        if cursors[i].doc() == slot {
                            cursors[i].frequency()
                        } else {
                            0
                        }
                    }
                    Some(found) => u32::from(found),
                };
                if tf > 0 {
                    weights[i] = lists.scorer.weigh(terms[i].idf, f64::from(tf), norm);
                }
                if table.is_none() {
                    // `upper` holds the term's range bound until its weight is known.
                    upper -= self.caps[i * RANGES + (offset as usize >> SHIFT)];
                    if tf > 0 {
                        upper += self.up(weights[i]) + self.bonus_of(&terms[i]);
                    }
                    if upper < need {
                        weights[..count].fill(0.0);
                        continue 'chunks;
                    }
                }
            }
            // The sum in query term order, from zero, as the exhaustive ranking adds.
            let mut score = 0.0f64;
            for (i, weight) in weights[..count].iter_mut().enumerate() {
                let tf = self.frequency(i, offset as usize);
                if tf > 0 {
                    *weight = lists.scorer.weigh(terms[i].idf, f64::from(tf), norm);
                }
                score += *weight;
                *weight = 0.0;
            }
            scored += 1;
            if best.offer(score, slot) {
                need = self.need(best.cut() * lists.cut_factor);
            }
        }
        self.others = others;
        self.open = open;
        scored
    }

    /// Fills `caps` and `live` for the window; false when no range can hold a hit.
    fn bound_ranges(
        &mut self,
        lists: &Lists<'_, '_>,
        window: &Window<'_, '_>,
        terms: &[Term],
        need: u32,
    ) -> bool {
        let mut totals = [0u32; RANGES];
        for (i, &bound) in window.bounds.iter().enumerate() {
            let bonus = if bound > 0.0 {
                self.bonus_of(&terms[i])
            } else {
                0
            };
            let cap = self.up(bound - terms[i].bonus);
            let caps: &mut [u32; RANGES] = (&mut self.caps[i * RANGES..][..RANGES])
                .try_into()
                .expect("a term's ranges");
            match lists.tops[i] {
                Some(tops) if cap > 0 => {
                    let factor = (lists.step * lists.postings[i].1 * self.scale) as f32;
                    caps.fill(0);
                    for (cell, &top) in caps.iter_mut().zip(&tops[window.lo as usize >> SHIFT..]) {
                        let scaled = (f32::from(top) * factor) as i32 + 1;
                        *cell = ((scaled as u32).min(cap) + bonus) * u32::from(top > 0);
                    }
                }
                _ => caps.fill(cap + bonus),
            }
            for (total, &cap) in totals.iter_mut().zip(caps.iter()) {
                *total += cap;
            }
        }
        for (live, &total) in self.live.iter_mut().zip(&totals) {
            *live = total >= need;
        }
        self.live.contains(&true)
    }

    /// The scaled bonus of `term`.
    fn bonus_of(&self, term: &Term) -> u32 {
        if term.bonus > 0.0 {
            self.bonus
        } else {
            0
        }
    }

    /// A bound scaled up.
    fn up(&self, bound: f64) -> u32 {
        if bound > 0.0 {
            (bound * self.scale) as u32 + 1
        } else {
            0
        }
    }

    /// The least scaled sum a chunk scoring `cut` can have.
    fn need(&self, cut: f64) -> u32 {
        self.base + (cut * self.scale * (1.0 - 1e-9)) as u32
    }

    /// Fills the table of term `i` unless this query already did.
    fn ready(&mut self, i: usize, idf: f64, ceiling: f64, bonus: u32) {
        if self.ready & (1 << i) != 0 {
            return;
        }
        self.ready |= 1 << i;
        let cap = self.up(ceiling) as i32;
        let bonus = bonus as u16;
        let factor = (idf * self.scale) as f32;
        let table = &mut self.tables[i * TABLE..(i + 1) * TABLE];
        for (scaled, &unit) in table[CLASSES..].iter_mut().zip(&self.unit[CLASSES..]) {
            *scaled = ((unit * factor) as i32 + 1).min(cap) as u16 + bonus;
        }
        table[..CLASSES].fill(0);
    }

    /// Starts a window: the frequencies kept so far expire.
    fn next_window(&mut self) {
        self.stamp = self.stamp.wrapping_add(1 << 16);
        if self.stamp == 0 {
            self.cells.fill(0);
            self.stamp = 1 << 16;
        }
    }

    /// Adds a run of term `i`'s postings to the window's sums and keeps their frequencies.
    #[inline]
    fn add(&mut self, i: usize, lo: u32, classes: &[u8], slots: &[u32], frequencies: &[u32]) {
        let stamp = self.stamp;
        let table: &[u16; TABLE] = self.tables[i * TABLE..][..TABLE]
            .try_into()
            .expect("a term's table");
        let cells = &mut self.cells[i * STRIDE..(i + 1) * STRIDE];
        let acc = &mut self.acc[..STRIDE];
        let classes = &classes[..STRIDE.min(classes.len())];
        for (&slot, &frequency) in slots.iter().zip(frequencies) {
            let offset = (slot - lo) as usize;
            let row = frequency.min(15) as usize * CLASSES + usize::from(classes[offset]);
            acc[offset] += table[row & (TABLE - 1)];
            cells[offset] = stamp | frequency;
        }
    }

    /// Keeps a run of term `i`'s frequencies.
    #[inline]
    fn keep(&mut self, i: usize, lo: u32, slots: &[u32], frequencies: &[u32]) {
        let stamp = self.stamp;
        let cells = &mut self.cells[i * STRIDE..(i + 1) * STRIDE];
        for (&slot, &frequency) in slots.iter().zip(frequencies) {
            cells[(slot - lo) as usize] = stamp | frequency;
        }
    }

    /// The frequency of term `i` at `offset`, zero unless this window read one.
    #[inline]
    fn frequency(&self, i: usize, offset: usize) -> u32 {
        let cell = self.cells[i * STRIDE + offset];
        if cell >> 16 == self.stamp >> 16 {
            cell & 0xFFFF
        } else {
            0
        }
    }

    /// Moves the chunks whose sum with their range's `rest` reaches `need` to `offsets`, that
    /// whole bound to `uppers`, and clears the sums.
    fn gather(&mut self, need: u32) {
        self.offsets.clear();
        self.uppers.clear();
        self.offsets.reserve(STRIDE);
        self.uppers.reserve(STRIDE);
        #[cfg(target_arch = "x86_64")]
        let wide = std::arch::is_x86_feature_detected!("avx2");
        for range in 0..RANGES {
            if !self.live[range] {
                self.acc[range * RANGE..][..RANGE].fill(0);
                continue;
            }
            // A chunk without an essential term is no hit whatever the others say.
            let least = need.saturating_sub(self.rest[range]).clamp(1, 0xFFFF) as u16;
            #[cfg(target_arch = "x86_64")]
            if wide {
                // SAFETY: AVX2 was detected, and room for the whole window is reserved.
                unsafe { self.gather_avx2(range, least) };
                continue;
            }
            self.gather_plain(range, least);
        }
    }

    fn gather_plain(&mut self, range: usize, least: u16) {
        let rest = self.rest[range];
        for (at, sum) in self.acc[range * RANGE..][..RANGE].iter_mut().enumerate() {
            let sum = std::mem::take(sum);
            if sum >= least {
                self.offsets.push((range * RANGE + at) as u32);
                self.uppers.push(u32::from(sum) + rest);
            }
        }
    }

    /// # Safety
    /// The CPU has AVX2, and `offsets` and `uppers` have room for the range.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn gather_avx2(&mut self, range: usize, least: u16) {
        use std::arch::x86_64::*;
        let (from, rest) = (range * RANGE, self.rest[range]);
        let least = _mm256_set1_epi16(least as i16);
        let mut count = self.offsets.len();
        let (offsets, uppers) = (self.offsets.as_mut_ptr(), self.uppers.as_mut_ptr());
        for (block, sums) in self.acc[from..from + RANGE]
            .as_chunks_mut::<32>()
            .0
            .iter_mut()
            .enumerate()
        {
            let at = sums.as_mut_ptr().cast::<__m256i>();
            // SAFETY: `sums` holds 32 `u16`s, two unaligned vectors.
            let mut kept = unsafe {
                let (a, b) = (_mm256_loadu_si256(at), _mm256_loadu_si256(at.add(1)));
                let a = _mm256_cmpeq_epi16(_mm256_max_epu16(a, least), a);
                let b = _mm256_cmpeq_epi16(_mm256_max_epu16(b, least), b);
                _mm256_movemask_epi8(_mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi16(a, b)))
                    as u32
            };
            while kept != 0 {
                let i = kept.trailing_zeros() as usize;
                kept &= kept - 1;
                // SAFETY: the caller reserved room, and `i` is below 32.
                unsafe {
                    offsets.add(count).write((from + block * 32 + i) as u32);
                    uppers
                        .add(count)
                        .write(u32::from(*sums.get_unchecked(i)) + rest);
                }
                count += 1;
            }
            sums.fill(0);
        }
        // SAFETY: the first `count` entries of both are written.
        unsafe {
            self.offsets.set_len(count);
            self.uppers.set_len(count);
        }
    }

    /// Adds term `i`'s bound, never above `cap`, to every kept chunk and drops those short of
    /// `need`. `row` gives the term's frequency row at an offset.
    #[inline(always)]
    fn settle_plain(
        &mut self,
        i: usize,
        classes: &[u8],
        need: u32,
        row: impl Fn(&Self, usize) -> usize,
    ) {
        let mut kept = 0usize;
        for read in 0..self.offsets.len() {
            let offset = self.offsets[read] as usize;
            let at = row(self, offset) * CLASSES + usize::from(classes[offset]);
            let cap = self.caps[i * RANGES + (offset >> SHIFT)];
            let sum = self.uppers[read] - cap + u32::from(self.tables[i * TABLE + at]).min(cap);
            self.offsets[kept] = offset as u32;
            self.uppers[kept] = sum;
            kept += usize::from(sum >= need);
        }
        self.offsets.truncate(kept);
        self.uppers.truncate(kept);
    }

    /// Settles term `i` from its direct frequency table.
    fn settle_dense(&mut self, i: usize, lo: u32, table: &Dense, classes: &[u8], need: u32) {
        let nibbles = table.nibble_bytes();
        #[cfg(target_arch = "x86_64")]
        if self.wide(classes) && nibbles.len() >= (lo as usize + STRIDE) / 2 + 4 {
            // SAFETY: `wide` found AVX2, and every slot's four bytes lie within `nibbles`.
            unsafe { self.settle_avx2::<true>(i, lo, nibbles, classes, need) };
            return;
        }
        self.settle_plain(i, classes, need, |_, offset| {
            let slot = lo as usize + offset;
            usize::from((nibbles[slot >> 1] >> ((slot & 1) * 4)) & 15)
        });
    }

    /// Settles term `i` from the frequencies this window read.
    fn settle_read(&mut self, i: usize, classes: &[u8], need: u32) {
        #[cfg(target_arch = "x86_64")]
        if self.wide(classes) {
            // SAFETY: `wide` found AVX2.
            unsafe { self.settle_avx2::<false>(i, 0, &[], classes, need) };
            return;
        }
        self.settle_plain(i, classes, need, |sieve, offset| {
            sieve.frequency(i, offset).min(15) as usize
        });
    }

    /// Whether [`Self::settle_avx2`] may run: AVX2, and four readable class bytes per offset.
    #[cfg(target_arch = "x86_64")]
    fn wide(&self, classes: &[u8]) -> bool {
        classes.len() >= STRIDE + 4 && std::arch::is_x86_feature_detected!("avx2")
    }

    /// [`Self::settle_plain`], eight chunks at a time.
    ///
    /// # Safety
    /// The CPU has AVX2; `classes` holds four bytes past every kept offset; with `DENSE`,
    /// `nibbles` holds four bytes from the byte of every kept slot.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn settle_avx2<const DENSE: bool>(
        &mut self,
        i: usize,
        lo: u32,
        nibbles: &[u8],
        classes: &[u8],
        need: u32,
    ) {
        use std::arch::x86_64::*;
        let len = self.offsets.len();
        let table = self.tables[i * TABLE..][..TABLE + 2].as_ptr();
        let cells = if DENSE {
            std::ptr::null()
        } else {
            self.cells[i * STRIDE..(i + 1) * STRIDE].as_ptr()
        };
        let (offsets, uppers) = (self.offsets.as_mut_ptr(), self.uppers.as_mut_ptr());
        let (low, one, byte_mask) = (
            _mm256_set1_epi32(15),
            _mm256_set1_epi32(1),
            _mm256_set1_epi32(0xFF),
        );
        let half = _mm256_set1_epi32(0xFFFF);
        let base = _mm256_set1_epi32(lo as i32);
        let stamp = _mm256_set1_epi32((self.stamp >> 16) as i32);
        let caps = self.caps[i * RANGES..(i + 1) * RANGES].as_ptr();
        let short = _mm256_set1_epi32(need as i32 - 1);
        let mut kept = 0usize;
        let mut read = 0usize;
        // SAFETY: loads and stores stay below `len` (`kept <= read`, and `read + 8 <= len`); the
        // gathers read what the contract grants, and a table index is below `TABLE`
        // with one spare entry after it.
        unsafe {
            while read + 8 <= len {
                let offset = _mm256_loadu_si256(offsets.add(read).cast());
                let sum = _mm256_loadu_si256(uppers.add(read).cast());
                let row = if DENSE {
                    let slot = _mm256_add_epi32(base, offset);
                    let byte = _mm256_i32gather_epi32::<1>(
                        nibbles.as_ptr().cast(),
                        _mm256_srli_epi32::<1>(slot),
                    );
                    let shift = _mm256_slli_epi32::<2>(_mm256_and_si256(slot, one));
                    _mm256_and_si256(_mm256_srlv_epi32(byte, shift), low)
                } else {
                    let cell = _mm256_i32gather_epi32::<4>(cells.cast(), offset);
                    let fresh = _mm256_cmpeq_epi32(_mm256_srli_epi32::<16>(cell), stamp);
                    _mm256_and_si256(_mm256_min_epi32(_mm256_and_si256(cell, half), low), fresh)
                };
                let class = _mm256_and_si256(
                    _mm256_i32gather_epi32::<1>(classes.as_ptr().cast(), offset),
                    byte_mask,
                );
                let at = _mm256_or_si256(_mm256_slli_epi32::<8>(row), class);
                let bound = _mm256_and_si256(_mm256_i32gather_epi32::<2>(table.cast(), at), half);
                let cap = _mm256_i32gather_epi32::<4>(
                    caps.cast(),
                    _mm256_srli_epi32::<{ SHIFT as i32 }>(offset),
                );
                let sum =
                    _mm256_add_epi32(_mm256_sub_epi32(sum, cap), _mm256_min_epi32(bound, cap));
                let keep = _mm256_movemask_ps(_mm256_castsi256_ps(_mm256_cmpgt_epi32(sum, short)))
                    as usize;
                let order = _mm256_loadu_si256(FRONT[keep].as_ptr().cast());
                _mm256_storeu_si256(
                    offsets.add(kept).cast(),
                    _mm256_permutevar8x32_epi32(offset, order),
                );
                _mm256_storeu_si256(
                    uppers.add(kept).cast(),
                    _mm256_permutevar8x32_epi32(sum, order),
                );
                kept += keep.count_ones() as usize;
                read += 8;
            }
            while read < len {
                let offset = *offsets.add(read) as usize;
                let row = if DENSE {
                    let slot = lo as usize + offset;
                    u32::from(*nibbles.get_unchecked(slot >> 1) >> ((slot & 1) * 4)) & 15
                } else {
                    let cell = *cells.add(offset);
                    if cell >> 16 == self.stamp >> 16 {
                        (cell & 0xFFFF).min(15)
                    } else {
                        0
                    }
                };
                let at = row as usize * CLASSES + usize::from(*classes.get_unchecked(offset));
                let cap = *caps.add(offset >> SHIFT);
                let sum = *uppers.add(read) - cap + u32::from(*table.add(at)).min(cap);
                *offsets.add(kept) = offset as u32;
                *uppers.add(kept) = sum;
                kept += usize::from(sum >= need);
                read += 1;
            }
        }
        self.offsets.truncate(kept);
        self.uppers.truncate(kept);
    }
}

/// For every eight-bit mask, the lane order that moves its set lanes to the front.
#[cfg(target_arch = "x86_64")]
static FRONT: [[u32; 8]; 256] = {
    let mut table = [[0u32; 8]; 256];
    let mut mask = 0;
    while mask < 256 {
        let (mut lane, mut at) = (0, 0);
        while lane < 8 {
            if mask >> lane & 1 == 1 {
                table[mask][at] = lane;
                at += 1;
            }
            lane += 1;
        }
        mask += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_class_holds_no_shorter_word_count_than_its_edge() {
        let (edges, of) = classes();
        assert!(edges.windows(2).all(|pair| pair[0] < pair[1]));
        for (words, &class) in of.iter().enumerate() {
            let class = usize::from(class);
            assert!(edges[class] as usize <= words);
            assert!(edges
                .get(class + 1)
                .is_none_or(|&next| next as usize > words));
        }
        assert_eq!(slot_classes(&[0, 5, u16::MAX])[..2], [0, 5]);
        assert_eq!(slot_classes(&[u16::MAX])[0], of[of.len() - 1]);
    }

    #[test]
    fn frequencies_expire_with_their_window_when_the_stamp_wraps() {
        let mut sieve = Sieve::default();
        assert!(sieve.open(2, 0, 10.0, 8.0, Bm25::DEFAULT));
        sieve.stamp = 0xFFFE_0000;
        sieve.next_window();
        sieve.keep(1, 0, &[3], &[7]);
        assert_eq!(sieve.frequency(1, 3), 7);
        for _ in 0..3 {
            sieve.next_window();
            assert_eq!(sieve.frequency(1, 3), 0);
            assert_ne!(sieve.stamp, 0);
        }
    }

    /// The wide and the plain forms keep the same chunks with the same bounds.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn wide_and_plain_passes_agree() {
        use crate::core::documents::postings::CheckpointPacker;
        use crate::core::documents::xorshift64;

        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut state = 0x510e_527f_ade6_82d1u64;
        let mut next = move |below: u64| xorshift64(&mut state) % below;
        let lo = 2 * STRIDE as u32;
        let classes: Vec<u8> = (0..STRIDE + 8).map(|_| next(256) as u8).collect();
        let mut postings: Vec<(u32, u32)> = Vec::new();
        for slot in 0..4 * STRIDE as u32 {
            if next(3) == 0 {
                postings.push((slot, 1 + next(24) as u32));
            }
        }
        let mut bytes = Vec::new();
        let mut packer = CheckpointPacker::with_info(true, &|_| 9, false);
        for &(slot, frequency) in &postings {
            packer.push(slot as usize, frequency, &mut bytes);
        }
        packer.finish(&mut bytes);
        let dense = Dense::build(
            4 * STRIDE,
            &Postings {
                bytes: &bytes,
                count: postings.len() as u32,
                blocked: true,
                impacts: true,
            },
        );
        let mut sieve = Sieve::default();
        assert!(sieve.open(3, 0, 12.0, 40.0, Bm25::DEFAULT));
        sieve.next_window();
        for i in 0..3 {
            sieve.ready(i, 1.0 + i as f64, 4.0, 0);
            for range in 0..RANGES {
                sieve.caps[i * RANGES + range] = 5_000 + next(12_000) as u32;
            }
        }
        for range in 0..RANGES {
            sieve.live[range] = next(8) != 0;
            sieve.rest[range] = sieve.caps[RANGES + range] + sieve.caps[2 * RANGES + range];
        }
        for (i, share) in [(0, 2), (2, 3)] {
            let slots: Vec<u32> = (lo..lo + STRIDE as u32)
                .filter(|_| next(share) == 0)
                .collect();
            let frequencies: Vec<u32> = slots.iter().map(|_| 1 + next(20) as u32).collect();
            if i == 0 {
                sieve.add(i, lo, &classes, &slots, &frequencies);
            } else {
                sieve.keep(i, lo, &slots, &frequencies);
            }
        }
        for need in [1u32, 9_000, 20_000, 30_000] {
            let (mut wide, mut plain) = (sieve.clone(), sieve.clone());
            wide.gather(need);
            for range in (0..RANGES)
                .filter(|&range| plain.live[range])
                .collect::<Vec<_>>()
            {
                let least = need.saturating_sub(plain.rest[range]).clamp(1, 0xFFFF) as u16;
                plain.gather_plain(range, least);
            }
            assert_eq!(
                (&wide.offsets, &wide.uppers),
                (&plain.offsets, &plain.uppers)
            );
            assert!(wide.acc.iter().all(|&sum| sum == 0));
            assert!(!wide.offsets.is_empty());
            wide.settle_dense(1, lo, &dense, &classes, need);
            plain.settle_plain(1, &classes, need, |_, offset| {
                usize::from(dense.get(lo as usize + offset))
            });
            assert_eq!(
                (&wide.offsets, &wide.uppers),
                (&plain.offsets, &plain.uppers)
            );
            wide.settle_read(2, &classes, need);
            plain.settle_plain(2, &classes, need, |sieve, offset| {
                sieve.frequency(2, offset).min(15) as usize
            });
            assert_eq!(
                (&wide.offsets, &wide.uppers),
                (&plain.offsets, &plain.uppers)
            );
        }
    }
}
