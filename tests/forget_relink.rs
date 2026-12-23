// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
// Separate test target, outside integration_tests: re-executes this binary to kill a child, and arms process-wide failpoints.

//! A forget that takes several transactions, stopped before, between and after them: no
//! surviving record names a removed id, nothing older comes back, and a repeat finishes it.
//! `WARM_FORGET_ENCRYPTED=1` (with the `security` feature) runs on encrypted stores.
//!
//! The failpoint state is process global, so the tests here take turns.
#![cfg(feature = "failpoints")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use writerslogic_warm::core::failpoint::{arm, disarm, hits, on_first, Fault, EXIT_CODE};
use writerslogic_warm::core::memory_api::*;
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{DocumentInput, WarmCore};

const DIM: u32 = 1024;
/// More facts name the victim than fit beside its delete.
const SPOKES: usize = 4200;
const VICTIM: &str = "zyxvictim";
/// Older versions that stay superseded for as long as the victim is stored.
const OLDER: [&str; 4] = ["prev", "late20", "late30", "late40"];
const LIVE_PASSPHRASE: &str = "forget-relink-test-passphrase";

static FAILPOINTS: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    FAILPOINTS.lock().unwrap_or_else(|e| e.into_inner())
}

fn open(dir: &Path) -> Memory {
    let mut config = WarmConfig::unencrypted();
    if std::env::var_os("WARM_FORGET_ENCRYPTED").is_some() {
        config.security.encryption_enabled = true;
        config.security.encryption_passphrase = Some(LIVE_PASSPHRASE.into());
    }
    let core = WarmCore::new(DIM, Some(dir.display().to_string()), Some(config)).unwrap();
    let config = MemoryConfig {
        supersession: SupersessionSpec::LatestBySubject,
        ..MemoryConfig::default()
    };
    Memory::with_config(Arc::new(core), config)
        .unwrap()
        .with_clock(Arc::new(ManualClock::new(1000)))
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

fn copy_of(built: &Path) -> (tempfile::TempDir, PathBuf) {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("store");
    copy_tree(built, &dir);
    (work, dir)
}

fn text(id: &str) -> RememberInput {
    RememberInput {
        id: Some(id.into()),
        text: format!("fact {id}"),
        ..RememberInput::default()
    }
}

fn dated(id: &str, event: i64) -> RememberInput {
    RememberInput {
        subject: Some("slot".into()),
        event_time: Some(event),
        ..text(id)
    }
}

/// `prev` and three late arrivals older than the victim, which each names as its superseder;
/// the last of them nothing else supersedes. Spokes derived from the victim, every seventh
/// superseding it too, the first only from a time to come. One MCP-shaped memory.
fn seed() -> (tempfile::TempDir, PathBuf) {
    static SEED: OnceLock<tempfile::TempDir> = OnceLock::new();
    let built = SEED.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let memory = open(dir.path());
        for input in [
            dated("prev", 5),
            dated(VICTIM, 100),
            dated("late20", 20),
            dated("late30", 30),
            dated("late40", 40),
        ] {
            memory.remember(input).unwrap();
        }
        let spokes: Vec<RememberInput> = (0..SPOKES)
            .map(|i| RememberInput {
                derived_from: Some(vec![VICTIM.into()]),
                supersedes: (i % 7 == 0).then(|| vec![VICTIM.into()]),
                valid_from: (i == 0).then_some(1_000_000),
                ..text(&format!("spoke{i}"))
            })
            .collect();
        for batch in spokes.chunks(2000) {
            memory.remember_many(batch.to_vec()).unwrap();
        }
        let note = serde_json::json!({"id": "note", "text": "a note",
            "metadata": {"hms.created": 1.0, "hms.derived_from": [VICTIM]}});
        memory
            .core()
            .memorize_document(serde_json::from_value::<DocumentInput>(note).unwrap())
            .unwrap();
        dir
    });
    copy_of(built.path())
}

fn ids(ids: &[&str]) -> ForgetScope {
    ForgetScope::Ids {
        ids: ids.iter().map(|id| id.to_string()).collect(),
    }
}

fn options(purge: bool, include_derived: bool) -> ForgetOptions {
    ForgetOptions {
        purge,
        include_derived,
        ..ForgetOptions::default()
    }
}

/// Ids of the stored documents whose persisted form names `gone`.
fn naming(memory: &Memory, gone: &str) -> Vec<String> {
    let quoted = format!("\"{gone}\"");
    memory
        .core()
        .list_document_info(None, 100_000)
        .unwrap()
        .into_iter()
        .filter(|info| info.id != gone)
        .filter(|info| format!("{} {}", info.version, info.metadata).contains(&quoted))
        .map(|info| info.id)
        .collect()
}

fn current(memory: &Memory, id: &str) -> bool {
    memory
        .get(id)
        .unwrap()
        .is_some_and(|fact| fact.status == FactStatus::Current)
}

/// What holds after any transaction of a forget of the victim.
fn check(memory: &Memory, include_derived: bool, context: &str) {
    if memory.core().has_document(VICTIM) {
        assert!(!current(memory, VICTIM), "{context}: the victim came back");
        for id in OLDER {
            assert!(!current(memory, id), "{context}: {id} came back");
        }
    } else {
        let naming = naming(memory, VICTIM);
        assert!(
            naming.is_empty(),
            "{context}: {} name the removed id",
            naming.len()
        );
        // A cascade removes every superseder of the victim, so what it alone superseded may
        // come back with it.
        if !include_derived {
            for id in OLDER {
                assert!(!current(memory, id), "{context}: {id} came back");
            }
        }
    }
}

/// Repeats the forget with `scope`, then remembers the removed id again.
fn finish(memory: &Memory, scope: &ForgetScope, options: &ForgetOptions, context: &str) {
    memory.forget(scope, options).unwrap();
    assert!(!memory.core().has_document(VICTIM), "{context}");
    let naming = naming(memory, VICTIM);
    assert!(
        naming.is_empty(),
        "{context}: {} after repeat",
        naming.len()
    );
    memory.remember(text(VICTIM)).unwrap();
    assert!(current(memory, VICTIM), "{context}: born superseded");
}

/// Where a trial stops: before the n-th transaction, or n durability points after the start of
/// the transaction with the delete, or at the n-th point of all.
#[derive(Clone, Copy, Debug)]
enum Cut {
    BeforeCommit(usize),
    FromDelete(u64),
    Hit(u64),
}

fn prepare(cut: Cut, fault: Fault) {
    disarm();
    match cut {
        Cut::Hit(n) => arm(fault, n, false),
        Cut::FromDelete(n) => on_first("forget-delete", move || arm(fault, n, false)),
        Cut::BeforeCommit(n) => before_commit(Arc::new(AtomicUsize::new(n)), fault),
    }
}

fn before_commit(left: Arc<AtomicUsize>, fault: Fault) {
    on_first("forget-commit", move || {
        if left.fetch_sub(1, Ordering::SeqCst) == 1 {
            arm(fault, 1, false);
        } else {
            before_commit(left, fault);
        }
    });
}

fn settle_hooks() {
    on_first("forget-commit", || {});
    disarm();
}

/// Counts the transactions of the forget that runs next.
fn count_commits(seen: Arc<AtomicUsize>) {
    on_first("forget-commit", move || {
        seen.fetch_add(1, Ordering::SeqCst);
        count_commits(seen);
    });
}

/// The cuts to try for a forget of `dir`: before each of its transactions, within the one
/// that deletes and what follows it, and at its last durability point.
fn cuts(dir: &Path, scope: &ForgetScope, options: &ForgetOptions) -> Vec<Cut> {
    let (_work, copy) = copy_of(dir);
    let memory = open(&copy);
    disarm();
    let commits = Arc::new(AtomicUsize::new(0));
    count_commits(commits.clone());
    memory.forget(scope, options).unwrap();
    let last = hits();
    settle_hooks();
    let commits = commits.load(Ordering::SeqCst);
    assert!(commits > 1, "not a wide forget");
    let mut cuts: Vec<Cut> = (1..=commits).map(Cut::BeforeCommit).collect();
    cuts.extend([Cut::FromDelete(2), Cut::FromDelete(5), Cut::Hit(last)]);
    cuts
}

#[test]
fn forget_child() {
    let Ok(dir) = std::env::var("WARM_RELINK_CHILD_DIR") else {
        return;
    };
    let flag = |name| std::env::var_os(name).is_some();
    let n: u64 = std::env::var("WARM_RELINK_CHILD_N")
        .unwrap()
        .parse()
        .unwrap();
    let cut = match std::env::var("WARM_RELINK_CHILD_CUT").unwrap().as_str() {
        "before" => Cut::BeforeCommit(n as usize),
        "delete" => Cut::FromDelete(n),
        _ => Cut::Hit(n),
    };
    let memory = open(Path::new(&dir));
    prepare(cut, Fault::Exit);
    let options = options(
        flag("WARM_RELINK_CHILD_PURGE"),
        flag("WARM_RELINK_CHILD_DERIVED"),
    );
    memory.forget(&ids(&[VICTIM]), &options).unwrap();
}

/// Kills a forget of the victim at `cut`; false when it finished first.
fn kill(dir: &Path, cut: Cut, purge: bool, derived: bool) -> bool {
    let (kind, n) = match cut {
        Cut::BeforeCommit(n) => ("before", n as u64),
        Cut::FromDelete(n) => ("delete", n),
        Cut::Hit(n) => ("hit", n),
    };
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["forget_child", "--exact", "--test-threads=1"])
        .env("WARM_RELINK_CHILD_DIR", dir)
        .env("WARM_RELINK_CHILD_CUT", kind)
        .env("WARM_RELINK_CHILD_N", n.to_string());
    if purge {
        command.env("WARM_RELINK_CHILD_PURGE", "1");
    }
    if derived {
        command.env("WARM_RELINK_CHILD_DERIVED", "1");
    }
    let status = command.output().unwrap().status;
    assert!(
        status.success() || status.code() == Some(EXIT_CODE),
        "{cut:?}: {status:?}"
    );
    !status.success()
}

/// Kills and faults the forget of the victim at each cut, checks the store as a plain reopen
/// finds it, then repeats. `scope` is what the repeat asks for.
fn trials(include_derived: bool, repeats: &[ForgetScope]) {
    let (_built, built) = seed();
    let mut count = 0;
    for purge in [true, false] {
        let options = options(purge, include_derived);
        let cuts = cuts(&built, &ids(&[VICTIM]), &options);
        for (at, &cut) in cuts.iter().enumerate() {
            for fault in [Fault::Exit, Fault::Io, Fault::NoSpace] {
                let context = format!("purge={purge} {cut:?} {fault:?}");
                let (_work, dir) = copy_of(&built);
                if fault == Fault::Exit {
                    if !kill(&dir, cut, purge, include_derived) {
                        continue;
                    }
                } else {
                    let memory = open(&dir);
                    prepare(cut, fault);
                    let outcome = memory.forget(&ids(&[VICTIM]), &options);
                    settle_hooks();
                    // Success means everything went.
                    if outcome.is_ok() {
                        assert!(!memory.core().has_document(VICTIM), "{context}");
                        assert!(naming(&memory, VICTIM).is_empty(), "{context}");
                    }
                }
                count += 1;
                let memory = open(&dir);
                check(&memory, include_derived, &context);
                let repeat = &repeats[at % repeats.len()];
                // A subject scope cannot reach an id that is already gone.
                let repeat = if memory.core().has_document(VICTIM) {
                    repeat.clone()
                } else {
                    ids(&[VICTIM])
                };
                finish(&memory, &repeat, &options, &context);
            }
        }
    }
    eprintln!("{count} trials, include_derived={include_derived}");
    assert!(count > 0);
}

#[test]
fn a_wide_forget_stopped_anywhere_leaves_no_fact_naming_a_removed_id() {
    let _turn = turn();
    let subject = ForgetScope::Subject {
        subject: "slot".into(),
    };
    trials(false, &[ids(&[VICTIM]), subject]);
}

#[test]
fn a_wide_cascade_stopped_anywhere_keeps_its_source_superseded() {
    let _turn = turn();
    trials(true, &[ids(&[VICTIM])]);
}

/// Ids in the opposite order of age, so that removing them by id would take the newest first.
#[test]
fn a_cut_forget_of_a_long_chain_leaves_no_older_version_current() {
    let _turn = turn();
    let name = |i: usize| format!("c{:05}", 99_999 - i);
    let built = tempfile::tempdir().unwrap();
    let memory = open(built.path());
    let chain: Vec<RememberInput> = (0..SPOKES)
        .map(|i| RememberInput {
            supersedes: (i > 0).then(|| vec![name(i - 1)]),
            ..text(&name(i))
        })
        .collect();
    for batch in chain.chunks(2000) {
        memory.remember_many(batch.to_vec()).unwrap();
    }
    drop(memory);
    let all = ForgetScope::Ids {
        ids: (0..SPOKES).map(name).collect(),
    };
    for purge in [true, false] {
        for cut in [Cut::BeforeCommit(2), Cut::FromDelete(2)] {
            let (_work, dir) = copy_of(built.path());
            let memory = open(&dir);
            prepare(cut, Fault::Io);
            let _ = memory.forget(&all, &options(purge, false));
            settle_hooks();
            drop(memory);
            let memory = open(&dir);
            let older = (0..SPOKES - 1).filter(|&i| current(&memory, &name(i)));
            assert_eq!(older.count(), 0, "purge={purge} {cut:?}");
            memory.forget(&all, &options(purge, false)).unwrap();
            assert_eq!(memory.core().document_count(), 0, "purge={purge} {cut:?}");
        }
    }
}

/// Files under `dir` holding `needle`.
fn holding(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(holding(&path, needle));
        } else if std::fs::read(&path)
            .is_ok_and(|bytes| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
        {
            found.push(path);
        }
    }
    found
}

/// A fault that leaves the process running: what the same handle does next, then a
/// compaction and a reopen, then a repeat that scrubs.
#[test]
fn a_failed_wide_forget_leaves_nothing_in_the_way_of_the_same_id() {
    let _turn = turn();
    let (_built, built) = seed();
    for purge in [true, false] {
        let options = options(purge, false);
        for cut in cuts(&built, &ids(&[VICTIM]), &options) {
            for compacted in [false, true] {
                let context = format!("purge={purge} {cut:?} compacted={compacted}");
                let (_work, dir) = copy_of(&built);
                let mut memory = open(&dir);
                prepare(cut, Fault::Io);
                let _ = memory.forget(&ids(&[VICTIM]), &options);
                settle_hooks();
                if compacted {
                    // It may refuse after a fault; it must not lose the invariant.
                    let _ = memory.core().compact();
                    drop(memory);
                    memory = open(&dir);
                    check(&memory, false, &context);
                }
                let sync = ForgetOptions {
                    synchronous: true,
                    ..ForgetOptions::default()
                };
                if memory.core().has_document(VICTIM) {
                    memory.forget(&ids(&[VICTIM]), &sync).unwrap();
                } else if compacted {
                    memory.forget(&ids(&[VICTIM]), &sync).unwrap();
                    memory.core().compact().unwrap();
                }
                assert!(naming(&memory, VICTIM).is_empty(), "{context}");
                if compacted {
                    let found = holding(&dir, VICTIM);
                    assert!(found.is_empty(), "{context}: {found:?}");
                }
                memory.remember(text(VICTIM)).unwrap();
                assert!(current(&memory, VICTIM), "{context}: born superseded");
            }
        }
    }
}

struct Selects;

impl ForgettingPolicy for Selects {
    fn select(&self, _: &[FactSummary], _: Millis) -> Vec<String> {
        vec![VICTIM.into()]
    }
}

#[test]
fn a_write_before_the_final_commit_is_taken_in() {
    let _turn = turn();
    for policy in [false, true] {
        let (_work, dir) = seed();
        let memory = open(&dir);
        let writer = Memory::new(memory.core().clone());
        disarm();
        on_first("forget-delete", move || {
            let late = RememberInput {
                derived_from: Some(vec![VICTIM.into()]),
                supersedes: Some(vec![VICTIM.into()]),
                ..text("meanwhile")
            };
            writer.remember(late).unwrap();
        });
        let report = if policy {
            memory.apply_forgetting_with(&Selects, &ForgetOptions::default())
        } else {
            memory.forget(&ids(&[VICTIM]), &ForgetOptions::default())
        }
        .unwrap();
        assert_eq!(report.forgotten, [VICTIM], "{policy}");
        assert!(report.revived.is_empty(), "{policy}: {report:?}");
        assert!(memory.core().has_document("meanwhile"), "{policy}");
        check(&memory, false, "after a concurrent write");
    }
}

/// Every older fact names the newest as its superseder, and nothing else supersedes it.
struct OnlyTheNewest;

impl SupersessionPolicy for OnlyTheNewest {
    fn resolve(&self, _: &FactView, same_subject: &[FactView]) -> Resolution {
        let newest = same_subject.iter().find(|fact| fact.id == VICTIM);
        Resolution {
            superseded_by: newest.map(|fact| fact.id.clone()).into_iter().collect(),
            ..Resolution::default()
        }
    }
}

#[test]
fn a_forget_that_cannot_keep_older_facts_superseded_is_refused_before_it_writes() {
    let _turn = turn();
    for count in [65, SPOKES] {
        let dir = tempfile::tempdir().unwrap();
        let memory = open(dir.path())
            .with_supersession(Arc::new(OnlyTheNewest))
            .with_clock(Arc::new(ManualClock::new(10_000)));
        memory.remember(dated(VICTIM, 5_000)).unwrap();
        let older: Vec<RememberInput> = (0..count)
            .map(|i| dated(&format!("old{i}"), i as i64))
            .collect();
        for batch in older.chunks(2000) {
            memory.remember_many(batch.to_vec()).unwrap();
        }
        let revision = memory.core().revision();
        let outcome = memory.forget(&ids(&[VICTIM]), &ForgetOptions::default());
        if count == 65 {
            // It fits one transaction.
            assert_eq!(outcome.unwrap().revived.len(), count);
            continue;
        }
        let error = outcome.unwrap_err();
        assert!(error.to_string().contains("includePredecessors"), "{error}");
        assert_eq!(memory.core().revision(), revision);
        assert_eq!(memory.core().document_count(), count + 1);
        let everything = ForgetOptions {
            include_predecessors: true,
            ..ForgetOptions::default()
        };
        memory.forget(&ids(&[VICTIM]), &everything).unwrap();
        assert_eq!(memory.core().document_count(), 0);
    }
}
