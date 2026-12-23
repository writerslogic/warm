// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
// Separate test target, outside integration_tests: arms process-wide failpoints that would fire in unrelated tests sharing the process.

//! ENOSPC and EIO at every durability point (see `core::failpoint`), in process.
//!
//! The same workload as `tests/crash_harness.rs` runs with the n-th durability point failing,
//! once (a transient error) or from then on (a disk that stays full or broken). The
//! operation that hit the error may fail; every operation that returned `Ok` must be on disk
//! after the store is reopened, and the failed one must be whole or absent.
//!
//! The failpoint state is process global, so the tests here take turns.
#![cfg(feature = "failpoints")]

mod erase_common;

use erase_common::*;
use writerslogic_warm::core::failpoint::{arm, disarm, hits, Fault};
use writerslogic_warm::core::memory_api::*;

const OPS: usize = 14;

static FAILPOINTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs the plan with the current failpoint arming; returns the acknowledged prefix and the
/// failed operations.
fn run(dir: &std::path::Path, stop_at_first_error: bool) -> (Vec<Op>, Vec<Op>) {
    let (mut acked, mut failed) = (Vec::new(), Vec::new());
    let Ok(memory) = open(dir) else {
        return (acked, failed);
    };
    for op in plan(OPS) {
        match apply(&memory, op) {
            Ok(()) => acked.push(op),
            Err(_) => {
                failed.push(op);
                if stop_at_first_error {
                    break;
                }
            }
        }
    }
    (acked, failed)
}

#[test]
fn acknowledged_operations_survive_enospc_and_eio_at_every_point() {
    let _turn = FAILPOINTS.lock().unwrap_or_else(|e| e.into_inner());
    let work = tempfile::tempdir().unwrap();
    // Count the points with a fault that never fires.
    arm(Fault::Io, u64::MAX, false);
    let (acked, failed) = run(&work.path().join("count"), true);
    assert!(failed.is_empty() && acked.len() == plan(OPS).len());
    let total = hits();
    disarm();
    assert!(total > 50, "{total}");
    let stride: u64 = std::env::var("WARM_FAULT_STRIDE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8);
    let mut injected = 0;
    for (fault, label) in [(Fault::NoSpace, "enospc"), (Fault::Io, "eio")] {
        for sticky in [false, true] {
            for k in (1..=total).step_by(stride as usize) {
                let dir = work.path().join(format!("{label}-{sticky}-{k}"));
                arm(fault, k, sticky);
                let (acked, failed) = run(&dir, sticky);
                // The disk stays broken through the close, as it would in life.
                let seen = hits();
                disarm();
                if failed.is_empty() && seen < k {
                    continue;
                }
                injected += 1;
                let context = format!(
                    "{label} sticky={sticky} at point {k}, acked {}",
                    acked.len()
                );
                check_reopened(&dir, &acked, &failed, &context);
                std::fs::remove_dir_all(&dir).unwrap();
            }
        }
    }
    assert!(injected as u64 >= total / stride, "{injected}");
}

fn run_turns(dir: &std::path::Path, stop_at_first_error: bool) -> (Vec<usize>, Vec<usize>) {
    let (mut acked, mut failed) = (Vec::new(), Vec::new());
    let Ok(memory) = open(dir) else {
        return (acked, failed);
    };
    for step in 0..TURN_STEPS {
        match apply_turn_step(&memory, step) {
            Ok(()) => acked.push(step),
            Err(_) => {
                failed.push(step);
                if stop_at_first_error {
                    break;
                }
            }
        }
    }
    (acked, failed)
}

#[test]
fn conversation_batches_survive_enospc_and_eio_at_every_point() {
    let _turn = FAILPOINTS.lock().unwrap_or_else(|e| e.into_inner());
    let work = tempfile::tempdir().unwrap();
    arm(Fault::Io, u64::MAX, false);
    let (acked, failed) = run_turns(&work.path().join("count"), true);
    let total = hits();
    disarm();
    assert!(failed.is_empty() && acked.len() == TURN_STEPS);
    let stride: u64 = std::env::var("WARM_FAULT_STRIDE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8);
    for (fault, label) in [(Fault::NoSpace, "enospc"), (Fault::Io, "eio")] {
        for sticky in [false, true] {
            for k in (1..=total).step_by(stride as usize) {
                let dir = work.path().join(format!("{label}-{sticky}-{k}"));
                arm(fault, k, sticky);
                let (acked, failed) = run_turns(&dir, sticky);
                let seen = hits();
                disarm();
                if failed.is_empty() && seen < k {
                    continue;
                }
                let context = format!("{label} sticky={sticky} at point {k}");
                check_turns(&dir, &acked, &failed, &context);
                std::fs::remove_dir_all(&dir).unwrap();
            }
        }
    }
}

fn lineage_store(dir: &std::path::Path) -> Memory {
    let memory = open(dir).unwrap();
    let fact = |id: &str, from: &[&str]| RememberInput {
        id: Some(id.into()),
        text: format!("zyxmarker {id} K9931"),
        derived_from: (!from.is_empty()).then(|| from.iter().map(|s| s.to_string()).collect()),
        ..RememberInput::default()
    };
    memory
        .remember_many(vec![
            fact("source", &[]),
            fact("first", &["source"]),
            fact("second", &["first"]),
        ])
        .unwrap();
    memory
}

fn forget_source(memory: &Memory, residual_check: bool) -> anyhow::Result<ForgetReport> {
    memory.forget(
        &ForgetScope::Ids {
            ids: vec!["source".into()],
        },
        &ForgetOptions {
            include_derived: true,
            residual_check,
            ..sync_purge()
        },
    )
}

#[test]
fn a_repeat_in_the_same_process_erases_what_a_failed_purge_left() {
    let _turn = FAILPOINTS.lock().unwrap_or_else(|e| e.into_inner());
    let work = tempfile::tempdir().unwrap();
    let memory = lineage_store(&work.path().join("count"));
    arm(Fault::Io, u64::MAX, false);
    forget_source(&memory, false).unwrap();
    let total = hits();
    disarm();
    drop(memory);
    for k in 1..=total {
        let dir = work.path().join(format!("run{k}"));
        let memory = lineage_store(&dir);
        arm(Fault::Io, k, false);
        let outcome = forget_source(&memory, false);
        disarm();
        if outcome.is_ok() || memory.core().has_document("source") {
            continue;
        }
        if let Ok(report) = forget_source(&memory, false) {
            assert!(report.purged, "point {k}: {report:?}");
            assert_eq!(leaks(&dir, "zyxmarker"), Vec::<String>::new(), "point {k}");
        }
    }
}

#[test]
fn a_residual_check_that_fails_reports_it_and_the_removal_stands() {
    let _turn = FAILPOINTS.lock().unwrap_or_else(|e| e.into_inner());
    let work = tempfile::tempdir().unwrap();
    let memory = lineage_store(&work.path().join("count"));
    arm(Fault::Io, u64::MAX, false);
    forget_source(&memory, true).unwrap();
    let total = hits();
    disarm();
    drop(memory);
    let mut incomplete = 0;
    for k in 1..=total {
        let memory = lineage_store(&work.path().join(format!("run{k}")));
        arm(Fault::Io, k, false);
        let outcome = forget_source(&memory, true);
        disarm();
        if let Ok(report) = outcome {
            assert!(!memory.core().has_document("source"), "point {k}");
            if report.residual.is_none() {
                assert!(report.residual_truncated, "point {k}: {report:?}");
                incomplete += 1;
            }
        }
    }
    assert!(incomplete > 0, "no failure reached the residual check");
}

#[test]
fn a_cascading_forget_survives_enospc_and_eio_at_every_point() {
    let _turn = FAILPOINTS.lock().unwrap_or_else(|e| e.into_inner());
    let ids = ["source", "first", "second"];
    let build = |dir: &std::path::Path| {
        let memory = open(dir).unwrap();
        let fact = |id: &str, from: &[&str]| RememberInput {
            id: Some(id.into()),
            text: format!("zyxmarker {id}"),
            derived_from: (!from.is_empty()).then(|| from.iter().map(|s| s.to_string()).collect()),
            ..RememberInput::default()
        };
        memory
            .remember_many(vec![
                fact("source", &[]),
                fact("first", &["source"]),
                fact("second", &["first"]),
            ])
            .unwrap();
        memory
    };
    let cascade = |memory: &Memory| {
        memory.forget(
            &ForgetScope::Ids {
                ids: vec!["source".into()],
            },
            &ForgetOptions {
                include_derived: true,
                ..sync_purge()
            },
        )
    };
    let work = tempfile::tempdir().unwrap();
    let memory = build(&work.path().join("count"));
    arm(Fault::Io, u64::MAX, false);
    cascade(&memory).unwrap();
    let total = hits();
    disarm();
    drop(memory);
    for (fault, label) in [(Fault::NoSpace, "enospc"), (Fault::Io, "eio")] {
        for sticky in [false, true] {
            for k in 1..=total {
                let dir = work.path().join(format!("{label}-{sticky}-{k}"));
                let memory = build(&dir);
                arm(fault, k, sticky);
                let outcome = cascade(&memory);
                disarm();
                drop(memory);
                let context = format!("{label} sticky={sticky} at point {k}");
                let memory = open(&dir).unwrap();
                let left = ids
                    .iter()
                    .filter(|id| memory.core().has_document(id))
                    .count();
                assert!(left == 0 || left == 3, "{context}: {left} left");
                if outcome.is_ok() {
                    assert_eq!(left, 0, "{context}");
                }
                cascade(&memory).unwrap();
                drop(memory);
                assert!(leaks(&dir, "zyxmarker").is_empty(), "{context}");
                std::fs::remove_dir_all(&dir).unwrap();
            }
        }
    }
}
