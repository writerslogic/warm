//! The conjunction filter's merge of a block of candidates with a block of postings.

use super::CHECKPOINT_BLOCK;

/// Keeps the candidates `slots[from..end]` (ascending) that a posting of `block` (ascending)
/// holds: for the m-th kept one, in order, `slots[k + m]` is its slot, `matched[k + m]` its
/// index in `block` and `source[k + m]` its index in `slots`. Returns the new `k`. Entries of
/// `slots`, `matched` and `source` past the returned `k` are unspecified.
#[inline]
pub(super) fn merge_block(
    slots: &mut [u32; CHECKPOINT_BLOCK],
    from: usize,
    end: usize,
    block: &[u32],
    matched: &mut [u8; CHECKPOINT_BLOCK],
    source: &mut [u8; CHECKPOINT_BLOCK],
    k: usize,
) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        // The feature check reads the standard library's cached CPU flags, which hold no query
        // state. The padding below is `u32::MAX`, so a real slot must be below it.
        if std::is_x86_feature_detected!("avx2")
            && block.len() <= CHECKPOINT_BLOCK
            && block.last().is_none_or(|&last| last != u32::MAX)
            && slots[end - 1] != u32::MAX
        {
            // SAFETY: AVX2 support was just verified at runtime.
            return unsafe { merge_block_avx2(slots, from, end, block, matched, source, k) };
        }
    }
    merge_block_scalar(slots, from, end, block, matched, source, k)
}

/// A branch-free merge, each step advancing whichever side is behind.
#[inline]
fn merge_block_scalar(
    slots: &mut [u32; CHECKPOINT_BLOCK],
    from: usize,
    end: usize,
    block: &[u32],
    matched: &mut [u8; CHECKPOINT_BLOCK],
    source: &mut [u8; CHECKPOINT_BLOCK],
    mut k: usize,
) -> usize {
    let (mut j, mut at) = (0usize, from);
    while at < end && j < block.len() {
        let (value, posting) = (slots[at], block[j]);
        slots[k] = value;
        matched[k] = j as u8;
        source[k] = at as u8;
        k += usize::from(value == posting);
        at += usize::from(value <= posting);
        j += usize::from(posting <= value);
    }
    k
}

/// Eight candidates against eight postings at a time: each of the eight rotations of the
/// postings is compared with the candidates, so every pair is tested, and the side whose last
/// value is smaller moves on. Each candidate matches at most one posting, as both sides are
/// strictly ascending, so a candidate's posting index is the OR of the rotations' hits.
///
/// # Safety
/// The CPU must support AVX2. Every vector access is a load or store of a whole `[u32; 8]`
/// within the padded local arrays, which hold `CHECKPOINT_BLOCK` values and one more vector.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn merge_block_avx2(
    slots: &mut [u32; CHECKPOINT_BLOCK],
    from: usize,
    end: usize,
    block: &[u32],
    matched: &mut [u8; CHECKPOINT_BLOCK],
    source: &mut [u8; CHECKPOINT_BLOCK],
    mut k: usize,
) -> usize {
    use std::arch::x86_64::*;
    const PAD: usize = CHECKPOINT_BLOCK + 8;
    // Padding with `u32::MAX` keeps the last chunk's last value the largest, so the loop
    // ends with every real candidate considered; padded lanes are masked out when kept.
    let mut candidates = [u32::MAX; PAD];
    let mut postings = [u32::MAX; PAD];
    let na = end - from;
    candidates[..na].copy_from_slice(&slots[from..end]);
    postings[..block.len()].copy_from_slice(block);
    let (padded_a, padded_b) = (na.next_multiple_of(8), block.len().next_multiple_of(8));
    let rotation = |r: i32| {
        _mm256_add_epi32(
            _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7),
            _mm256_set1_epi32(r),
        )
    };
    let mut turns = [_mm256_setzero_si256(); 8];
    for (r, turn) in turns.iter_mut().enumerate() {
        *turn = _mm256_and_si256(rotation(r as i32), _mm256_set1_epi32(7));
    }
    let (mut ia, mut jb) = (0usize, 0usize);
    let mut found = _mm256_setzero_si256();
    let mut seen = 0u32;
    while ia < padded_a && jb < padded_b {
        let a = _mm256_loadu_si256(candidates.as_ptr().add(ia).cast());
        let b = _mm256_loadu_si256(postings.as_ptr().add(jb).cast());
        let mut hit = _mm256_setzero_si256();
        let mut relative = _mm256_setzero_si256();
        for turn in turns {
            let equal = _mm256_cmpeq_epi32(a, _mm256_permutevar8x32_epi32(b, turn));
            hit = _mm256_or_si256(hit, equal);
            relative = _mm256_or_si256(relative, _mm256_and_si256(equal, turn));
        }
        seen |= _mm256_movemask_ps(_mm256_castsi256_ps(hit)) as u32;
        found = _mm256_add_epi32(
            found,
            _mm256_add_epi32(
                relative,
                _mm256_and_si256(hit, _mm256_set1_epi32(jb as i32)),
            ),
        );
        let (a_last, b_last) = (candidates[ia + 7], postings[jb + 7]);
        if a_last <= b_last {
            k = emit(
                slots,
                matched,
                source,
                k,
                from,
                ia,
                na,
                seen,
                found,
                block.len(),
                &candidates,
            );
            ia += 8;
            seen = 0;
            found = _mm256_setzero_si256();
        }
        if b_last <= a_last {
            jb += 8;
        }
    }
    if ia < padded_a && seen != 0 {
        k = emit(
            slots,
            matched,
            source,
            k,
            from,
            ia,
            na,
            seen,
            found,
            block.len(),
            &candidates,
        );
    }
    k
}

/// Appends the kept candidates of the chunk at `ia`: the lanes of `seen` that hold a real
/// candidate and a real posting.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn emit(
    slots: &mut [u32; CHECKPOINT_BLOCK],
    matched: &mut [u8; CHECKPOINT_BLOCK],
    source: &mut [u8; CHECKPOINT_BLOCK],
    mut k: usize,
    from: usize,
    ia: usize,
    na: usize,
    seen: u32,
    found: std::arch::x86_64::__m256i,
    postings: usize,
    candidates: &[u32],
) -> usize {
    let mut index = [0i32; 8];
    std::arch::x86_64::_mm256_storeu_si256(index.as_mut_ptr().cast(), found);
    let real = (na - ia).min(8);
    let mut lanes = seen & ((1u32 << real) - 1);
    while lanes != 0 {
        let lane = lanes.trailing_zeros() as usize;
        lanes &= lanes - 1;
        let j = index[lane] as usize;
        if j < postings {
            slots[k] = candidates[ia + lane];
            matched[k] = j as u8;
            source[k] = (from + ia + lane) as u8;
            k += 1;
        }
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    fn ascending(state: &mut u64, len: usize, span: u64) -> Vec<u32> {
        let mut values: Vec<u32> = (0..len).map(|_| (xorshift(state) % span) as u32).collect();
        values.sort_unstable();
        values.dedup();
        values
    }

    /// The vector merge keeps the same candidates, with the same posting and source indices
    /// and the same order, as the scalar merge, at every size and overlap.
    #[test]
    fn vector_merge_matches_the_scalar_merge() {
        let mut state = 0x2545_F491_4F6C_DD1D;
        for round in 0..3000 {
            let span = [140u64, 300, 1000, 100_000][round % 4];
            let len = (xorshift(&mut state) % 129) as usize;
            let candidates = ascending(&mut state, len, span);
            let len = (xorshift(&mut state) % 129) as usize;
            let block = ascending(&mut state, len, span);
            if candidates.is_empty() {
                continue;
            }
            let from = (xorshift(&mut state) % 3) as usize;
            let mut a = [0u32; CHECKPOINT_BLOCK];
            let take = candidates.len().min(CHECKPOINT_BLOCK - from);
            a[from..from + take].copy_from_slice(&candidates[..take]);
            let end = from + take;
            let mut b = a;
            let k0 = (xorshift(&mut state) % 2) as usize * from;
            let (mut ma, mut sa) = ([0u8; CHECKPOINT_BLOCK], [0u8; CHECKPOINT_BLOCK]);
            let (mut mb, mut sb) = ([0u8; CHECKPOINT_BLOCK], [0u8; CHECKPOINT_BLOCK]);
            let ka = merge_block_scalar(&mut a, from, end, &block, &mut ma, &mut sa, k0);
            let kb = merge_block(&mut b, from, end, &block, &mut mb, &mut sb, k0);
            assert_eq!(ka, kb, "round {round}");
            assert_eq!(a[k0..ka], b[k0..kb], "round {round}");
            assert_eq!(ma[k0..ka], mb[k0..kb], "round {round}");
            assert_eq!(sa[k0..ka], sb[k0..kb], "round {round}");
        }
    }
}
