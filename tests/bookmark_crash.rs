// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
// Separate test target: re-executes this binary by test name to kill a child at a failpoint.

//! Process death and disk faults at every durability point (see `core::failpoint`) of a
//! bookmarked batch, and of what rewrites the store around it: a compaction, a purge and the
//! document image of a fact store. Whatever step was cut, the reopened store has the documents
//! and the bookmark of the same save.
//!
//! Every failpoint is armed in a child, so the tests here can run at the same time.
#![cfg(feature = "failpoints")]

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use writerslogic_warm::core::documents::{EncodeMode, IngestOptions};
use writerslogic_warm::core::failpoint::EXIT_CODE;
use writerslogic_warm::core::memory_api::{Memory, RememberInput};
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{BatchOp, WarmCore};

fn open(dir: &Path) -> anyhow::Result<Arc<WarmCore>> {
    let mut config = WarmConfig::unencrypted();
    config.document_checkpoint.min_journal_bytes = 0;
    let path = Some(dir.display().to_string());
    WarmCore::new(256, path, Some(config)).map(Arc::new)
}

fn put(id: &str, text: String) -> BatchOp {
    let document = serde_json::json!({ "id": id, "text": text });
    BatchOp::Memorize {
        document: serde_json::from_value(document).unwrap(),
    }
}

fn save(core: &WarmCore, n: usize, bookmarked: bool) -> anyhow::Result<()> {
    let ops = vec![
        put("first", format!("save {n}")),
        put("second", format!("save {n}")),
    ];
    let options = IngestOptions {
        encode: EncodeMode::Lexical,
        ..Default::default()
    };
    if bookmarked {
        core.write_batch_bookmarked(ops, &options, format!("save {n}").as_bytes())?;
    } else {
        core.write_batch_with(ops, &options)?;
    }
    Ok(())
}

fn position(core: &WarmCore) -> Option<String> {
    let text = |id: &str| core.get_document(id).unwrap().and_then(|d| d.text);
    let (first, second) = (text("first"), text("second"));
    let bookmark = core.bookmark().map(|b| String::from_utf8(b).unwrap());
    assert_eq!(first, second, "part of a batch");
    assert_eq!(bookmark, first, "the bookmark and the documents disagree");
    bookmark
}

fn seed(dir: &Path, workload: &str) {
    let core = open(dir).unwrap();
    if workload == "image" {
        let fact = RememberInput {
            id: Some("fact".into()),
            text: "a fact keeps the journal".into(),
            ..Default::default()
        };
        Memory::new(core.clone()).remember(fact).unwrap();
    }
    for n in 0..=1 {
        save(&core, n, true).unwrap();
    }
}

fn run(core: &WarmCore, workload: &str) -> anyhow::Result<()> {
    match workload {
        "batch" => save(core, 2, true),
        "unbookmarked" => save(core, 2, false),
        "bookmark-only" => core
            .write_batch_bookmarked(Vec::new(), &Default::default(), b"alone")
            .map(drop),
        "compact" => {
            save(core, 2, true)?;
            core.compact()
        }
        "image" => {
            save(core, 2, true)?;
            core.flush()
        }
        "purge" => {
            let ticket = core.mark_purge_pending()?;
            let gone = ["first", "second"].map(|id| BatchOp::Delete { id: id.into() });
            core.write_batch(gone.into())?;
            core.finish_purge(ticket)
        }
        other => panic!("no workload {other}"),
    }
}

#[test]
fn bookmark_child() {
    let Ok(dir) = std::env::var("WARM_BOOKMARK_DIR") else {
        return;
    };
    let workload = std::env::var("WARM_BOOKMARK_WORKLOAD").unwrap();
    let Ok(core) = open(Path::new(&dir)) else {
        return;
    };
    // Points before this one belong to the open.
    println!("OPENED {}", writerslogic_warm::core::failpoint::hits());
    let result = run(&core, &workload);
    println!("RAN {}", writerslogic_warm::core::failpoint::hits());
    if result.is_ok() {
        println!("ACK");
    }
    if workload == "batch" {
        position(&core);
        println!("WHOLE");
    }
    // Closing would write a checkpoint over what the workload left.
    if std::env::var_os("WARM_BOOKMARK_KILL").is_some() {
        std::process::exit(0);
    }
}

struct Child {
    code: Option<i32>,
    output: String,
}

impl Child {
    fn printed(&self, word: &str) -> Option<&str> {
        let line = self.output.lines().find_map(|line| {
            let at = line.find(word)?;
            Some(line[at + word.len()..].trim())
        });
        line
    }

    fn count(&self, word: &str) -> u64 {
        self.printed(word).unwrap().parse().unwrap()
    }
}

fn child(dir: &Path, workload: &str, failpoint: Option<String>) -> Child {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "bookmark_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("WARM_BOOKMARK_DIR", dir)
        .env("WARM_BOOKMARK_WORKLOAD", workload);
    match failpoint {
        Some(spec) => command.env("WARM_FAILPOINT", spec),
        None => command.env("WARM_BOOKMARK_KILL", "1"),
    };
    let output = command.output().unwrap();
    Child {
        code: output.status.code(),
        output: String::from_utf8_lossy(&output.stdout).into_owned(),
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else if entry.file_name() != ".hms.lock" {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn at_every_point(workload: &str, fault: &str, check: impl Fn(&Child, &WarmCore, &str) + Sync) {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    seed(&base, workload);
    let count = root.path().join("count");
    copy_dir(&base, &count);
    let counted = child(&count, workload, None);
    assert!(counted.printed("ACK").is_some(), "{}", counted.output);
    assert!(counted.count("RAN") > counted.count("OPENED"));

    let next = AtomicU64::new(1);
    let end = AtomicU64::new(u64::MAX);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let point = next.fetch_add(1, Ordering::Relaxed);
                if point > end.load(Ordering::Relaxed) {
                    return;
                }
                let dir = root.path().join(format!("point-{point}"));
                copy_dir(&base, &dir);
                let child = child(&dir, workload, Some(format!("{fault}@{point}")));
                let context = format!("{workload} {fault}@{point}: {}", child.output);
                if fault == "exit" && child.code == Some(0) {
                    end.fetch_min(point, Ordering::Relaxed);
                } else if fault == "exit" {
                    assert_eq!(child.code, Some(EXIT_CODE), "{context}");
                } else {
                    assert_eq!(child.code, Some(0), "{context}");
                    if point >= counted.count("RAN") {
                        end.fetch_min(point, Ordering::Relaxed);
                    }
                }
                check(&child, &open(&dir).expect(&context), &context);
                std::fs::remove_dir_all(&dir).unwrap();
            });
        }
    });
    assert!(end.into_inner() >= counted.count("RAN"));
}

fn old_or_new(child: &Child, core: &WarmCore, context: &str) {
    let position = position(core);
    let acknowledged = child.printed("ACK").is_some();
    assert!(
        position.as_deref() == Some("save 2")
            || (!acknowledged && position.as_deref() == Some("save 1")),
        "{position:?}: {context}"
    );
}

#[test]
fn a_killed_batch_leaves_the_documents_and_the_bookmark_of_one_save() {
    at_every_point("batch", "exit", old_or_new);
}

#[test]
fn a_batch_that_meets_a_disk_fault_moves_both_or_neither() {
    for fault in ["eio", "enospc:sticky"] {
        at_every_point("batch", fault, |child, core, context| {
            old_or_new(child, core, context);
            if child.printed("OPENED").is_some() {
                assert!(child.printed("WHOLE").is_some(), "{context}");
            }
        });
    }
}

#[test]
fn a_killed_compaction_or_checkpoint_keeps_both() {
    at_every_point("compact", "exit", old_or_new);
}

#[test]
fn a_killed_image_write_keeps_both() {
    at_every_point("image", "exit", old_or_new);
}

#[test]
fn a_killed_purge_of_everything_ends_without_a_bookmark() {
    at_every_point("purge", "exit", |child, core, context| {
        if core.document_count() == 0 {
            assert_eq!(core.bookmark(), None, "{context}");
        } else {
            assert!(child.printed("ACK").is_none(), "{context}");
            assert_eq!(position(core).as_deref(), Some("save 1"), "{context}");
        }
    });
}

#[test]
fn a_bookmark_adds_no_durability_point() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    seed(&base, "batch");
    let points = |workload: &str| {
        let dir = root.path().join(workload);
        copy_dir(&base, &dir);
        let child = child(&dir, workload, None);
        child.count("RAN") - child.count("OPENED")
    };
    let plain = points("unbookmarked");
    assert!(plain >= 1);
    assert_eq!(points("batch"), plain);
    assert!(points("bookmark-only") <= plain);
}
