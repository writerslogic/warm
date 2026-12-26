// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Document order by recursive graph bisection (Dhulipala et al., KDD 2016), the order
//! Lucene's `BPIndexReorderer` and PISA's `recursive_graph_bisection` give an index. Documents
//! that share terms end up close together, so posting lists have smaller gaps, denser blocks and
//! tighter block bounds.
//!
//! Documents of similar length are drawn together too. A block's score bound takes its largest
//! frequency at its smallest word count, so one short document among long ones loosens the
//! bound for them all; a length group counts as [`LENGTH_WEIGHT`] shared terms.
//!
//! A round needs only the set of documents that belongs on each side, so it selects the median
//! instead of sorting both halves (Mackenzie et al., SIGIR 2021), and small partitions work on
//! a compact copy of their own rows. The result is a function of the forward index alone: gains
//! are summed in row order and counts are integers, so the thread count never changes it.

use rayon::prelude::*;

/// Partitions this small keep the order they came in.
const MIN_PARTITION: usize = 32;
/// Most rounds per bisection.
const MAX_ITERATIONS: usize = 20;
/// A round that moves at most one document in this many each way is a bisection's last.
const SETTLED_SHARE: usize = 500;
/// Partitions at least this large compute their gains in parallel.
const PARALLEL_MIN: usize = 1 << 14;
/// Halves at least this large are bisected in parallel.
const JOIN_MIN: usize = PARALLEL_MIN / 8;
/// Partitions at most this large, once a quarter of the rows they read, copy their own rows.
const EXTRACT_MAX: usize = 1 << 15;
/// Length groups per doubling of the word count.
const LENGTH_STEPS: f32 = 2.0;
/// Groups [`length_group`] tells apart: every `u32` word count.
const LENGTH_GROUPS: usize = 65;
/// How many shared terms a shared length group is worth.
const LENGTH_WEIGHT: f32 = 48.0;

/// The terms of each document, as `terms[offsets[d]..offsets[d + 1]]`, each row sorted and
/// without repeats; term ids are below `term_count`. `words` is each document's word count, per
/// chunk where it has several.
pub(super) struct ForwardIndex {
    pub(super) offsets: Vec<usize>,
    pub(super) terms: Vec<u32>,
    pub(super) term_count: usize,
    pub(super) words: Vec<u32>,
}

/// Bytes [`order`] holds at most beside a forward index of `pairs` (document, term) pairs: the
/// per-document arrays, and the rows the partitions of [`EXTRACT_MAX`] documents under way
/// copy, a third more for the copies of their own quarters.
pub(super) fn order_bytes(documents: usize, pairs: usize) -> usize {
    let copied = (rayon::current_num_threads() * EXTRACT_MAX).min(documents);
    let share = copied as f64 / documents.max(1) as f64;
    documents * 40 + (pairs as f64 * 4.0 * share * 4.0 / 3.0) as usize
}

/// The rows a partition reads. `groups[d]` is one more term of document `d`: its length group.
struct Rows<'a> {
    offsets: &'a [usize],
    terms: &'a [u32],
    groups: &'a [u32],
    /// What sharing each term is worth.
    weights: &'a [f32],
}

impl Rows<'_> {
    fn row(&self, document: u32) -> &[u32] {
        let document = document as usize;
        &self.terms[self.offsets[document]..self.offsets[document + 1]]
    }

    fn group(&self, document: u32) -> u32 {
        self.groups[document as usize]
    }

    fn add(&self, document: u32, degrees: &mut [u32]) {
        for &term in self.row(document) {
            degrees[term as usize] += 1;
        }
        degrees[self.group(document) as usize] += 1;
    }

    fn remove(&self, document: u32, degrees: &mut [u32]) {
        for &term in self.row(document) {
            degrees[term as usize] -= 1;
        }
        degrees[self.group(document) as usize] -= 1;
    }

    /// How many of `documents` hold each term.
    fn degrees(&self, documents: &[u32]) -> Vec<u32> {
        let count = |documents: &[u32]| {
            let mut degrees = vec![0; self.weights.len()];
            for &document in documents {
                self.add(document, &mut degrees);
            }
            degrees
        };
        if documents.len() < PARALLEL_MIN {
            return count(documents);
        }
        let share = documents.len().div_ceil(rayon::current_num_threads());
        documents
            .par_chunks(share.max(PARALLEL_MIN / 4))
            .map(count)
            .reduce_with(|mut all, part| {
                all.iter_mut()
                    .zip(&part)
                    .for_each(|(all, part)| *all += part);
                all
            })
            .unwrap_or_default()
    }
}

fn length_group(words: u32) -> u32 {
    ((words.max(1) as f32).log2() * LENGTH_STEPS) as u32
}

/// The documents `0..n` of `forward` in bisection order.
pub(super) fn order(forward: &ForwardIndex) -> Vec<u32> {
    let count = forward.offsets.len() - 1;
    let mut documents: Vec<u32> = (0..count as u32).collect();
    let groups: Vec<u32> = forward
        .words
        .iter()
        .map(|&words| forward.term_count as u32 + length_group(words))
        .collect();
    let mut weights = vec![1.0; forward.term_count];
    weights.resize(forward.term_count + LENGTH_GROUPS, LENGTH_WEIGHT);
    let rows = Rows {
        offsets: &forward.offsets,
        terms: &forward.terms,
        groups: &groups,
        weights: &weights,
    };
    // Bits a list spends on a term held by `d` of a side's `size` documents, up to a constant,
    // are `d * log2(size / (d + 1))`, the log-gap cost of the paper. With `f(d) = d * log2(d +
    // 1)`, one more document costs the side `log2(size) - (f(d + 1) - f(d))`.
    let f = |degree: usize| degree as f64 * (degree as f64 + 1.0).log2();
    let steps: Vec<f32> = (0..=count).map(|d| (f(d + 1) - f(d)) as f32).collect();
    bisect(&rows, &steps, &mut documents);
    documents
}

fn bisect(rows: &Rows<'_>, steps: &[f32], documents: &mut [u32]) {
    // Documents nothing tells apart keep the order they came in.
    documents.sort_unstable();
    if documents.len() <= MIN_PARTITION {
        return;
    }
    if documents.len() > EXTRACT_MAX || documents.len() > rows.groups.len().div_ceil(4) {
        return halve(rows, steps, documents);
    }
    let own = OwnRows::of(rows, documents);
    let mut order: Vec<u32> = (0..documents.len() as u32).collect();
    halve(&own.rows(), steps, &mut order);
    for at in &mut order {
        *at = documents[*at as usize];
    }
    documents.copy_from_slice(&order);
}

fn halve(rows: &Rows<'_>, steps: &[f32], documents: &mut [u32]) {
    split(rows, steps, documents);
    let middle = documents.len() / 2;
    let (left, right) = documents.split_at_mut(middle);
    if left.len() >= JOIN_MIN {
        rayon::join(|| bisect(rows, steps, left), || bisect(rows, steps, right));
    } else {
        bisect(rows, steps, left);
        bisect(rows, steps, right);
    }
}

/// A partition's own copy of its rows, its documents numbered from 0 and its terms renumbered
/// in order, without the terms that cannot tell its documents apart: those one of them holds,
/// and those all of them hold.
struct OwnRows {
    offsets: Vec<usize>,
    terms: Vec<u32>,
    groups: Vec<u32>,
    weights: Vec<f32>,
}

impl OwnRows {
    fn of(rows: &Rows<'_>, documents: &[u32]) -> Self {
        const DROPPED: u32 = u32::MAX;
        let mut ids = rows.degrees(documents);
        let mut weights = Vec::new();
        let mut pairs = 0;
        for (id, &weight) in ids.iter_mut().zip(rows.weights) {
            let degree = *id as usize;
            *id = DROPPED;
            if degree > 1 && degree < documents.len() {
                pairs += degree;
                *id = weights.len() as u32;
                weights.push(weight);
            }
        }
        // A dropped group still needs a term; this one is worth nothing.
        let nothing = weights.len() as u32;
        weights.push(0.0);
        let mut offsets = Vec::with_capacity(documents.len() + 1);
        let mut terms = Vec::with_capacity(pairs);
        let mut groups = Vec::with_capacity(documents.len());
        offsets.push(0);
        for &document in documents {
            let row = rows.row(document).iter().map(|&term| ids[term as usize]);
            terms.extend(row.filter(|&id| id != DROPPED));
            offsets.push(terms.len());
            groups.push(ids[rows.group(document) as usize].min(nothing));
        }
        Self {
            offsets,
            terms,
            groups,
            weights,
        }
    }

    fn rows(&self) -> Rows<'_> {
        Rows {
            offsets: &self.offsets,
            terms: &self.terms,
            groups: &self.groups,
            weights: &self.weights,
        }
    }
}

/// A document in a round: how much its terms pull it to the right half, and whether it is there.
struct Placed {
    pull: f32,
    document: u32,
    right: bool,
}

/// Moves documents between the two halves of `documents` while that lowers the cost.
fn split(rows: &Rows<'_>, steps: &[f32], documents: &mut [u32]) {
    let middle = documents.len() / 2;
    let settled = documents.len() / SETTLED_SHARE;
    let mut left = rows.degrees(&documents[..middle]);
    let mut right = rows.degrees(&documents[middle..]);
    let tilt = (middle as f32).log2() - ((documents.len() - middle) as f32).log2();
    // Per term, its pull to the right on a document of the left half and on one of the right.
    let mut pulls = vec![[0f32; 2]; rows.weights.len()];
    let mut placed: Vec<Placed> = Vec::with_capacity(documents.len());
    for _ in 0..MAX_ITERATIONS {
        for (at, pull) in pulls.iter_mut().enumerate() {
            let (l, r) = (left[at] as usize, right[at] as usize);
            let on_left = if l > 0 {
                tilt + steps[r] - steps[l - 1]
            } else {
                0.0
            };
            let on_right = if r > 0 {
                tilt + steps[r - 1] - steps[l]
            } else {
                0.0
            };
            *pull = [on_left * rows.weights[at], on_right * rows.weights[at]];
        }
        let place = |(index, &document): (usize, &u32)| {
            let right = index >= middle;
            let side = usize::from(right);
            let terms = rows.row(document).iter();
            let pull = terms.map(|&term| pulls[term as usize][side]).sum::<f32>()
                + pulls[rows.group(document) as usize][side];
            Placed {
                pull,
                document,
                right,
            }
        };
        if documents.len() >= PARALLEL_MIN {
            let all = documents.par_iter().enumerate().map(place);
            all.collect_into_vec(&mut placed);
        } else {
            placed.clear();
            placed.extend(documents.iter().enumerate().map(place));
        }
        // On equal pulls a document stays where it is.
        placed.select_nth_unstable_by(middle, |a, b| {
            let pull = a.pull.total_cmp(&b.pull);
            pull.then(a.right.cmp(&b.right))
                .then(a.document.cmp(&b.document))
        });
        for (slot, placed) in documents.iter_mut().zip(&placed) {
            *slot = placed.document;
        }
        let moved = |half: &[Placed], right: bool| -> Vec<u32> {
            let moved = half.iter().filter(|placed| placed.right == right);
            moved.map(|placed| placed.document).collect()
        };
        let to_left = moved(&placed[..middle], true);
        let to_right = moved(&placed[middle..], false);
        if to_left.len() <= settled {
            break;
        }
        if to_left.len() >= PARALLEL_MIN {
            let (gone, come) = (rows.degrees(&to_right), rows.degrees(&to_left));
            for (at, (gone, come)) in gone.into_iter().zip(come).enumerate() {
                left[at] = left[at] + come - gone;
                right[at] = right[at] + gone - come;
            }
        } else {
            for &document in &to_left {
                rows.remove(document, &mut right);
                rows.add(document, &mut left);
            }
            for &document in &to_right {
                rows.remove(document, &mut left);
                rows.add(document, &mut right);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forward(rows: &[&[u32]], term_count: usize) -> ForwardIndex {
        with_words(rows, term_count, vec![1; rows.len()])
    }

    fn with_words(rows: &[&[u32]], term_count: usize, words: Vec<u32>) -> ForwardIndex {
        let mut offsets = vec![0];
        let mut terms = Vec::new();
        for row in rows {
            terms.extend_from_slice(row);
            offsets.push(terms.len());
        }
        ForwardIndex {
            offsets,
            terms,
            term_count,
            words,
        }
    }

    fn log_gaps(forward: &ForwardIndex, order: &[u32]) -> f64 {
        let mut position = vec![0u32; order.len()];
        for (at, &document) in order.iter().enumerate() {
            position[document as usize] = at as u32;
        }
        let mut lists = vec![Vec::new(); forward.term_count];
        for document in 0..order.len() as u32 {
            let document = document as usize;
            let row = forward.offsets[document]..forward.offsets[document + 1];
            for &term in &forward.terms[row] {
                lists[term as usize].push(position[document]);
            }
        }
        lists
            .iter_mut()
            .map(|list| {
                list.sort_unstable();
                list.windows(2)
                    .map(|pair| f64::from(pair[1] - pair[0]).log2())
                    .sum::<f64>()
            })
            .sum()
    }

    #[test]
    fn interleaved_clusters_come_apart_and_the_order_is_a_permutation() {
        // Two vocabularies, documents alternating between them.
        let rows: Vec<Vec<u32>> = (0..4096u32)
            .map(|d| {
                let base = (d % 2) * 64;
                (0..16).map(|t| base + (d / 2 + t * 7) % 64).collect()
            })
            .map(|mut row: Vec<u32>| {
                row.sort_unstable();
                row.dedup();
                row
            })
            .collect();
        let slices: Vec<&[u32]> = rows.iter().map(Vec::as_slice).collect();
        let forward = forward(&slices, 128);
        let ordered = order(&forward);
        let mut sorted = ordered.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..4096).collect::<Vec<_>>());
        let identity: Vec<u32> = (0..4096).collect();
        assert!(log_gaps(&forward, &ordered) < 0.9 * log_gaps(&forward, &identity));
        assert_eq!(order(&forward), ordered, "the order is deterministic");
    }

    #[test]
    fn documents_of_like_length_come_together() {
        // One vocabulary for all, about every eighth document short, at no regular distance.
        let rows: Vec<Vec<u32>> = (0..4096u32)
            .map(|d| vec![d.wrapping_mul(40_503) >> 7 & 63])
            .collect();
        let slices: Vec<&[u32]> = rows.iter().map(Vec::as_slice).collect();
        let short = |d: u32| d.wrapping_mul(2_654_435_761) >> 29 == 0;
        let words = |d: u32| if short(d) { 20 } else { 900 };
        let ordered = order(&with_words(&slices, 64, (0..4096).map(words).collect()));
        let mixed = ordered
            .chunks(128)
            .filter(|block| block.iter().any(|&d| words(d) != words(block[0])))
            .count();
        assert!(
            mixed <= 2,
            "{mixed} of 32 blocks mix short and long documents"
        );
    }

    #[test]
    fn the_thread_count_never_changes_the_order() {
        // Past `PARALLEL_MIN`, so every parallel step runs.
        let rows: Vec<Vec<u32>> = (0..40_000u32)
            .map(|d| {
                let mut row: Vec<u32> = (0..12).map(|t| (d * 7919 + t * t * 31) % 997).collect();
                row.sort_unstable();
                row.dedup();
                row
            })
            .collect();
        let slices: Vec<&[u32]> = rows.iter().map(Vec::as_slice).collect();
        let forward = with_words(
            &slices,
            997,
            (0..40_000).map(|d| 1 + d * 13 % 700).collect(),
        );
        let threads = |count| {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(count).build();
            pool.expect("thread pool").install(|| order(&forward))
        };
        let one = threads(1);
        let mut sorted = one.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..40_000).collect::<Vec<_>>());
        assert_eq!(one, threads(7));
    }

    #[test]
    fn tiny_and_termless_inputs_keep_their_order() {
        let empty: [&[u32]; 0] = [];
        assert!(order(&forward(&empty, 0)).is_empty());
        let rows: Vec<&[u32]> = vec![&[]; 100];
        assert_eq!(order(&forward(&rows, 0)), (0..100).collect::<Vec<_>>());
    }
}
