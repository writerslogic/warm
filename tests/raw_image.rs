// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
// Separate test target, outside integration_tests: re-executes this binary by test name and arms process-wide failpoints.

//! Writes the store half of the raw-device erasure check. Linux, and only when run by
//! `scripts/ci/raw-image-erase.sh`, which mounts a file-backed ext4 image at
//! `WARM_RAW_MOUNT`, runs this test for the store named in `WARM_RAW_STORE`, unmounts, and
//! scans the image file for the markers recorded in `WARM_RAW_MARKERS`.
//!
//! Each store gets an image of its own, so that writing one cannot reuse the blocks another
//! freed. In `erased` the marker is forgotten with a synchronous purge. In `crashed` the
//! process is ended at the third durability point of the purge's scrubbing compaction and the
//! store is reopened, which finishes the purge. In `control` the marker is forgotten with
//! `purge: false`; the scan must still find it, which shows the scan can see a remnant at all.
//! Every store also keeps a survivor whose marker must be found.
#![cfg(all(target_os = "linux", feature = "failpoints"))]

mod erase_common;

use erase_common::*;
use std::io::Read;
use std::path::PathBuf;
use writerslogic_warm::core::memory_api::*;

fn marker() -> String {
    let mut bytes = [0u8; 24];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("RAWMARK{hex}")
}

fn remember(memory: &Memory, name: &str, marker: &str) {
    memory
        .remember(RememberInput {
            id: Some(name.into()),
            text: format!("secret {marker} filler words for the {name} record"),
            ..RememberInput::default()
        })
        .unwrap();
}

fn forget(memory: &Memory, name: &str, purge: bool) {
    memory
        .forget(
            &ForgetScope::Ids {
                ids: vec![name.into()],
            },
            &ForgetOptions {
                purge,
                synchronous: purge,
                ..ForgetOptions::default()
            },
        )
        .unwrap();
}

/// Child: ends at the n-th durability point of the purge.
#[test]
fn raw_image_crash_child() {
    let (Ok(dir), Ok(m)) = (
        std::env::var("WARM_RAW_CHILD_DIR"),
        std::env::var("WARM_RAW_CHILD_MARKER"),
    ) else {
        return;
    };
    let memory = open(std::path::Path::new(&dir)).unwrap();
    remember(&memory, "keep", "RAWKEEPCRASHED");
    remember(&memory, "victim", &m);
    // The first half of a purge, committed: marker durable, delete durable, text still in the
    // journal. The process then ends inside the scrubbing compaction.
    memory.core().mark_purge_pending().unwrap();
    forget(&memory, "victim", false);
    writerslogic_warm::core::failpoint::arm(
        writerslogic_warm::core::failpoint::Fault::Exit,
        std::env::var("WARM_RAW_CHILD_POINT")
            .unwrap()
            .parse()
            .unwrap(),
        false,
    );
    memory.core().compact_scrubbing().unwrap();
}

#[test]
fn write_stores_for_the_raw_image_scan() {
    let (Ok(mount), Ok(store), Ok(out)) = (
        std::env::var("WARM_RAW_MOUNT"),
        std::env::var("WARM_RAW_STORE"),
        std::env::var("WARM_RAW_MARKERS"),
    ) else {
        eprintln!("not run under scripts/ci/raw-image-erase.sh");
        return;
    };
    let dir = PathBuf::from(mount).join(&store);
    let secret = marker();
    let (erased, present): (Vec<&str>, Vec<&str>) = match store.as_str() {
        "erased" => {
            let memory = open(&dir).unwrap();
            remember(&memory, "keep", "RAWKEEPERASED");
            remember(&memory, "victim", &secret);
            forget(&memory, "victim", true);
            (vec![&secret], vec!["RAWKEEPERASED"])
        }
        // The purge is cut at its 3rd durability point; the reopen finishes it.
        "crashed" => {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "raw_image_crash_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("WARM_RAW_CHILD_DIR", &dir)
                .env("WARM_RAW_CHILD_MARKER", &secret)
                .env("WARM_RAW_CHILD_POINT", "3")
                .output()
                .unwrap()
                .status;
            assert_eq!(
                status.code(),
                Some(writerslogic_warm::core::failpoint::EXIT_CODE)
            );
            drop(open(&dir).unwrap());
            (vec![&secret], vec!["RAWKEEPCRASHED"])
        }
        "control" => {
            let memory = open(&dir).unwrap();
            remember(&memory, "keep", "RAWKEEPCONTROL");
            remember(&memory, "victim", &secret);
            forget(&memory, "victim", false);
            // Keep the store open so nothing compacts before the scan.
            std::mem::forget(memory);
            (vec![], vec![&secret, "RAWKEEPCONTROL"])
        }
        other => panic!("unknown store {other}"),
    };
    std::fs::write(
        out,
        serde_json::json!({ "erased": erased, "present": present }).to_string(),
    )
    .unwrap();
}
