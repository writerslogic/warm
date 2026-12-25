// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
// Separate test target, outside integration_tests: its crash module re-executes this binary by test name and arms process-wide failpoints.

//! What `forget` leaves on disk. After a synchronous purge returns, no file of the store
//! directory holds the deleted text. The default `forget` records the purge durably and defers
//! the scrub to the next compaction or open, or to the 64th waiting purge. A crash at any point
//! of a purge is finished by the next open. A logical forget (`purge: false`) leaves the deleted
//! frames in the journal; the first test pins exactly which files those are.
//!
//! This scans files, not the device: see `tests/raw_image.rs` and
//! `docs/reference/deletion-semantics.md` for what that does and does not cover.

mod erase_common;

use erase_common::*;
use std::path::Path;
use std::sync::Arc;
use writerslogic_warm::core::memory_api::*;
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::WarmCore;

fn ids(list: &[usize]) -> ForgetScope {
    ForgetScope::Ids {
        ids: list.iter().map(|i| id(*i)).collect(),
    }
}

fn seed(memory: &Memory, n: usize) {
    for i in 0..n {
        apply(memory, Op::Remember(i)).unwrap();
    }
}

fn assert_clean(dir: &Path, indices: &[usize], when: &str) {
    for &i in indices {
        let found = leaks(dir, &token(i));
        assert!(found.is_empty(), "{} present {when}: {found:?}", id(i));
    }
}

#[test]
fn a_logical_forget_leaves_the_text_only_in_the_journal_segments() {
    let dir = tempfile::tempdir().unwrap();
    let memory = open(dir.path()).unwrap();
    seed(&memory, 4);
    memory
        .forget(
            &ids(&[0]),
            &ForgetOptions {
                purge: false,
                ..ForgetOptions::default()
            },
        )
        .unwrap();
    let found = leaks(dir.path(), &token(0));
    assert!(!found.is_empty(), "the journal keeps the deleted frame");
    for path in &found {
        let name = Path::new(path).file_name().unwrap().to_string_lossy();
        assert!(
            name.starts_with("seg_") && name.ends_with(".bin"),
            "unexpected remnant of a logical forget: {path}"
        );
    }
    // A later purge removes them all.
    memory.core().compact_scrubbing().unwrap();
    assert_clean(dir.path(), &[0], "after the purge");
}

#[test]
fn the_default_forget_leaves_no_trace_before_or_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let memory = open(dir.path()).unwrap();
    seed(&memory, 6);
    assert!(
        !leaks(dir.path(), &token(1)).is_empty(),
        "the fixture must write the text"
    );
    let report = memory.forget(&ids(&[0, 1, 2]), &sync_purge()).unwrap();
    assert!(report.purged && report.forgotten.len() == 3);
    assert_clean(dir.path(), &[0, 1, 2], "after forget");
    assert!(
        !leaks(dir.path(), &token(3)).is_empty(),
        "survivors stay readable"
    );
    assert!(!dir.path().join("purge.pending").exists());
    drop(memory);
    assert_clean(dir.path(), &[0, 1, 2], "after reopen");
    let memory = open(dir.path()).unwrap();
    assert!(memory.get(&id(3)).unwrap().is_some());
    assert!(memory.get(&id(0)).unwrap().is_none());
}

#[test]
fn forgetting_a_superseded_chain_and_replaced_text_erases_every_version() {
    let dir = tempfile::tempdir().unwrap();
    let memory = open(dir.path()).unwrap();
    for (i, supersedes) in [(0usize, None), (1, Some(0usize))] {
        memory
            .remember(RememberInput {
                id: Some(id(i)),
                text: text(i),
                supersedes: supersedes.map(|s| vec![id(s)]),
                ..RememberInput::default()
            })
            .unwrap();
    }
    memory
        .forget(
            &ids(&[1]),
            &ForgetOptions {
                include_chain: true,
                ..sync_purge()
            },
        )
        .unwrap();
    assert_clean(dir.path(), &[0, 1], "after forgetting the chain");
}

/// An interrupted purge is finished by the next open.
#[test]
fn an_interrupted_purge_is_finished_by_the_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let memory = open(dir.path()).unwrap();
    seed(&memory, 4);
    // The first half of a purge: marked and committed, never compacted.
    memory.core().mark_purge_pending().unwrap();
    memory
        .forget(
            &ids(&[0]),
            &ForgetOptions {
                purge: false,
                ..ForgetOptions::default()
            },
        )
        .unwrap();
    assert!(!leaks(dir.path(), &token(0)).is_empty());
    drop(memory);
    let memory = open(dir.path()).unwrap();
    assert_clean(dir.path(), &[0], "after the open that finishes the purge");
    assert!(!dir.path().join("purge.pending").exists());
    assert!(memory.get(&id(1)).unwrap().is_some());
}

fn pending_file(dir: &Path) -> bool {
    dir.join("purge.pending").exists()
}

/// One purge finishing must not erase the record of another that has not committed its
/// deletes yet: the second one is still owed a scrub when the process dies.
#[test]
fn a_finished_purge_leaves_the_ticket_of_another_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let memory = open(dir.path()).unwrap();
    seed(&memory, 4);
    let core = memory.core().clone();
    let first = core.mark_purge_pending().unwrap();
    let second = core.mark_purge_pending().unwrap();
    memory
        .forget(
            &ids(&[0]),
            &ForgetOptions {
                purge: false,
                ..ForgetOptions::default()
            },
        )
        .unwrap();
    core.finish_purge(first).unwrap();
    assert_clean(dir.path(), &[0], "after the first purge");
    assert!(pending_file(dir.path()), "the second purge is still owed");
    assert_eq!(core.purge_status().pending, 1);
    // The second purge's delete commits after the scrub that finished the first, then the
    // process dies before its own scrub.
    memory
        .forget(
            &ids(&[1]),
            &ForgetOptions {
                purge: false,
                ..ForgetOptions::default()
            },
        )
        .unwrap();
    assert!(!leaks(dir.path(), &token(1)).is_empty());
    drop(second);
    drop(core);
    drop(memory);
    let memory = open(dir.path()).unwrap();
    assert_clean(
        dir.path(),
        &[0, 1],
        "after the open that finishes the second purge",
    );
    assert!(!pending_file(dir.path()));
    assert!(memory.get(&id(2)).unwrap().is_some());
}

/// The default forget returns once the delete and the pending purge are durable; the text
/// leaves the files at the next compaction, at open, or when enough purges are waiting.
#[test]
fn a_deferred_purge_is_durable_and_erased_by_compaction_open_or_batch() {
    let dir = tempfile::tempdir().unwrap();
    let memory = open(dir.path()).unwrap();
    seed(&memory, 4);
    let report = memory
        .forget(&ids(&[0]), &ForgetOptions::default())
        .unwrap();
    assert!(!report.purged && report.forgotten == [id(0)]);
    assert!(memory.get(&id(0)).unwrap().is_none());
    assert!(pending_file(dir.path()));
    assert!(!leaks(dir.path(), &token(0)).is_empty(), "not erased yet");
    memory.core().compact().unwrap();
    assert_clean(dir.path(), &[0], "after compact");
    assert!(!pending_file(dir.path()));

    memory
        .forget(&ids(&[1]), &ForgetOptions::default())
        .unwrap();
    drop(memory);
    let memory = open(dir.path()).unwrap();
    assert_clean(dir.path(), &[1], "after reopen");
    assert!(!pending_file(dir.path()));
    assert_eq!(memory.core().purge_status().pending, 0);

    // 64 waiting purges are scrubbed together by the call that makes the 64th.
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = open(memory_dir.path()).unwrap();
    seed(&memory, 70);
    for i in 0..63 {
        let report = memory
            .forget(&ids(&[i]), &ForgetOptions::default())
            .unwrap();
        assert!(!report.purged, "forget {i}");
    }
    assert_eq!(memory.core().purge_status().pending, 63);
    assert!(!leaks(memory_dir.path(), &token(0)).is_empty());
    let report = memory
        .forget(&ids(&[63]), &ForgetOptions::default())
        .unwrap();
    assert!(report.purged);
    assert_eq!(memory.core().purge_status().pending, 0);
    assert_clean(memory_dir.path(), &[0, 31, 63], "after the batch");
}

fn open_scrubbing(path: &Path, scrub: bool) -> Memory {
    let mut config = WarmConfig::unencrypted();
    config.scrub_every_compaction = scrub;
    // Closing writes a checkpoint however little was journalled.
    config.document_checkpoint.min_journal_bytes = 1;
    let dir = Some(path.display().to_string());
    let core = Arc::new(WarmCore::new(DIM, dir, Some(config)).unwrap());
    Memory::new(core).with_clock(Arc::new(ManualClock::new(1)))
}

#[cfg(feature = "failpoints")]
mod crash {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    const SEEDED: usize = 4;

    /// Child: seeds, then forgets the first three documents (the default, purging forget).
    #[test]
    fn erase_child() {
        let Ok(dir) = std::env::var("WARM_ERASE_CHILD_DIR") else {
            return;
        };
        let memory = open(Path::new(&dir)).unwrap();
        seed(&memory, SEEDED);
        println!("ACK seeded");
        memory.forget(&ids(&[0, 1, 2]), &sync_purge()).unwrap();
        println!("ACK forgotten");
    }

    fn run_child(
        dir: &Path,
        failpoint: Option<&str>,
        trace: Option<&Path>,
    ) -> (Vec<String>, Option<i32>) {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "crash::erase_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("WARM_ERASE_CHILD_DIR", dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(spec) = failpoint {
            command.env("WARM_FAILPOINT", spec);
        }
        if let Some(path) = trace {
            command.env("WARM_FAILPOINT_TRACE", path);
        }
        let mut child = command.spawn().unwrap();
        let acks = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| line.find("ACK ").map(|at| line[at + 4..].to_owned()))
            .collect();
        let status = child.wait().unwrap();
        (acks, status.code())
    }

    /// Cuts the process at every durability point of seeding and forgetting, reopens, and
    /// requires: a document the store no longer holds is in no file; an acknowledged forget
    /// removed all three.
    #[test]
    fn a_crash_at_every_point_of_a_purge_leaves_nothing_after_reopen() {
        let work = tempfile::tempdir().unwrap();
        let trace = work.path().join("trace");
        let (acks, code) = run_child(&work.path().join("count"), None, Some(&trace));
        assert_eq!(code, Some(0));
        assert_eq!(acks, ["seeded", "forgotten"]);
        let total = std::fs::read_to_string(&trace).unwrap().lines().count();
        assert!(
            total > 20,
            "the durability points were not reached: {total}"
        );
        let stride: usize = std::env::var("WARM_CRASH_STRIDE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(3);
        let offset: usize = std::env::var("WARM_CRASH_OFFSET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut cut = 0;
        for k in (1 + offset..=total).step_by(stride) {
            let dir = work.path().join(format!("run{k}"));
            let (acks, code) = run_child(&dir, Some(&format!("exit@{k}")), None);
            if code == Some(0) {
                continue;
            }
            assert_eq!(
                code,
                Some(writerslogic_warm::core::failpoint::EXIT_CODE),
                "exit@{k}"
            );
            cut += 1;
            let context = format!("exit@{k} after {acks:?}");
            let memory = open(&dir).unwrap_or_else(|e| panic!("{context}: reopen: {e:#}"));
            let held = |i: usize| memory.get(&id(i)).unwrap().is_some();
            if acks.iter().any(|a| a == "forgotten") {
                assert!(
                    !held(0) && !held(1) && !held(2),
                    "{context}: acknowledged forget"
                );
                assert!(held(3), "{context}: survivor");
            }
            for i in 0..SEEDED {
                if !held(i) && acks.iter().any(|a| a == "seeded") {
                    let found = leaks(&dir, &token(i));
                    assert!(
                        found.is_empty(),
                        "{context}: {} remains in {found:?}",
                        id(i)
                    );
                }
            }
            assert!(
                !dir.join("purge.pending").exists(),
                "{context}: purge still pending"
            );
            drop(memory);
            for i in 0..SEEDED {
                if open(&dir).unwrap().get(&id(i)).unwrap().is_none() {
                    assert!(
                        leaks(&dir, &token(i)).is_empty(),
                        "{context}: second reopen"
                    );
                }
            }
            // See `crash_harness.rs`: keep the volume from filling.
            std::fs::remove_dir_all(&dir).unwrap();
        }
        assert!(cut > 0);
    }

    const SCRUB_SEEDED: usize = 6;

    /// Child: every call that retires a file, with `scrub_every_compaction`, over and over
    /// when `WARM_ERASE_CHILD_LOOP` asks.
    #[test]
    fn scrub_child() {
        let Ok(dir) = std::env::var("WARM_SCRUB_CHILD_DIR") else {
            return;
        };
        let dir = Path::new(&dir);
        let mut memory = open_scrubbing(dir, true);
        seed(&memory, SCRUB_SEEDED);
        println!("ACK seeded");
        for round in 0.. {
            memory.core().compact().unwrap();
            forget_logically(&memory, &[0]);
            memory.core().compact().unwrap();
            drop(memory);
            memory = open_scrubbing(dir, true);
            memory.forget(&ids(&[1]), &sync_purge()).unwrap();
            forget_logically(&memory, &[2]);
            let background = memory.core().start_compaction(Default::default());
            background.unwrap().wait();
            forget_logically(&memory, &[3]);
            drop(memory);
            memory = open_scrubbing(dir, true);
            memory.forget(&ids(&[4]), &sync_purge()).unwrap();
            if round == 0 && std::env::var_os("WARM_ERASE_CHILD_LOOP").is_none() {
                break;
            }
            seed(&memory, SCRUB_SEEDED);
        }
    }

    fn forget_logically(memory: &Memory, list: &[usize]) {
        let options = ForgetOptions {
            purge: false,
            ..ForgetOptions::default()
        };
        memory.forget(&ids(list), &options).unwrap();
    }

    fn scrub_command(dir: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "crash::scrub_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("WARM_SCRUB_CHILD_DIR", dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// Whatever the process was doing when it ended, every file it left that holds the text
    /// of a deleted document is overwritten, not only unlinked, by the next open and
    /// compaction.
    fn assert_next_compaction_overwrites(dir: &Path, context: &str) {
        #[cfg(unix)]
        let held = Held::open(dir);
        let memory = open_scrubbing(dir, true);
        memory.core().compact().unwrap();
        for i in 0..SCRUB_SEEDED {
            if memory.get(&id(i)).unwrap().is_none() {
                assert!(
                    leaks(dir, &token(i)).is_empty(),
                    "{context}: {} remains",
                    id(i)
                );
                #[cfg(unix)]
                assert!(
                    !held.contains(&token(i)),
                    "{context}: {} unlinked, not overwritten",
                    id(i)
                );
            }
        }
    }

    #[test]
    fn a_crash_at_every_point_with_scrubbing_compactions_leaves_nothing_unscrubbed() {
        let work = tempfile::tempdir().unwrap();
        let trace = work.path().join("trace");
        let count = work.path().join("count");
        let status = scrub_command(&count)
            .env("WARM_FAILPOINT_TRACE", &trace)
            .status()
            .unwrap();
        assert!(status.success());
        assert_next_compaction_overwrites(&count, "no crash");
        let points = std::fs::read_to_string(&trace).unwrap();
        assert!(points.lines().any(|p| p == "text-retired"), "{points}");
        let stride: usize = std::env::var("WARM_CRASH_STRIDE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5);
        let mut cut = 0;
        for k in (1..=points.lines().count()).step_by(stride) {
            let dir = work.path().join(format!("run{k}"));
            let status = scrub_command(&dir)
                .env("WARM_FAILPOINT", format!("exit@{k}"))
                .status()
                .unwrap();
            if status.success() {
                continue;
            }
            assert_eq!(
                status.code(),
                Some(writerslogic_warm::core::failpoint::EXIT_CODE),
                "exit@{k}"
            );
            cut += 1;
            assert_next_compaction_overwrites(&dir, &format!("exit@{k}"));
            std::fs::remove_dir_all(&dir).unwrap();
        }
        assert!(cut > 0);
    }

    /// The same, ending the process with a kill at times that are not tied to any step.
    #[test]
    fn a_killed_process_with_scrubbing_compactions_leaves_nothing_unscrubbed() {
        let trials: u64 = std::env::var("WARM_KILL_TRIALS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(10);
        for trial in 0..trials {
            let work = tempfile::tempdir().unwrap();
            let dir = work.path().join("store");
            let mut child = scrub_command(&dir)
                .env("WARM_ERASE_CHILD_LOOP", "1")
                .spawn()
                .unwrap();
            let delay = 40 + trial.wrapping_mul(37) % 400;
            std::thread::sleep(std::time::Duration::from_millis(delay));
            child.kill().unwrap();
            child.wait().unwrap();
            if dir.join("store.json").exists() {
                assert_next_compaction_overwrites(&dir, &format!("trial {trial}"));
            }
        }
    }
}

/// Files holding all of `needle`; default turn ids share their first ten bytes, which is all
/// `leaks` matches.
fn holding(dir: &Path, needle: &str) -> Vec<std::path::PathBuf> {
    files(dir)
        .into_iter()
        .filter(|path| {
            std::fs::read(path)
                .is_ok_and(|bytes| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
        })
        .collect()
}

#[test]
fn forgotten_turns_leave_no_text_id_or_session() {
    // (checkpointed before the forget, synchronous purge)
    for (checkpointed, synchronous) in [(false, true), (true, true), (false, false)] {
        let dir = tempfile::tempdir().unwrap();
        let memory = open(dir.path()).unwrap();
        seed(&memory, 2);
        let session = token(200);
        let explicit = token(201);
        let out = memory
            .remember_conversation(TurnBatch {
                session_id: session.clone(),
                start_position: None,
                turns: [(100, None), (101, Some(explicit.clone())), (102, None)]
                    .map(|(i, id)| TurnItem {
                        text: text(i),
                        id,
                        ..TurnItem::default()
                    })
                    .into(),
            })
            .unwrap();
        if checkpointed {
            memory.core().compact().unwrap();
        }
        for needle in [&session, &explicit, &token(100), &token(101), &out[0].id] {
            assert!(
                !holding(dir.path(), needle).is_empty(),
                "{needle} not written"
            );
        }
        let options = ForgetOptions {
            synchronous,
            ..ForgetOptions::default()
        };
        let gone = |memory: &Memory, wanted: &[&str], when: &str| {
            if !synchronous {
                memory.core().compact().unwrap();
            }
            for needle in wanted {
                let found = holding(dir.path(), needle);
                assert!(found.is_empty(), "{needle} present {when}: {found:?}");
            }
        };
        let forget = |ids: Vec<String>| {
            memory.forget(&ForgetScope::Ids { ids }, &options).unwrap();
        };
        forget(vec![out[1].id.clone()]);
        gone(&memory, &[&token(101), &explicit], "after the middle turn");
        forget(vec![out[0].id.clone()]);
        gone(&memory, &[&token(100), &out[0].id], "after the first turn");
        forget(vec![out[2].id.clone()]);
        let all = [
            session.clone(),
            explicit.clone(),
            token(100),
            token(101),
            token(102),
            out[0].id.clone(),
            out[2].id.clone(),
        ];
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        gone(&memory, &all, "after the last turn");
        drop(memory);
        let memory = open(dir.path()).unwrap();
        gone(&memory, &all, "after reopen");
        assert!(memory.get(&id(1)).unwrap().is_some());
    }
}

/// The reserved keys `warm-mcp` writes for a turn are document metadata; deleting the
/// document and scrubbing leaves none of the session or the text.
#[test]
fn deleted_turn_metadata_is_scrubbed() {
    for checkpointed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let memory = open(dir.path()).unwrap();
        let core = memory.core();
        let session = token(300);
        let document = serde_json::from_value(serde_json::json!({
            "id": "turn", "text": text(301),
            "metadata": {"hms.role": "user", "hms.session": session, "hms.position": 0.0},
        }))
        .unwrap();
        core.write_batch(vec![writerslogic_warm::BatchOp::Memorize { document }])
            .unwrap();
        if checkpointed {
            core.compact().unwrap();
        }
        assert!(!holding(dir.path(), &session).is_empty(), "not written");
        assert!(core.delete_document("turn").unwrap());
        core.compact_scrubbing().unwrap();
        for needle in [&session, &token(301)] {
            let found = holding(dir.path(), needle);
            assert!(found.is_empty(), "{needle} present: {found:?}");
        }
        drop(memory);
        open(dir.path()).unwrap();
        assert!(
            holding(dir.path(), &session).is_empty(),
            "back after reopen"
        );
    }
}

/// Every file of the store, held open so that what a call wrote to a file it then unlinked
/// can still be read.
#[cfg(unix)]
struct Held(Vec<std::fs::File>);

#[cfg(unix)]
impl Held {
    fn open(dir: &Path) -> Self {
        Self(
            files(dir)
                .iter()
                .map(|path| std::fs::File::open(path).unwrap())
                .collect(),
        )
    }

    /// Whether any held file, unlinked or not, contains the start of `needle`.
    fn contains(&self, needle: &str) -> bool {
        use std::os::unix::fs::FileExt;
        let fragment = &needle.as_bytes()[..needle.len().min(10)];
        self.0.iter().any(|file| {
            let mut bytes = vec![0; file.metadata().unwrap().len() as usize];
            file.read_exact_at(&mut bytes, 0).unwrap();
            bytes.windows(fragment.len()).any(|w| w == fragment)
        })
    }
}

#[cfg(unix)]
#[test]
fn a_background_compaction_overwrites_what_a_waiting_purge_covers() {
    let dir = tempfile::tempdir().unwrap();
    let memory = open(dir.path()).unwrap();
    seed(&memory, 4);
    memory
        .forget(&ids(&[0]), &ForgetOptions::default())
        .unwrap();
    let held = Held::open(dir.path());
    assert!(held.contains(&token(0)), "the journal keeps the frame");

    let report = memory
        .core()
        .start_compaction(writerslogic_warm::CompactionOptions {
            // The checkpoint of so small a store is larger than its journal.
            require_reclaim: false,
            ..Default::default()
        })
        .unwrap()
        .wait();
    assert!(report.published, "{report:?}");
    assert!(
        !held.contains(&token(0)),
        "the replaced generation was unlinked without being overwritten"
    );
}

/// Without `scrub_every_compaction` an ordinary compaction unlinks the generation it
/// replaces as it is, and no later purge can reach it. With it, the generation is zeroed.
#[cfg(unix)]
#[test]
fn only_scrub_every_compaction_overwrites_what_an_earlier_compaction_replaced() {
    for scrub in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let memory = open_scrubbing(dir.path(), scrub);
        seed(&memory, 4);
        let held = Held::open(dir.path());
        memory.core().compact().unwrap();
        let report = memory.forget(&ids(&[0]), &sync_purge()).unwrap();
        assert!(report.purged);
        assert!(leaks(dir.path(), &token(0)).is_empty());
        assert_eq!(held.contains(&token(0)), !scrub, "scrub={scrub}");
    }
}

/// A purge rewrites the text cache, which holds the live documents too. With
/// `scrub_every_compaction` the replaced cache is zeroed, so a later purge of one of those
/// documents has nothing left behind in it.
#[cfg(unix)]
#[test]
fn only_scrub_every_compaction_overwrites_the_text_cache_a_purge_replaces() {
    for scrub in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let memory = open_scrubbing(dir.path(), scrub);
        seed(&memory, 4);
        let cache = std::fs::File::open(dir.path().join("documents.text")).unwrap();
        let held = Held(vec![cache]);
        memory.forget(&ids(&[1]), &sync_purge()).unwrap();
        memory.forget(&ids(&[0]), &sync_purge()).unwrap();
        assert_eq!(held.contains(&token(0)), !scrub, "scrub={scrub}");
        assert!(memory.get(&id(2)).unwrap().is_some());
        assert!(!dir.path().join("documents.text.retired").exists());
    }
}

/// The scrub refuses a file with another link, so a hard-linked copy of the store (`cp -al`,
/// `rsync --link-dest`) makes a purge fail and stay pending.
#[cfg(unix)]
#[test]
fn a_hard_linked_segment_leaves_the_purge_pending() {
    let dir = tempfile::tempdir().unwrap();
    let copy = tempfile::tempdir().unwrap();
    let memory = open(dir.path()).unwrap();
    seed(&memory, 4);
    let segment = files(dir.path())
        .into_iter()
        .find(|p| p.file_name().unwrap().to_string_lossy() == "seg_0.bin")
        .unwrap();
    std::fs::hard_link(&segment, copy.path().join("seg_0.bin")).unwrap();
    assert!(memory.forget(&ids(&[0]), &sync_purge()).is_err());
    assert!(memory.core().purge_status().pending > 0);
}
