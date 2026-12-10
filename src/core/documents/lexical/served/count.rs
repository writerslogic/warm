//! The count-only filter of a conjunction's candidates through a decoded list.

use super::CHECKPOINT_BLOCK;
use crate::core::documents::lists::Cursor;

/// [`super::keep_common`] for candidates that carry no rows and record nothing: the candidates among
/// `slots[..n]` that `other` holds, kept in place. A block with many candidates is matched
/// with [`merge_hits`], which compares eight slots against eight at a time where it can.
#[inline(never)]
pub(super) fn keep_probed(
    other: &mut Cursor<'_>,
    slots: &mut [u32; CHECKPOINT_BLOCK],
    n: usize,
) -> (usize, bool) {
    let (mut i, mut k) = (0usize, 0usize);
    while i < n {
        let wanted = slots[i];
        if other.block_last() < wanted && !other.advance_block(wanted) {
            return (k, false);
        }
        let first = other.block_first();
        if first > wanted {
            while i < n && slots[i] < first {
                i += 1;
            }
            continue;
        }
        let last = other.block_last();
        let block = other.block_slots();
        let mut end = i + 1;
        while end < n && slots[end] <= last {
            end += 1;
        }
        if (end - i) * 16 < block.len() {
            let mut j = 0usize;
            for at in i..end {
                let value = slots[at];
                let mut size = block.len() - j;
                while size > 1 {
                    let half = size / 2;
                    j += half * usize::from(block[j + half] <= value);
                    size -= half;
                }
                slots[k] = value;
                k += usize::from(block[j] == value);
            }
        } else {
            let hits = merge_hits(&slots[i..end], block);
            for (at, bit) in (i..end).zip(0u32..) {
                slots[k] = slots[at];
                k += (hits >> bit) as usize & 1;
            }
        }
        i = end;
    }
    (k, true)
}

/// Bit `t` of the result is set when `block` holds `candidates[t]`. Both ascend; there are at
/// most [`CHECKPOINT_BLOCK`] of each.
#[inline(always)]
pub(super) fn merge_hits(candidates: &[u32], block: &[u32]) -> u128 {
    debug_assert!(candidates.len() <= 128 && block.len() <= 128);
    #[cfg(target_arch = "x86_64")]
    if candidates.len() >= 8 && block.len() >= 8 && is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 was detected; every load reads eight elements inside the slices.
        return unsafe { merge_hits_avx2(candidates, block) };
    }
    merge_hits_scalar(candidates, block, 0, 0, 0)
}

/// [`merge_hits`] from `candidates[at..]` and `block[from..]` on, adding to `hits`.
#[inline(never)]
pub(super) fn merge_hits_scalar(
    candidates: &[u32],
    block: &[u32],
    mut at: usize,
    mut from: usize,
    mut hits: u128,
) -> u128 {
    while at < candidates.len() && from < block.len() {
        let (value, posting) = (candidates[at], block[from]);
        hits |= u128::from(value == posting) << at;
        at += usize::from(value <= posting);
        from += usize::from(posting <= value);
    }
    hits
}

/// Eight candidates against eight postings at a time: every rotation of the postings is
/// compared with the candidates, and the side whose last element is the smaller advances (both
/// when they are equal). The candidates of the group in progress keep their matches in
/// `group` until the group is passed.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn merge_hits_avx2(candidates: &[u32], block: &[u32]) -> u128 {
    use std::arch::x86_64::*;
    let (mut at, mut from) = (0usize, 0usize);
    let (mut hits, mut group) = (0u128, 0u32);
    // SAFETY: the loop reads eight elements at `at` and at `from` only while both fit.
    unsafe {
        let rotate = _mm256_setr_epi32(1, 2, 3, 4, 5, 6, 7, 0);
        while at + 8 <= candidates.len() && from + 8 <= block.len() {
            let wanted = _mm256_loadu_si256(candidates.as_ptr().add(at).cast());
            let mut other = _mm256_loadu_si256(block.as_ptr().add(from).cast());
            let mut equal = _mm256_cmpeq_epi32(wanted, other);
            for _ in 1..8 {
                other = _mm256_permutevar8x32_epi32(other, rotate);
                equal = _mm256_or_si256(equal, _mm256_cmpeq_epi32(wanted, other));
            }
            group |= _mm256_movemask_ps(_mm256_castsi256_ps(equal)) as u32;
            let (most, top) = (candidates[at + 7], block[from + 7]);
            if most <= top {
                hits |= u128::from(group) << at;
                group = 0;
                at += 8;
            }
            if top <= most {
                from += 8;
            }
        }
    }
    // `group` is zero once every candidate has been passed.
    let partial = u128::from(group).checked_shl(at as u32).unwrap_or(0);
    merge_hits_scalar(candidates, block, at, from, hits | partial)
}

/// The slots every list holds, the lists unmoved and the first the rarest: its slots set in a
/// bitmap over its span, each following list's postings within that span kept in the bitmap
/// where they are already set, and the last list's counted. No list is merged, so the cost is
/// one decode of each and a bit test a posting, with no comparison between blocks.
#[inline(never)]
pub(super) fn bitmap_common<'a, T: super::Lead<'a>>(terms: &mut [T]) -> usize {
    let (first, last) = terms[0].lead().slot_span();
    let base = first & !63;
    let words = ((last - base) as usize >> 6) + 1;
    let mut bits = vec![0u64; words];
    terms[0].lead_mut().for_each_block(|block| {
        for &slot in block {
            let at = (slot - base) as usize;
            bits[at >> 6] |= 1 << (at & 63);
        }
    });
    let lists = terms.len();
    for (index, term) in terms.iter_mut().enumerate().skip(1) {
        let other = term.lead_mut();
        if !other.advance_block(first) {
            return 0;
        }
        let counting = index + 1 == lists;
        let mut kept = if counting {
            Vec::new()
        } else {
            vec![0u64; words]
        };
        let mut common = 0usize;
        loop {
            let block_last = other.block_last();
            for &slot in other.block_slots() {
                let at = slot.wrapping_sub(base) as usize >> 6;
                let bit = bits.get(at).map_or(0, |word| word >> (slot & 63) & 1);
                if counting {
                    common += bit as usize;
                } else if let Some(word) = kept.get_mut(at) {
                    *word |= bit << (slot & 63);
                }
            }
            if block_last >= last || !other.advance_block(block_last + 1) {
                break;
            }
        }
        if counting {
            return common;
        }
        bits = kept;
    }
    unreachable!("two or more lists")
}

/// Slots the tables hold in every list (`all`) or in any list, counted straight from the nibble
/// tables of lists long enough to have one (a nibble is nonzero exactly when its slot is in the
/// list). One bit a slot is kept in place at the low bit of its nibble, so the lists are
/// combined with one AND or OR a sixteen slots and counted with one popcount, with no packing.
/// The scan reads `slots / 2` bytes a list whatever the list holds; a tabled list holds at least
/// `slots / 32` postings (see `impact::tabled`), so decoding the rarest list and probing the
/// others costs more per list than the scan reads. `tables` must all be the same length.
#[inline(never)]
pub(super) fn tabled_count(tables: &[&[u8]], all: bool) -> usize {
    const BLOCK: usize = 256;
    const LOW: u64 = 0x1111_1111_1111_1111;
    let len = tables.iter().map(|t| t.len()).min().unwrap_or(0);
    let mut total = 0usize;
    let mut at = 0usize;
    let mut acc = [0u64; BLOCK];
    let mut cur = [0u64; BLOCK];
    while at < len {
        let end = (at + 8 * BLOCK).min(len);
        let n = (end - at).div_ceil(8);
        for (index, table) in tables.iter().enumerate() {
            let (chunks, tail) = table[at..end].as_chunks::<8>();
            let out = if index == 0 { &mut acc } else { &mut cur };
            for (o, c) in out.iter_mut().zip(chunks) {
                let w = u64::from_le_bytes(*c);
                *o = (w | w >> 1 | w >> 2 | w >> 3) & LOW;
            }
            if !tail.is_empty() {
                let mut last = [0u8; 8];
                last[..tail.len()].copy_from_slice(tail);
                let w = u64::from_le_bytes(last);
                out[chunks.len()] = (w | w >> 1 | w >> 2 | w >> 3) & LOW;
            }
            if index > 0 {
                if all {
                    for (a, c) in acc[..n].iter_mut().zip(&cur[..n]) {
                        *a &= *c;
                    }
                } else {
                    for (a, c) in acc[..n].iter_mut().zip(&cur[..n]) {
                        *a |= *c;
                    }
                }
            }
        }
        total += acc[..n]
            .iter()
            .map(|w| w.count_ones() as usize)
            .sum::<usize>();
        at = end;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_hits_agree_with_a_direct_membership_test() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || crate::core::documents::xorshift64(&mut state);
        let shapes = [
            (8, 8, 8),
            (8, 8, 16),
            (9, 8, 40),
            (8, 9, 40),
            (31, 128, 200),
            (128, 128, 128),
            (128, 128, 300),
            (100, 17, 5000),
            (17, 100, 5000),
            (7, 100, 500),
            (128, 8, 1000),
            (1, 128, 300),
        ];
        for (a, b, span) in shapes {
            for _ in 0..100 {
                let mut draw = |count: usize| {
                    let mut set = std::collections::BTreeSet::new();
                    while set.len() < count {
                        set.insert((next() % span) as u32);
                    }
                    set.into_iter().collect::<Vec<u32>>()
                };
                let (candidates, block) = (draw(a), draw(b));
                let expected = candidates
                    .iter()
                    .enumerate()
                    .filter(|(_, slot)| block.binary_search(slot).is_ok())
                    .fold(0u128, |bits, (t, _)| bits | 1u128 << t);
                assert_eq!(merge_hits(&candidates, &block), expected);
                assert_eq!(merge_hits_scalar(&candidates, &block, 0, 0, 0), expected);
            }
        }
    }
}
