// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Shared workload and scanners for the erase, crash and disk-fault tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use writerslogic_warm::core::memory_api::*;
use writerslogic_warm::WarmCore;

pub const DIM: u32 = 4096;

/// A store below a directory of this name is encrypted under its master key, in the child and the parent alike.
pub const ENCRYPTED: &str = "encrypted";

pub fn open(path: &Path) -> anyhow::Result<Memory> {
    let mut config = writerslogic_warm::core::WarmConfig::unencrypted();
    if path.components().any(|part| part.as_os_str() == ENCRYPTED) {
        config.security.plaintext = false;
    }
    let core = Arc::new(WarmCore::new(
        DIM,
        Some(path.display().to_string()),
        Some(config),
    )?);
    Ok(Memory::new(core).with_clock(Arc::new(ManualClock::new(1))))
}

/// The default forget defers its scrub; the tests that assert erasure on return ask for it.
pub fn sync_purge() -> ForgetOptions {
    ForgetOptions {
        synchronous: true,
        ..ForgetOptions::default()
    }
}

pub fn files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out.sort();
    out
}

/// Allocated-by-length bytes of every file under `dir`, for failure messages.
pub fn tree_bytes(dir: &Path) -> u64 {
    files(dir)
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .map(|meta| meta.len())
        .sum()
}

/// Files under `dir` containing the first ten bytes of `needle` (a dictionary or delta list
/// that stored a term or its prefix in the clear would match the fragment too).
pub fn leaks(dir: &Path, needle: &str) -> Vec<String> {
    let fragment = &needle.as_bytes()[..needle.len().min(10)];
    files(dir)
        .into_iter()
        .filter(|path| {
            std::fs::read(path)
                .map(|bytes| bytes.windows(fragment.len()).any(|w| w == fragment))
                .unwrap_or(false)
        })
        .map(|path| path.display().to_string())
        .collect()
}

fn mix(i: u64) -> u64 {
    let mut z = i.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A letters-only token unique to document `i`: it survives tokenisation and stemming, so a
/// recall for it finds exactly that document.
pub fn token(i: usize) -> String {
    let mut z = mix(i as u64 + 1);
    let mut word = String::from("zq");
    for _ in 0..12 {
        word.push((b'a' + (z % 26) as u8) as char);
        z /= 26;
        if z == 0 {
            z = mix(i as u64 + 77);
        }
    }
    word
}

pub fn text(i: usize) -> String {
    format!("note about {} and basalt gabbro schist", token(i))
}

pub fn id(i: usize) -> String {
    format!("doc{i}")
}

#[derive(Clone, Copy, Debug)]
pub enum Op {
    Remember(usize),
    Forget(usize),
    Compact,
}

/// Remember `n` documents; every third remember is followed by a forget of the document two
/// back, and a compaction runs after the fifth.
pub fn plan(n: usize) -> Vec<Op> {
    let mut ops = Vec::new();
    for i in 0..n {
        ops.push(Op::Remember(i));
        if i == 4 {
            ops.push(Op::Compact);
        }
        if i % 3 == 2 {
            ops.push(Op::Forget(i - 2));
        }
    }
    ops
}

pub fn apply(memory: &Memory, op: Op) -> anyhow::Result<()> {
    match op {
        Op::Remember(i) => {
            memory.remember(RememberInput {
                id: Some(id(i)),
                text: text(i),
                ..RememberInput::default()
            })?;
        }
        Op::Forget(i) => {
            let report = memory.forget(&ForgetScope::Ids { ids: vec![id(i)] }, &sync_purge())?;
            anyhow::ensure!(report.purged, "forget did not purge");
        }
        Op::Compact => memory.core().compact()?,
    }
    Ok(())
}

/// Verifies a reopened store against what was acknowledged. `acked` ops returned `Ok`;
/// `doubtful` ops started and did not return `Ok` (they may or may not have taken effect,
/// but never partially).
pub fn check_reopened(dir: &Path, acked: &[Op], doubtful: &[Op], context: &str) {
    let memory = open(dir).unwrap_or_else(|e| {
        panic!(
            "{context}: reopen failed: {e:#}; store {} bytes in {} files, work tree {} bytes",
            tree_bytes(dir),
            files(dir).len(),
            dir.parent().map_or(0, tree_bytes)
        )
    });
    let mut present = std::collections::BTreeMap::new();
    let mut gone = std::collections::BTreeSet::new();
    for op in acked {
        match *op {
            Op::Remember(i) => {
                present.insert(i, true);
                gone.remove(&i);
            }
            Op::Forget(i) => {
                present.remove(&i);
                gone.insert(i);
            }
            Op::Compact => {}
        }
    }
    let maybe: std::collections::BTreeSet<usize> = doubtful
        .iter()
        .filter_map(|op| match *op {
            Op::Remember(i) | Op::Forget(i) => Some(i),
            Op::Compact => None,
        })
        .collect();
    for &i in present.keys() {
        if maybe.contains(&i) {
            continue;
        }
        let fact = memory
            .get(&id(i))
            .unwrap()
            .unwrap_or_else(|| panic!("{context}: acknowledged {} is missing", id(i)));
        assert_eq!(fact.text.as_deref(), Some(text(i).as_str()), "{context}");
    }
    for &i in &gone {
        if maybe.contains(&i) {
            continue;
        }
        assert!(
            memory.get(&id(i)).unwrap().is_none(),
            "{context}: forgotten {} came back",
            id(i)
        );
    }
    // No partial state: every document the store holds is whole and found by its own token,
    // and the doubtful ones are either absent or complete.
    let mut every = maybe.clone();
    every.extend(present.keys().copied());
    for i in every {
        if let Some(fact) = memory.get(&id(i)).unwrap() {
            assert_eq!(
                fact.text.as_deref(),
                Some(text(i).as_str()),
                "{context}: partial {}",
                id(i)
            );
            let found = memory
                .recall(&token(i), &RecallOptions::default())
                .unwrap()
                .into_iter()
                .any(|hit| hit.id == id(i));
            assert!(found, "{context}: {} is stored but not searchable", id(i));
        }
    }
    // Deleted text is in no file once the store is open: either the delete never committed
    // (the document is still here) or it is erased.
    for &i in &gone {
        if memory.get(&id(i)).unwrap().is_none() {
            let found = leaks(dir, &token(i));
            assert!(
                found.is_empty(),
                "{context}: {} text remains in {found:?}",
                id(i)
            );
        }
    }
    for i in maybe {
        if memory.get(&id(i)).unwrap().is_none() && !present.contains_key(&i) {
            // A forget that committed but was not acknowledged also erases on reopen.
            let found = leaks(dir, &token(i));
            if gone.contains(&i)
                || doubtful
                    .iter()
                    .any(|op| matches!(op, Op::Forget(j) if *j == i))
            {
                assert!(
                    found.is_empty(),
                    "{context}: {} text remains in {found:?}",
                    id(i)
                );
            }
        }
    }
}

/// Two batches appended to one session, a forget from its middle, a compaction, a second
/// session and another forget. Turn `i` holds `text(i)` under `id(i)`.
pub const TURN_STEPS: usize = 6;
const TURN_BATCHES: [(usize, &str, u32, [usize; 3]); 3] = [
    (0, "talk-a", 0, [10, 11, 12]),
    (1, "talk-a", 3, [13, 14, 15]),
    (4, "talk-b", 0, [16, 17, 18]),
];
const TURN_FORGETS: [(usize, usize); 2] = [(2, 11), (5, 14)];

pub fn apply_turn_step(memory: &Memory, step: usize) -> anyhow::Result<()> {
    for (at, session, start, turns) in TURN_BATCHES {
        if at == step {
            memory.remember_conversation(TurnBatch {
                session_id: session.into(),
                start_position: Some(start),
                turns: turns
                    .iter()
                    .map(|&i| TurnItem {
                        role: TurnRole::User,
                        text: text(i),
                        id: Some(id(i)),
                        ..TurnItem::default()
                    })
                    .collect(),
            })?;
        }
    }
    for (at, i) in TURN_FORGETS {
        if at == step {
            apply(memory, Op::Forget(i))?;
        }
    }
    if step == 3 {
        apply(memory, Op::Compact)?;
    }
    Ok(())
}

/// A reopened store holds every acknowledged batch, each batch whole or absent, links that
/// match the surviving positions, and no text of a forgotten turn.
pub fn check_turns(dir: &Path, acked: &[usize], doubtful: &[usize], context: &str) {
    let memory = open(dir).unwrap_or_else(|e| panic!("{context}: reopen failed: {e:#}"));
    let done = |step: usize| acked.contains(&step);
    let tried = |step: usize| done(step) || doubtful.contains(&step);
    for (at, session, start, turns) in TURN_BATCHES {
        let mut forgettable = 0;
        let mut present = 0;
        for (offset, &i) in turns.iter().enumerate() {
            let forget = TURN_FORGETS.iter().find(|(_, t)| *t == i).map(|f| f.0);
            let record = memory.get(&id(i)).unwrap();
            if forget.is_some_and(tried) {
                forgettable += 1;
            } else if record.is_some() {
                present += 1;
            }
            if forget.is_some_and(done) {
                assert!(record.is_none(), "{context}: forgotten {} came back", id(i));
            }
            let Some(record) = record else {
                if forget.is_some_and(tried) {
                    let found = leaks(dir, &token(i));
                    assert!(found.is_empty(), "{context}: {} in {found:?}", id(i));
                }
                continue;
            };
            assert_eq!(record.text.as_deref(), Some(text(i).as_str()), "{context}");
            let turn = record.turn.expect("a turn");
            assert_eq!(
                (turn.session_id.as_str(), turn.position),
                (session, start + offset as u32),
                "{context}"
            );
        }
        let whole = turns.len() - forgettable;
        assert!(
            present == whole || (!done(at) && present == 0),
            "{context}: batch at step {at} is partial ({present}/{whole})"
        );
        if !tried(at) {
            assert_eq!(present, 0, "{context}: batch at step {at} never ran");
        }
    }
    for session in ["talk-a", "talk-b"] {
        let mut turns: Vec<(u32, String, TurnView)> = (10..19)
            .filter_map(|i| memory.get(&id(i)).unwrap().map(|r| (i, r)))
            .filter_map(|(i, r)| r.turn.map(|t| (t.position, id(i), t)))
            .filter(|(_, _, t)| t.session_id == session)
            .collect();
        turns.sort_by_key(|(position, _, _)| *position);
        for (n, (_, _, turn)) in turns.iter().enumerate() {
            let previous = n.checked_sub(1).map(|p| turns[p].1.clone());
            let next = turns.get(n + 1).map(|t| t.1.clone());
            assert_eq!(
                (&turn.previous_id, &turn.next_id),
                (&previous, &next),
                "{context}: links of {session}"
            );
        }
    }
}
