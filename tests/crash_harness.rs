// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
// Separate test target, outside integration_tests: re-executes this binary by test name to kill a child, and arms process-wide failpoints.

//! Process death at every durability point of the commit, compaction and purge paths.
//!
//! A child process runs a fixed workload (remember, forget, compaction) against a store and
//! prints `ACK <n>` after operation `n` returns. The parent first counts the durability
//! points the workload passes (every segment flush, file sync, directory sync, atomic write,
//! rename and scrub, see `core::failpoint`), then reruns the workload once per point with the
//! child ended at that point, reopens the store and checks: every acknowledged operation took
//! effect, the one in flight is whole or absent, every present document is searchable, and
//! no deleted text is in any file.
//!
//! This models a killed process, in which the kernel keeps every write. It does not model
//! power loss, where unsynced writes and unsynced renames may be lost: that is
//! the durability matrix (Linux, write-barrier shim) and the platform
//! sync calls documented in `docs/file-format/index.md`.
//!
//! `WARM_CRASH_STRIDE=n` samples every n-th point; `WARM_CRASH_OFFSET=m` shifts the start.
#![cfg(feature = "failpoints")]

mod erase_common;

use erase_common::*;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use writerslogic_warm::core::memory_api::*;

const OPS: usize = 14;

#[test]
fn crash_child() {
    let Ok(dir) = std::env::var("WARM_CRASH_CHILD_DIR") else {
        return;
    };
    let memory = open(Path::new(&dir)).unwrap();
    for (n, op) in plan(OPS).into_iter().enumerate() {
        apply(&memory, op).unwrap();
        println!("ACK {n}");
    }
}

fn run_child(
    dir: &Path,
    failpoint: Option<&str>,
    trace: Option<&Path>,
) -> (usize, Option<i32>, String) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "crash_child", "--nocapture", "--test-threads=1"])
        .env("WARM_CRASH_CHILD_DIR", dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(spec) = failpoint {
        command.env("WARM_FAILPOINT", spec);
    }
    if let Some(path) = trace {
        command.env("WARM_FAILPOINT_TRACE", path);
    }
    let mut child = command.spawn().unwrap();
    let acked = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .filter(|line| line.contains("ACK "))
        .count();
    let mut stderr = String::new();
    let _ = std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr);
    (acked, child.wait().unwrap().code(), stderr)
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

#[test]
fn every_acknowledged_operation_survives_a_cut_at_every_durability_point() {
    let work = tempfile::tempdir().unwrap();
    let trace = work.path().join("trace");
    let (acked, code, _) = run_child(&work.path().join("count"), None, Some(&trace));
    let ops = plan(OPS);
    assert_eq!((acked, code), (ops.len(), Some(0)));
    let names: Vec<String> = std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    for needed in [
        "segment-flush",
        "file-sync",
        "dir-sync",
        "atomic-write",
        "atomic-rename",
        "atomic-renamed",
        "scrub-overwrite",
        "scrub-unlink",
        "text-sync",
    ] {
        assert!(
            names.iter().any(|n| n == needed),
            "{needed} is never reached"
        );
    }
    let (stride, offset) = (
        env_usize("WARM_CRASH_STRIDE", 5),
        env_usize("WARM_CRASH_OFFSET", 0),
    );
    let mut cut = 0;
    for k in (1 + offset..=names.len()).step_by(stride) {
        let dir = work.path().join(format!("run{k}"));
        let (acked, code, stderr) = run_child(&dir, Some(&format!("exit@{k}")), None);
        assert_eq!(
            code,
            Some(writerslogic_warm::core::failpoint::EXIT_CODE),
            "exit@{k} ({}) did not end the child; stderr: {stderr}",
            names[k - 1]
        );
        cut += 1;
        let context = format!("exit@{k} ({}) after {acked} acks", names[k - 1]);
        check_reopened(
            &dir,
            &ops[..acked],
            &ops[acked..(acked + 1).min(ops.len())],
            &context,
        );
        // Recovery is idempotent and the store keeps working.
        let memory = open(&dir).unwrap();
        apply(&memory, Op::Remember(OPS + 1)).unwrap();
        drop(memory);
        // Drop each run's store: hundreds of kept runs add up on a small CI volume.
        std::fs::remove_dir_all(&dir).unwrap();
    }
    assert!(
        cut >= names.len() / stride / 2,
        "too few points exercised: {cut}"
    );
}

#[test]
fn turns_crash_child() {
    let Ok(dir) = std::env::var("WARM_CRASH_TURNS_DIR") else {
        return;
    };
    let memory = open(Path::new(&dir)).unwrap();
    for step in 0..TURN_STEPS {
        apply_turn_step(&memory, step).unwrap();
        println!("ACK {step}");
    }
}

fn run_turns_child(dir: &Path, envs: &[(&str, &std::ffi::OsStr)]) -> (usize, Option<i32>) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "turns_crash_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("WARM_CRASH_TURNS_DIR", dir)
        .envs(envs.iter().copied())
        .stderr(Stdio::null());
    let output = command.output().unwrap();
    let acked = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains("ACK "))
        .count();
    (acked, output.status.code())
}

#[test]
fn a_conversation_batch_is_all_or_nothing_at_every_durability_point() {
    let work = tempfile::tempdir().unwrap();
    let trace = work.path().join("trace");
    let count = work.path().join("count");
    let traced = [("WARM_FAILPOINT_TRACE", trace.as_os_str())];
    assert_eq!(run_turns_child(&count, &traced), (TURN_STEPS, Some(0)));
    let points = std::fs::read_to_string(&trace).unwrap().lines().count();
    let (stride, offset) = (
        env_usize("WARM_CRASH_STRIDE", 5),
        env_usize("WARM_CRASH_OFFSET", 0),
    );
    let steps: Vec<usize> = (0..TURN_STEPS).collect();
    for k in (1 + offset..=points).step_by(stride) {
        let dir = work.path().join(format!("run{k}"));
        let spec = std::ffi::OsString::from(format!("exit@{k}"));
        let (acked, code) = run_turns_child(&dir, &[("WARM_FAILPOINT", &spec)]);
        assert_eq!(
            code,
            Some(writerslogic_warm::core::failpoint::EXIT_CODE),
            "exit@{k}"
        );
        let context = format!("exit@{k} after {acked} steps");
        check_turns(
            &dir,
            &steps[..acked],
            &steps[acked..(acked + 1).min(TURN_STEPS)],
            &context,
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

// Cascading forget. The parent builds each store without failpoints; the child only opens it
// and forgets, so every durability point it passes belongs to the forget or the open.

/// Spokes of the oversized hub: with their source they are more than one transaction holds.
const SPOKES: usize = 4200;

fn lineage_fact(id: &str, text: &str, from: &[&str], old: &[&str]) -> RememberInput {
    let list =
        |ids: &[&str]| (!ids.is_empty()).then(|| ids.iter().map(|s| s.to_string()).collect());
    RememberInput {
        id: Some(id.into()),
        text: text.into(),
        derived_from: list(from),
        supersedes: list(old),
        ..RememberInput::default()
    }
}

/// The store, the forget the child runs and every id it removes.
fn cascade_scenario(name: &str) -> (Vec<RememberInput>, ForgetScope, ForgetOptions, Vec<String>) {
    let ids = |ids: &[&str]| ForgetScope::Ids {
        ids: ids.iter().map(|s| s.to_string()).collect(),
    };
    let marked = |id: &str, from: &[&str], old: &[&str]| {
        lineage_fact(id, &format!("zyxmarker {id}"), from, old)
    };
    let keep = lineage_fact("keep", "bystander stays", &[], &[]);
    let cascade = ForgetOptions {
        include_derived: true,
        ..sync_purge()
    };
    let names = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect();
    match name {
        // A source, two levels derived from it and an older fact that names it as superseder.
        "atomic" => {
            let mut source = marked("source", &[], &[]);
            source.subject = Some("s".into());
            source.event_time = Some(50);
            let mut late = lineage_fact("late", "older news", &[], &[]);
            late.subject = Some("s".into());
            late.event_time = Some(10);
            (
                vec![
                    keep,
                    source,
                    late,
                    marked("first", &["source"], &[]),
                    marked("second", &["first"], &[]),
                ],
                ids(&["source"]),
                cascade,
                names(&["source", "first", "second"]),
            )
        }
        // A chain reached by includeChain from its middle, with more derived facts than one
        // transaction removes.
        "oversized" | "hub" => {
            let mut facts = vec![
                keep,
                marked("c1", &[], &[]),
                marked("c2", &[], &["c1"]),
                marked("c3", &[], &["c2"]),
                marked("c4", &[], &["c3"]),
            ];
            facts.extend((0..SPOKES).map(|i| marked(&format!("spoke{i}"), &["c4"], &[])));
            facts.push(marked("deep", &["spoke0"], &[]));
            let mut removed: Vec<String> = names(&["c1", "c2", "c3", "c4", "deep"]);
            removed.extend((0..SPOKES).map(|i| format!("spoke{i}")));
            if name == "hub" {
                // No cascade: one delete with more survivors to re-link than fit with it.
                return (facts, ids(&["c4"]), sync_purge(), names(&["c4"]));
            }
            let chain = ForgetOptions {
                include_chain: true,
                ..cascade
            };
            (facts, ids(&["c2"]), chain, removed)
        }
        // One removed source with more derived facts than fit beside its delete.
        "grandhub" => {
            let mut source = marked("src", &["grand"], &[]);
            source.subject = Some("gone".into());
            let mut facts = vec![keep, lineage_fact("grand", "stays", &[], &[]), source];
            facts.extend(
                (0..SPOKES).map(|i| lineage_fact(&format!("spoke{i}"), "spoke", &["src"], &[])),
            );
            let scope = ForgetScope::Subject {
                subject: "gone".into(),
            };
            (facts, scope, sync_purge(), names(&["src"]))
        }
        // A lineage chain and a supersession chain, each cut by the transaction bound.
        "bridged" => {
            let mut facts = vec![
                lineage_fact("grand", "stays", &[], &[]),
                marked("a-d2", &["grand"], &[]),
                marked("b-d1", &["a-d2"], &[]),
                lineage_fact("summary", "summary stays", &["b-d1"], &[]),
                marked("pred", &[], &[]),
                marked("z-x", &[], &["pred"]),
                lineage_fact("newer", "newer stays", &[], &["z-x"]),
            ];
            facts.extend((0..FILLERS).map(|i| marked(&format!("a-f{i:05}"), &[], &[])));
            let mut targets: Vec<String> = names(&["a-d2", "b-d1", "z-x"]);
            targets.extend((0..FILLERS).map(|i| format!("a-f{i:05}")));
            let scope = ForgetScope::Ids {
                ids: targets.clone(),
            };
            targets.push("pred".into());
            let options = ForgetOptions {
                include_predecessors: true,
                ..sync_purge()
            };
            (facts, scope, options, targets)
        }
        // Links through two removed facts, the nearer one removed a transaction earlier.
        "late-source" => {
            let mut facts = vec![
                lineage_fact("grand", "stays", &[], &[]),
                lineage_fact("oldest", "stays", &[], &[]),
                marked("z-p", &["grand"], &[]),
                marked("a-x", &["z-p"], &[]),
                lineage_fact("summary", "summary stays", &["a-x"], &[]),
                marked("z-s", &[], &["oldest"]),
                marked("a-s", &[], &["z-s"]),
                lineage_fact("newer", "newer stays", &[], &["a-s"]),
            ];
            facts.extend((0..FILLERS + 1).map(|i| marked(&format!("m-{i:05}"), &[], &[])));
            let mut targets: Vec<String> = names(&["a-x", "a-s", "z-p", "z-s"]);
            targets.extend((0..FILLERS + 1).map(|i| format!("m-{i:05}")));
            let scope = ForgetScope::Ids {
                ids: targets.clone(),
            };
            (facts, scope, sync_purge(), targets)
        }
        other => panic!("unknown scenario {other}"),
    }
}

fn open_replacing(dir: &Path) -> Memory {
    let memory = open(dir).unwrap();
    let config = MemoryConfig {
        supersession: SupersessionSpec::LatestBySubject,
        ..MemoryConfig::default()
    };
    Memory::with_config(memory.core().clone(), config)
        .unwrap()
        .with_clock(std::sync::Arc::new(ManualClock::new(100)))
}

#[test]
fn cascade_crash_child() {
    let Ok(dir) = std::env::var("WARM_CRASH_CASCADE_DIR") else {
        return;
    };
    let scenario = std::env::var("WARM_CRASH_SCENARIO").unwrap();
    let (_, scope, options, _) = cascade_scenario(&scenario);
    open_replacing(Path::new(&dir))
        .forget(&scope, &options)
        .unwrap();
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Kills the forget at every `stride`-th durability point and hands each reopened store to
/// `check`.
fn cut_cascade(scenario: &str, stride: usize, mut check: impl FnMut(&Path, &str)) {
    let work = tempfile::tempdir().unwrap();
    let seed = work.path().join("seed");
    let (facts, ..) = cascade_scenario(scenario);
    let memory = open_replacing(&seed);
    for batch in facts.chunks(2000) {
        memory.remember_many(batch.to_vec()).unwrap();
    }
    drop(memory);
    let run = |dir: &Path, env: (&str, &std::ffi::OsStr)| {
        copy_tree(&seed, dir);
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "cascade_crash_child", "--test-threads=1"])
            .env("WARM_CRASH_CASCADE_DIR", dir)
            .env("WARM_CRASH_SCENARIO", scenario)
            .env(env.0, env.1)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .code()
    };
    let trace = work.path().join("trace");
    let traced = run(
        &work.path().join("count"),
        ("WARM_FAILPOINT_TRACE", trace.as_os_str()),
    );
    assert_eq!(traced, Some(0));
    let trace = std::fs::read_to_string(&trace).unwrap();
    let names: Vec<&str> = trace.lines().collect();
    let points = names.len();
    // Every removed fact zeroes its text, so a large forget passes that one point thousands
    // of times in a row: sample each such run by its ends and every `stride`-th point.
    let chosen = (1..=points).filter(|&k| {
        let at = k - 1;
        let inside = |name: &str| {
            at > 0 && names[at - 1] == name && names.get(k).is_some_and(|next| *next == name)
        };
        !inside("text-scrub") || k % stride == 0
    });
    for k in chosen {
        let dir = work.path().join(format!("run{k}"));
        let spec = std::ffi::OsString::from(format!("exit@{k}"));
        let code = run(&dir, ("WARM_FAILPOINT", &spec));
        assert_eq!(
            code,
            Some(writerslogic_warm::core::failpoint::EXIT_CODE),
            "exit@{k}"
        );
        check(&dir, &format!("{scenario} exit@{k} of {points}"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

fn present<'a>(memory: &Memory, ids: &'a [String]) -> Vec<&'a String> {
    ids.iter()
        .filter(|id| memory.core().has_document(id))
        .collect()
}

#[test]
fn a_cascading_forget_is_all_or_nothing_at_every_durability_point() {
    let (_, scope, options, removed) = cascade_scenario("atomic");
    let (mut untouched, mut applied) = (0, 0);
    cut_cascade("atomic", 1, |dir, context| {
        let memory = open_replacing(dir);
        let left = present(&memory, &removed).len();
        let late = memory.get("late").unwrap().unwrap();
        if left == removed.len() {
            untouched += 1;
            assert_eq!(late.superseded_by, ["source"], "{context}");
        } else {
            applied += 1;
            assert_eq!(left, 0, "{context}: a cascade was half applied");
            assert!(late.superseded_by.is_empty(), "{context}");
        }
        memory.forget(&scope, &options).unwrap();
        assert!(present(&memory, &removed).is_empty(), "{context}");
        assert!(memory.core().has_document("keep"), "{context}");
        drop(memory);
        assert!(leaks(dir, "zyxmarker").is_empty(), "{context}");
    });
    assert!(untouched > 0 && applied > 0, "{untouched} {applied}");
}

#[test]
fn an_interrupted_oversized_cascade_converges_on_repeat() {
    let (_, scope, options, removed) = cascade_scenario("oversized");
    let mut partial = 0;
    cut_cascade(
        "oversized",
        env_usize("WARM_CRASH_STRIDE", 1000),
        |dir, context| {
            let memory = open_replacing(dir);
            let left = present(&memory, &removed);
            if !left.is_empty() && left.len() < removed.len() {
                partial += 1;
                // Derived facts went first: every survivor's sources are still stored.
                for id in &left {
                    for source in memory.get(id).unwrap().unwrap().derived_from {
                        assert!(memory.core().has_document(&source), "{context}: {id}");
                    }
                }
                assert!(memory.core().has_document("c2"), "{context}");
            }
            memory.forget(&scope, &options).unwrap();
            assert_eq!(present(&memory, &removed).len(), 0, "{context}");
            assert_eq!(memory.core().document_count(), 1, "{context}");
            drop(memory);
            assert!(leaks(dir, "zyxmarker").is_empty(), "{context}");
        },
    );
    assert!(partial > 0, "no crash fell between the transactions");
}

#[test]
fn a_crash_while_re_linking_a_wide_source_leaves_no_fact_naming_a_removed_one() {
    let (_, scope, options, _) = cascade_scenario("hub");
    let cascade = ForgetOptions {
        include_derived: true,
        ..sync_purge()
    };
    let mut partial = 0;
    cut_cascade(
        "hub",
        env_usize("WARM_CRASH_STRIDE", 1000),
        |dir, context| {
            let memory = open_replacing(dir);
            let linked = |memory: &Memory| -> Vec<String> {
                (0..SPOKES)
                    .map(|i| format!("spoke{i}"))
                    .filter(|id| {
                        let record = memory.get(id).unwrap();
                        record.is_some_and(|r| !r.derived_from.is_empty())
                    })
                    .collect()
            };
            if memory.core().has_document("c4") {
                // Some may already have let go of the source; a cascade reaches the rest.
                let held = linked(&memory);
                partial += usize::from(held.len() < SPOKES);
                memory.forget(&scope, &cascade).unwrap();
                assert!(present(&memory, &held).is_empty(), "{context}");
            } else {
                assert!(linked(&memory).is_empty(), "{context}");
                memory.forget(&scope, &options).unwrap();
            }
            assert!(!memory.core().has_document("c4"), "{context}");
            assert!(linked(&memory).is_empty(), "{context}");
        },
    );
    assert!(partial > 0, "no crash fell between the transactions");
}

/// Facts beyond one transaction, so that a forget of them takes two.
const FILLERS: usize = 4095;

fn derived_of(memory: &Memory, id: &str) -> Vec<String> {
    memory.get(id).unwrap().unwrap().derived_from
}

#[test]
fn a_crash_while_forgetting_a_wide_source_by_subject_leaves_no_fact_naming_it() {
    let (_, scope, options, _) = cascade_scenario("grandhub");
    let mut partial = 0;
    cut_cascade(
        "grandhub",
        env_usize("WARM_CRASH_STRIDE", 1000),
        |dir, context| {
            let memory = open_replacing(dir);
            let stored = memory.core().has_document("src");
            let mut moved = 0;
            for i in 0..SPOKES {
                let from = derived_of(&memory, &format!("spoke{i}"));
                if stored && from == ["src"] {
                    continue;
                }
                assert_eq!(from, ["grand"], "{context}: spoke{i}");
                moved += 1;
            }
            partial += usize::from(stored && moved > 0);
            memory.forget(&scope, &options).unwrap();
            assert!(!memory.core().has_document("src"), "{context}");
            for i in 0..SPOKES {
                let from = derived_of(&memory, &format!("spoke{i}"));
                assert_eq!(from, ["grand"], "{context}: spoke{i}");
            }
            drop(memory);
            assert!(leaks(dir, "zyxmarker").is_empty(), "{context}");
        },
    );
    assert!(partial > 0, "no crash fell between the transactions");
}

#[test]
fn a_crash_between_transactions_keeps_the_lineage_and_chain_bridged_through_removed_facts() {
    let (_, scope, options, removed) = cascade_scenario("bridged");
    let mut partial = 0;
    cut_cascade(
        "bridged",
        env_usize("WARM_CRASH_STRIDE", 1000),
        |dir, context| {
            let memory = open_replacing(dir);
            let left = present(&memory, &removed).len();
            partial += usize::from(left > 0 && left < removed.len());
            memory.forget(&scope, &options).unwrap();
            assert_eq!(present(&memory, &removed).len(), 0, "{context}");
            assert_eq!(derived_of(&memory, "summary"), ["grand"], "{context}");
            let newer = memory.get("newer").unwrap().unwrap();
            assert!(
                newer.supersedes.is_empty(),
                "{context}: {:?}",
                newer.supersedes
            );
        },
    );
    assert!(partial > 0, "no crash fell between the transactions");
}

#[test]
fn a_fact_re_linked_to_an_id_that_a_later_transaction_removes_is_re_linked_again() {
    let (facts, scope, options, removed) = cascade_scenario("late-source");
    let check = |memory: &Memory, context: &str| {
        assert_eq!(present(memory, &removed).len(), 0, "{context}");
        assert_eq!(derived_of(memory, "summary"), ["grand"], "{context}");
        let newer = memory.get("newer").unwrap().unwrap();
        assert_eq!(newer.supersedes, ["oldest"], "{context}");
    };
    let dir = tempfile::tempdir().unwrap();
    let memory = open_replacing(dir.path());
    for batch in facts.chunks(2000) {
        memory.remember_many(batch.to_vec()).unwrap();
    }
    memory.forget(&scope, &options).unwrap();
    check(&memory, "uninterrupted");
    let mut partial = 0;
    cut_cascade(
        "late-source",
        env_usize("WARM_CRASH_STRIDE", 1000),
        |dir, context| {
            let memory = open_replacing(dir);
            let left = present(&memory, &removed).len();
            partial += usize::from(left > 0 && left < removed.len());
            memory.forget(&scope, &options).unwrap();
            check(&memory, context);
        },
    );
    assert!(partial > 0, "no crash fell between the transactions");
}
