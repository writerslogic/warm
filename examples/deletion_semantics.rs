// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! What a delete leaves behind: in the store directory (1), in facts derived from the deleted
//! one (2), in a store written with `store_text: false` (3) and in a raw filesystem image (raw).
//!
//! `cargo run --release --example deletion_semantics -- <1|2|3|all>`
//! `cargo run --release --example deletion_semantics -- raw <mount> [logical|compacted|purged]`
//! writes one store, or all three, for `scripts/deletion-semantics-raw-image.sh` to scan for.
//!
//! Each experiment builds a fresh plaintext store in a new temporary directory and prints what
//! it observed. Nothing here asserts: the output is the result. Everything but the timings and
//! the `gen-*` directory names is the same on every run. The recorded output is explained in
//! `docs/reference/deletion-semantics.md`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use writerslogic_warm::core::memory_api::*;
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{DocumentInput, SearchOptions, WarmCore};

const DIM: u32 = 4096;

fn core(path: &Path) -> anyhow::Result<Arc<WarmCore>> {
    Ok(Arc::new(WarmCore::new(
        DIM,
        Some(path.display().to_string()),
        Some(WarmConfig::unencrypted()),
    )?))
}

fn files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out)
            } else {
                out.push(path)
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out.sort();
    out
}

/// Bytes dropped from the front of a marker before scanning for it. Term dictionaries are
/// front-coded: a term is stored without the bytes it shares with the term sorted before it, so
/// a scan for the whole marker can miss a copy. The markers share at most `zqraw` with another
/// term of their store.
const SHARED: usize = 5;

/// Files under `dir` that hold `marker`, whole or front-coded.
fn scan_marker(dir: &Path, marker: &str) -> Vec<String> {
    scan(dir, &marker[SHARED..])
}

/// Files under `dir` whose raw bytes contain `needle`, relative to `dir`.
fn scan(dir: &Path, needle: &str) -> Vec<String> {
    let n = needle.as_bytes();
    files(dir)
        .into_iter()
        .filter(|p| {
            std::fs::read(p)
                .map(|b| b.windows(n.len()).any(|w| w == n))
                .unwrap_or(false)
        })
        .map(|p| p.strip_prefix(dir).unwrap().display().to_string())
        .collect()
}

fn open(path: &Path) -> anyhow::Result<Memory> {
    Ok(Memory::new(core(path)?).with_clock(Arc::new(ManualClock::new(1))))
}

fn size(dir: &Path) -> u64 {
    files(dir)
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

fn fresh(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("warm-exp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn filler(i: usize) -> String {
    const W: [&str; 12] = [
        "invoice", "meeting", "deploy", "review", "budget", "roadmap", "ticket", "sprint",
        "release", "backlog", "customer", "vendor",
    ];
    format!(
        "note {i}: the {} {} moved to week {} after the {} {}",
        W[i % 12],
        W[(i * 7 + 3) % 12],
        i % 52,
        W[(i * 5 + 1) % 12],
        W[(i * 11 + 2) % 12]
    )
}

fn ids(list: &[&str]) -> ForgetScope {
    ForgetScope::Ids {
        ids: list.iter().map(|s| s.to_string()).collect(),
    }
}

fn recall_ids(memory: &Memory, query: &str, history: HistoryMode) -> Vec<String> {
    memory
        .recall(
            query,
            &RecallOptions {
                history: Some(history),
                ..RecallOptions::default()
            },
        )
        .unwrap()
        .into_iter()
        .map(|r| format!("{}[{:?}]", r.id, r.status))
        .collect()
}

// ---------------------------------------------------------------------------------------
// Experiment 1: what each kind of delete leaves on disk.
// ---------------------------------------------------------------------------------------
fn exp1() -> anyhow::Result<()> {
    const MARK: &str = "zqxkorvanthelmudrin"; // letters only: survives tokenisation
    println!("== EXPERIMENT 1: what a delete leaves in the store directory ==");
    println!("marker token: {MARK}; 200 filler facts + 1 marked fact per store\n");

    let seed = |dir: &Path| -> anyhow::Result<Memory> {
        let memory = open(dir)?;
        for i in 0..200 {
            memory.remember(RememberInput {
                id: Some(format!("f{i}")),
                text: filler(i),
                ..Default::default()
            })?;
        }
        memory.remember(RememberInput {
            id: Some("secret".into()),
            text: format!("the recovery phrase for the vault is {MARK}"),
            ..Default::default()
        })?;
        Ok(memory)
    };

    // A. logical delete, then ordinary compaction, then scrubbing compaction.
    let dir = fresh("e1a");
    let memory = seed(&dir)?;
    println!("[A] logical delete (purge: false)");
    println!(
        "  after remember      : recall={:?}",
        recall_ids(&memory, MARK, HistoryMode::All)
    );
    println!(
        "                        files with marker={:?}",
        scan_marker(&dir, MARK)
    );
    let report = memory.forget(
        &ids(&["secret"]),
        &ForgetOptions {
            purge: false,
            ..Default::default()
        },
    )?;
    println!(
        "  forget report       : forgotten={:?} purged={}",
        report.forgotten, report.purged
    );
    println!(
        "  after logical forget: recall={:?}",
        recall_ids(&memory, MARK, HistoryMode::All)
    );
    println!(
        "                        get={:?}",
        memory.get("secret")?.map(|f| f.id)
    );
    println!(
        "                        files with marker={:?}",
        scan_marker(&dir, MARK)
    );
    drop(memory);
    let memory = open(&dir)?;
    println!(
        "  after close + reopen: files with marker={:?}",
        scan_marker(&dir, MARK)
    );
    memory.core().compact()?;
    println!(
        "  after compact()     : files with marker={:?}",
        scan_marker(&dir, MARK)
    );
    memory.core().compact_scrubbing()?;
    println!(
        "  after compact_scrubbing(): files with marker={:?}",
        scan_marker(&dir, MARK)
    );
    println!(
        "  survivors intact    : fact count via recall of 'roadmap' = {}",
        recall_ids(&memory, "roadmap", HistoryMode::All).len()
    );
    drop(memory);
    std::fs::remove_dir_all(&dir)?;

    // B. default forget: purge recorded, scrub deferred.
    let dir = fresh("e1b");
    let memory = seed(&dir)?;
    println!("\n[B] default forget (purge: true, synchronous: false)");
    let report = memory.forget(&ids(&["secret"]), &ForgetOptions::default())?;
    println!(
        "  forget report       : forgotten={:?} purged={}",
        report.forgotten, report.purged
    );
    println!(
        "  on return           : recall={:?}",
        recall_ids(&memory, MARK, HistoryMode::All)
    );
    println!(
        "                        files with marker={:?}",
        scan_marker(&dir, MARK)
    );
    // A copy taken now is what a backup or a snapshot taken in this window would hold.
    let copy = fresh("e1b-copy");
    copy_dir(&dir, &copy)?;
    drop(memory);
    let memory = open(&dir)?;
    println!(
        "  after close + reopen: files with marker={:?}",
        scan_marker(&dir, MARK)
    );
    println!(
        "  copy taken before reopen (a backup in that window): files with marker={:?}",
        scan_marker(&copy, MARK)
    );
    drop(memory);
    std::fs::remove_dir_all(&dir)?;
    std::fs::remove_dir_all(&copy)?;

    // C. synchronous purge.
    let dir = fresh("e1c");
    let memory = seed(&dir)?;
    println!("\n[C] synchronous purge (purge: true, synchronous: true)");
    let before = size(&dir);
    let t = std::time::Instant::now();
    let report = memory.forget(
        &ids(&["secret"]),
        &ForgetOptions {
            synchronous: true,
            ..Default::default()
        },
    )?;
    let took = t.elapsed();
    println!(
        "  forget report       : forgotten={:?} purged={}",
        report.forgotten, report.purged
    );
    println!(
        "  on return           : files with marker={:?}",
        scan_marker(&dir, MARK)
    );
    println!(
        "  cost                : {:.1} ms for a {} byte store ({} files)",
        took.as_secs_f64() * 1e3,
        before,
        files(&dir).len()
    );
    drop(memory);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Experiment 2: derived facts and the source they came from.
// ---------------------------------------------------------------------------------------
fn exp2() -> anyhow::Result<()> {
    const MARK: &str = "zqbrenlowickharth";
    println!("\n== EXPERIMENT 2: a derived fact and the deletion of its source ==");
    let source =
        format!("call transcript: customer said the gate code is {MARK} and asked for a refund");
    let derived = format!("summary: gate code {MARK}; refund requested");
    let unlinked = format!("profile note: uses gate code {MARK}");

    let seed = |dir: &Path, link: bool| -> anyhow::Result<Memory> {
        let memory = open(dir)?;
        for i in 0..50 {
            memory.remember(RememberInput {
                id: Some(format!("f{i}")),
                text: filler(i),
                ..Default::default()
            })?;
        }
        memory.remember(RememberInput {
            id: Some("source".into()),
            text: source.clone(),
            subject: Some("customer-17/calls".into()),
            ..Default::default()
        })?;
        memory.remember(RememberInput {
            id: Some("summary".into()),
            text: derived.clone(),
            subject: Some("customer-17/calls".into()),
            supersedes: link.then(|| vec!["source".into()]),
            ..Default::default()
        })?;
        memory.remember(RememberInput {
            id: Some("profile".into()),
            text: unlinked.clone(),
            subject: Some("customer-17/profile".into()),
            ..Default::default()
        })?;
        Ok(memory)
    };
    let sync = ForgetOptions {
        synchronous: true,
        ..Default::default()
    };

    // A. forget the source by id; the summary supersedes it (a recorded link).
    let dir = fresh("e2a");
    let memory = seed(&dir, true)?;
    println!("[A] forget the source by id; summary is linked to it by supersession");
    println!(
        "  before : recall(all)={:?}",
        recall_ids(&memory, MARK, HistoryMode::All)
    );
    let report = memory.forget(&ids(&["source"]), &sync)?;
    println!(
        "  report : forgotten={:?} purged={}",
        report.forgotten, report.purged
    );
    println!(
        "  after  : recall(all)={:?}",
        recall_ids(&memory, MARK, HistoryMode::All)
    );
    println!("           files with marker={:?}", scan_marker(&dir, MARK));
    drop(memory);
    std::fs::remove_dir_all(&dir)?;

    // B. forget the newest version; the predecessor becomes current again.
    let dir = fresh("e2b");
    let memory = seed(&dir, true)?;
    println!("\n[B] forget the newest version (the summary) by id");
    println!(
        "  before : recall(current)={:?}",
        recall_ids(&memory, MARK, HistoryMode::Current)
    );
    let report = memory.forget(&ids(&["summary"]), &sync)?;
    println!("  report : forgotten={:?}", report.forgotten);
    println!(
        "  after  : recall(current)={:?}",
        recall_ids(&memory, MARK, HistoryMode::Current)
    );
    drop(memory);
    std::fs::remove_dir_all(&dir)?;

    // C. include_chain removes linked versions; the unlinked note is outside the chain.
    let dir = fresh("e2c");
    let memory = seed(&dir, true)?;
    println!("\n[C] forget the source with include_chain: true");
    let report = memory.forget(
        &ids(&["source"]),
        &ForgetOptions {
            include_chain: true,
            synchronous: true,
            ..Default::default()
        },
    )?;
    println!("  report : forgotten={:?}", report.forgotten);
    println!(
        "  after  : recall(all)={:?}",
        recall_ids(&memory, MARK, HistoryMode::All)
    );
    println!("           files with marker={:?}", scan_marker(&dir, MARK));
    drop(memory);
    std::fs::remove_dir_all(&dir)?;

    // D. forget by subject.
    let dir = fresh("e2d");
    let memory = seed(&dir, false)?;
    println!("\n[D] forget everything under subject 'customer-17/calls' (no supersession links)");
    let report = memory.forget(
        &ForgetScope::Subject {
            subject: "customer-17/calls".into(),
        },
        &sync,
    )?;
    println!("  report : forgotten={:?}", report.forgotten);
    println!(
        "  after  : recall(all)={:?}",
        recall_ids(&memory, MARK, HistoryMode::All)
    );
    println!("           files with marker={:?}", scan_marker(&dir, MARK));
    drop(memory);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Experiment 3: membership and value recovery against a store with storeText: false.
// ---------------------------------------------------------------------------------------
fn exp3() -> anyhow::Result<()> {
    println!("\n== EXPERIMENT 3: a store written with storeText: false ==");
    // 1000 candidate surnames; the secret is one of them. Deterministic generator.
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    const ON: [&str; 20] = [
        "br", "k", "st", "m", "v", "th", "d", "gr", "l", "p", "sh", "t", "n", "cl", "h", "w", "r",
        "f", "j", "z",
    ];
    const NU: [&str; 10] = ["a", "e", "i", "o", "u", "ae", "ou", "ei", "ia", "oa"];
    let mut names = std::collections::BTreeSet::new();
    while names.len() < 1000 {
        let mut s = String::new();
        for _ in 0..3 {
            s.push_str(ON[(next() % 20) as usize]);
            s.push_str(NU[(next() % 10) as usize]);
        }
        s.push('x'); // keeps the stemmer from folding two candidates together
        names.insert(s);
    }
    let names: Vec<String> = names.into_iter().collect();
    let surname = names[613].clone();
    let pin = "7394";

    let dir = fresh("e3");
    let warm = core(&dir)?;
    let doc = |id: String, text: String| DocumentInput {
        id,
        text,
        source_uri: None,
        version: None,
        metadata: None,
        chunk_words: None,
        overlap_words: None,
        store_text: Some(false),
        embeddings: None,
        title_weight: None,
    };
    let mut docs: Vec<DocumentInput> = (0..500).map(|i| doc(format!("d{i}"), filler(i))).collect();
    docs.push(doc(
        "target".into(),
        format!("patient {surname} was admitted on tuesday and the door code is {pin}"),
    ));
    warm.memorize_documents(docs)?;
    drop(warm);

    // The attacker holds a copy of the directory and nothing else.
    let copy = fresh("e3-copy");
    copy_dir(&dir, &copy)?;
    let warm = core(&copy)?;
    println!("store: 501 documents, all written with store_text: false; attacker opens a copy");

    let hits = warm.search_documents("patient admitted tuesday", &SearchOptions::default())?;
    println!(
        "[A] text returned by search for the target: {:?} (id {:?})",
        hits.first().and_then(|h| h.text.clone()),
        hits.first().map(|h| h.document_id.clone())
    );
    println!(
        "    raw scan of the copy: files containing the surname = {:?}",
        scan(&copy, &surname)
    );
    println!(
        "    raw scan of the copy: files containing 'admitted'  = {:?}",
        scan(&copy, "admitted")
    );
    println!(
        "    raw scan of the copy: files containing 'admit'     = {:?}",
        scan(&copy, "admit")
    );
    for w in [
        "patient", "tuesday", "door", "code", pin, "roadmap", "invoic", "invoice",
    ] {
        println!(
            "    raw scan of the copy: files containing {w:?} = {:?}",
            scan(&copy, w)
        );
    }
    // The journal's term dictionary is front-coded: these are the same terms without the bytes
    // each shares with the term sorted before it.
    for (term, stored) in [
        ("tuesday", "uesday"),
        ("door", "oor"),
        ("roadmap", "oadmap"),
        (surname.as_str(), &surname[1..]),
    ] {
        println!(
            "    raw scan of the copy: files containing {stored:?} (the stored suffix of {term:?}) = {:?}",
            scan(&copy, stored)
        );
    }
    println!(
        "    store size {} bytes in {} files",
        size(&copy),
        files(&copy).len()
    );

    // B. dictionary attack on the surname: 1000 candidates, one query each.
    let only_target = SearchOptions::default(); // whole store: the attacker needs no id
    let t = std::time::Instant::now();
    let mut matched = Vec::new();
    let mut where_found = String::new();
    for name in &names {
        let hits = warm.search_documents(name, &only_target)?;
        if let Some(h) = hits.iter().find(|h| h.lexical_score > 0.0) {
            matched.push(name.clone());
            where_found = h.document_id.clone();
        }
    }
    println!("[B] surname dictionary attack: {} candidates, {} matched, recovered={:?} in document {:?}, correct={}, {:.0} ms",
        names.len(), matched.len(), matched, where_found, matched == vec![surname.clone()], t.elapsed().as_secs_f64() * 1e3);

    // C. brute force the 4-digit code: 10,000 candidates.
    let t = std::time::Instant::now();
    let mut matched = Vec::new();
    for code in 0..10_000 {
        let candidate = format!("{code:04}");
        let hits = warm.search_documents(&candidate, &only_target)?;
        if hits.iter().any(|h| h.lexical_score > 0.0) {
            matched.push(candidate);
        }
    }
    println!("[C] 4-digit code brute force: 10000 candidates, {} matched, recovered={:?}, correct={}, {:.0} ms",
        matched.len(), matched, matched == vec![pin.to_string()], t.elapsed().as_secs_f64() * 1e3);

    // D. sentence-level membership: the true sentence against 200 decoys of the same template.
    let score = |text: &str| -> f64 {
        warm.search_documents(text, &only_target)
            .unwrap()
            .first()
            .map(|h| h.lexical_score)
            .unwrap_or(0.0)
    };
    let truth = score(&format!(
        "patient {surname} was admitted on tuesday and the door code is {pin}"
    ));
    const DAYS: [&str; 6] = [
        "monday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    let mut best_decoy = 0.0f64;
    for i in 0..200 {
        let decoy = format!(
            "patient {} was admitted on {} and the door code is {:04}",
            names[(i * 5 + 1) % 1000],
            DAYS[i % 6],
            (i * 37 + 11) % 10_000
        );
        best_decoy = best_decoy.max(score(&decoy));
    }
    println!("[D] sentence membership: true sentence lexical score={truth:.3}; best of 200 same-template decoys={best_decoy:.3}");
    drop(warm);
    std::fs::remove_dir_all(&dir)?;
    std::fs::remove_dir_all(&copy)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Experiment 4: writes one store, or all three, under a mounted filesystem; the caller
// unmounts and scans the raw image. A store written later can reuse the blocks an earlier one
// freed, so what a delete leaves is only visible with one store per image.
// ---------------------------------------------------------------------------------------
fn exp4(mount: &Path, stores: &[&str]) -> anyhow::Result<()> {
    for &store in stores {
        let (mark, keep) = match store {
            "logical" => ("zqrawlogicalmarkeronexx", "zqrawkeeponexx"),
            "compacted" => ("zqrawcompactmarkertwoxx", "zqrawkeeptwoxx"),
            "purged" => ("zqrawpurgedmarkerthreexx", "zqrawkeepthreexx"),
            _ => anyhow::bail!(USAGE),
        };
        let dir = mount.join(store);
        let memory = open(&dir)?;
        for i in 0..200 {
            memory.remember(RememberInput {
                id: Some(format!("f{i}")),
                text: filler(i),
                ..Default::default()
            })?;
        }
        memory.remember(RememberInput {
            id: Some("secret".into()),
            text: format!("the recovery phrase for the vault is {mark}"),
            ..Default::default()
        })?;
        memory.remember(RememberInput {
            id: Some("keep".into()),
            text: format!("a record that stays is {keep}"),
            ..Default::default()
        })?;
        // `logical` and `compacted` ask for no purge; `purged` scrubs before it returns.
        let purge = store == "purged";
        let report = memory.forget(
            &ids(&["secret"]),
            &ForgetOptions {
                purge,
                synchronous: purge,
                ..Default::default()
            },
        )?;
        if store == "compacted" {
            memory.core().compact()?;
        }
        println!(
            "FILES {store}: purged={} files with marker={:?}",
            report.purged,
            scan_marker(&dir, mark)
        );
    }
    Ok(())
}

const USAGE: &str = "usage: deletion_semantics [1|2|3|all|raw <mount> [logical|compacted|purged]]";

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["1"] => exp1(),
        ["2"] => exp2(),
        ["3"] => exp3(),
        [] | ["all"] => exp1().and_then(|()| exp2()).and_then(|()| exp3()),
        ["raw", mount] => exp4(Path::new(mount), &["logical", "compacted", "purged"]),
        ["raw", mount, store] => exp4(Path::new(mount), &[store]),
        _ => anyhow::bail!(USAGE),
    }
}
