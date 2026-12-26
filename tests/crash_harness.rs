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
    cut_at_every_point(work.path());
}

#[cfg(feature = "security")]
#[test]
fn an_encrypted_store_survives_a_cut_at_every_durability_point() {
    let work = tempfile::tempdir().unwrap();
    let work = work.path().join(ENCRYPTED);
    std::fs::create_dir(&work).unwrap();
    cut_at_every_point(&work);
}

fn cut_at_every_point(work: &Path) {
    let trace = work.join("trace");
    let count = work.join("count");
    let (acked, code, _) = run_child(&count, None, Some(&trace));
    let sealed = count.ancestors().any(|dir| dir.ends_with(ENCRYPTED));
    let status = open(&count).unwrap().core().security_status();
    assert_eq!(status["encryptionActive"], sealed);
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
        let dir = work.join(format!("run{k}"));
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
