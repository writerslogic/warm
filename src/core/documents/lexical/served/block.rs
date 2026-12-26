// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Scoring and pruning the candidates of one posting block together.

use anyhow::{ensure, Result};

use super::{Rt, Run, Top, SATURATED};
use crate::core::documents::impact::prefetch;
use crate::core::documents::lexical::wand::{sum_bound, Bound, Reach};
use crate::core::documents::postings::CHECKPOINT_BLOCK;

/// One value per candidate of a block.
pub(super) type Row = [u32; CHECKPOINT_BLOCK];

/// The length normalizations of a block's candidates and the sums of their weights so far.
pub(super) struct Sums {
    norms: [f64; CHECKPOINT_BLOCK],
    sums: [f64; CHECKPOINT_BLOCK],
}

impl Sums {
    pub(super) fn new() -> Self {
        Self {
            norms: [0.0; CHECKPOINT_BLOCK],
            sums: [0.0; CHECKPOINT_BLOCK],
        }
    }

    /// Writes to `kept` the candidates, of those for which `also` holds, that reach the k-th
    /// best score with `rest` more; returns how many.
    pub(super) fn reaching(
        &self,
        n: usize,
        reach: Reach,
        rest: f64,
        also: impl Fn(usize) -> bool,
        kept: &mut Row,
    ) -> usize {
        let mut k = 0;
        for (m, &sum) in self.sums[..n].iter().enumerate() {
            kept[k] = m as u32;
            k += usize::from(reach.holds(sum + rest) & also(m));
        }
        k
    }

    /// Keeps the candidates at `kept` (ascending) of `n`.
    pub(super) fn keep(&mut self, kept: &[u32], n: usize) {
        keep(&mut self.norms, kept, n);
        keep(&mut self.sums, kept, n);
    }
}

/// Moves the values at `kept` (ascending) of the first `n` to the front.
pub(super) fn keep<T: Copy>(values: &mut [T; CHECKPOINT_BLOCK], kept: &[u32], n: usize) {
    if kept.len() == n {
        return;
    }
    for (to, &from) in kept.iter().enumerate() {
        values[to] = values[from as usize % CHECKPOINT_BLOCK];
    }
}

/// How the matches of a block of a lead list are scored: row 0 holds their frequencies in the
/// lead, row `p` those in the list `sequence[p - 1]`.
pub(super) struct Matching<'s> {
    pub(super) lead: Bound,
    pub(super) clauses: usize,
    /// How many times each list's weight enters a score, the lead's first.
    pub(super) times: &'s [f64],
    pub(super) sequence: &'s [usize],
    /// The rows after the lead's that a frequency table filled, which stops at [`SATURATED`].
    pub(super) tabled: usize,
    /// Each clause and its row, in the order a score sums them.
    pub(super) rows: Vec<(usize, usize)>,
}

impl Matching<'_> {
    /// [`Self::rows`] of lists whose clauses are `ids`, the lead's first.
    pub(super) fn clause_rows(ids: &[Vec<usize>], sequence: &[usize]) -> Vec<(usize, usize)> {
        let lists = std::iter::once(0).chain(sequence.iter().map(|&l| l + 1));
        let mut rows: Vec<(usize, usize)> = lists
            .enumerate()
            .flat_map(|(row, list)| ids[list].iter().map(move |&clause| (clause, row)))
            .collect();
        rows.sort_unstable();
        rows
    }
}

impl<'a> Run<'a, '_> {
    /// Offers the first `n` candidates of `slots` whose lead frequency is at least `need`.
    pub(super) fn offer_matches(
        &self,
        plan: &Matching<'_>,
        rest: &mut [Rt<'a>],
        (slots, rows, n): (&mut Row, &mut [Row], usize),
        need: u32,
        sums: &mut Sums,
        top: &mut Top<'_>,
    ) -> Result<()> {
        let floor = top.floor();
        let mut kept = [0u32; CHECKPOINT_BLOCK];
        let mut k = 0;
        for (m, &slot) in slots[..n].iter().enumerate() {
            let tabled = 1..1 + plan.tabled;
            if rows[0][m] < need {
                // Counted, but too light to enter the top.
                continue;
            }
            if rows[tabled].iter().any(|row| row[m] == SATURATED) {
                // A tabled list holds this candidate fifteen times or more: bound its weight by
                // the list's largest frequency, and read the list only when the bound reaches
                // the k-th best score.
                if let Some(floor) = floor {
                    let words = self.words(slot);
                    let mut sum = plan.lead.at(rows[0][m], words) * plan.times[0];
                    for (p, &l) in plan.sequence.iter().enumerate() {
                        let other = &rest[l];
                        let bound = other.bound.expect("a bounded term");
                        let found = rows[p + 1][m];
                        let frequency = if p < plan.tabled && found == SATURATED {
                            other.cursors[0].list_bounds().0
                        } else {
                            found
                        };
                        sum += bound.at(frequency, words) * plan.times[l + 1];
                    }
                    if sum_bound(sum, plan.clauses) < floor {
                        continue;
                    }
                }
                for (p, &l) in plan.sequence[..plan.tabled].iter().enumerate() {
                    if rows[p + 1][m] == SATURATED {
                        let cursor = &mut rest[l].cursors[0];
                        let at = cursor.advance_to(slot);
                        debug_assert_eq!(at, slot, "a tabled slot is in its list");
                        rows[p + 1][m] = cursor.frequency();
                    }
                }
            }
            kept[k] = m as u32;
            k += 1;
        }
        keep(slots, &kept[..k], n);
        for row in rows.iter_mut() {
            keep(row, &kept[..k], n);
        }
        self.start(&slots[..k], sums);
        let rows = plan.rows.iter().map(|&(clause, row)| (clause, &rows[row]));
        self.offer_rows(&slots[..k], rows, sums, top)
    }

    /// Starts the sums of the candidates `slots` at zero.
    pub(super) fn start(&self, slots: &[u32], sums: &mut Sums) {
        for &slot in slots {
            prefetch(self.word_counts, slot as usize);
        }
        for (norm, &slot) in sums.norms.iter_mut().zip(slots) {
            let words = self.words(slot);
            *norm = match self.norms.get(words as usize) {
                Some(&norm) => norm,
                None => self.shape.bm25.norm(f64::from(words), self.shape.average),
            };
        }
        sums.sums[..slots.len()].fill(0.0);
    }

    /// Adds the weights of `clause` at `frequencies`, one per candidate.
    pub(super) fn add(&self, clause: usize, frequencies: &[u32], sums: &mut Sums) {
        self.shape
            .bm25
            .add_weights(self.idfs[clause], frequencies, &sums.norms, &mut sums.sums);
    }

    /// Offers the candidates `slots`, scored afresh as [`super::exact_score`] sums them: the
    /// clauses `rows` holds, which ascend, over the norms in `sums`.
    pub(super) fn offer_rows<'r>(
        &self,
        slots: &[u32],
        rows: impl Iterator<Item = (usize, &'r Row)>,
        sums: &mut Sums,
        top: &mut Top<'_>,
    ) -> Result<()> {
        let n = slots.len();
        sums.sums[..n].fill(0.0);
        for (clause, row) in rows {
            self.add(clause, &row[..n], sums);
        }
        ensure!(
            sums.sums[..n].iter().all(|sum| sum.is_finite()),
            "lexical score is nonfinite; reduce BM25 parameters"
        );
        for (&slot, &score) in slots.iter().zip(&sums.sums) {
            top.offer(score, slot);
        }
        Ok(())
    }
}
