// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! Writes one plaintext store for one case of the raw-image deletion measurement, run by
//! `scripts/deletion-semantics-raw-image.sh`:
//!
//! `cargo run --release --example deletion_semantics_blocks -- <mount> <case>`
//!
//! The store holds a record to delete and a record to keep. The process prints `seeded` once
//! both are written, waits for a line on standard input (the script scans the image then),
//! runs the case's calls and exits. A case whose name ends in `+scrub` opens the store with
//! `WarmConfig::scrub_every_compaction`. Nothing here asserts: the scan is the result.
//!
//! `-- cost <dir> <records>` measures what that option costs instead: the time of `compact`
//! and of closing and reopening a store of that many records under `<dir>`, without and with it.

use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use writerslogic_warm::core::memory_api::*;
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{CompactionOptions, WarmCore};

/// Purges a default `forget` leaves waiting before one call scrubs them all.
const BATCH: usize = 64;

fn open(dir: &Path, scrub: bool) -> anyhow::Result<Memory> {
    let mut config = WarmConfig::unencrypted();
    config.scrub_every_compaction = scrub; // option
    let dir = Some(dir.display().to_string());
    Ok(Memory::new(Arc::new(WarmCore::new(
        4096,
        dir,
        Some(config),
    )?)))
}

fn remember(memory: &Memory, id: &str, text: &str) -> anyhow::Result<()> {
    memory.remember(RememberInput {
        id: Some(id.into()),
        text: text.into(),
        ..RememberInput::default()
    })?;
    Ok(())
}

fn forget(memory: &Memory, id: &str, purge: bool, synchronous: bool) -> anyhow::Result<()> {
    memory.forget(
        &ForgetScope::Ids {
            ids: vec![id.into()],
        },
        &ForgetOptions {
            purge,
            synchronous,
            ..ForgetOptions::default()
        },
    )?;
    Ok(())
}

/// Median of seven `compact` calls, each after one more record, and of seven reopenings.
fn cost(dir: &Path, records: usize) -> anyhow::Result<()> {
    const ROUNDS: usize = 7;
    let filler = "ordinary words that make up one record of about a kilobyte ".repeat(17);
    for scrub in [false, true] {
        let store = dir.join(format!("cost-{records}-{scrub}"));
        let mut memory = open(&store, scrub)?;
        for start in (0..records).step_by(1000) {
            memory.remember_many(
                (start..(start + 1000).min(records))
                    .map(|i| RememberInput {
                        id: Some(format!("r{i}")),
                        text: format!("record {i} {filler}"),
                        ..RememberInput::default()
                    })
                    .collect(),
            )?;
        }
        memory.core().compact()?;
        let (mut compactions, mut reopens) = (Vec::new(), Vec::new());
        for round in 0..ROUNDS {
            remember(&memory, &format!("extra{round}"), &filler)?;
            let started = Instant::now();
            memory.core().compact()?;
            compactions.push(started.elapsed().as_secs_f64() * 1e3);
            let started = Instant::now();
            drop(memory);
            memory = open(&store, scrub)?;
            reopens.push(started.elapsed().as_secs_f64() * 1e3);
        }
        compactions.sort_by(f64::total_cmp);
        reopens.sort_by(f64::total_cmp);
        println!(
            "records={records} scrub_every_compaction={scrub} store_bytes={} \
             compact_ms median={:.1} min={:.1} max={:.1} reopen_ms median={:.1} min={:.1} max={:.1}",
            bytes(&store)?,
            compactions[ROUNDS / 2],
            compactions[0],
            compactions[ROUNDS - 1],
            reopens[ROUNDS / 2],
            reopens[0],
            reopens[ROUNDS - 1],
        );
        drop(memory);
        std::fs::remove_dir_all(&store)?;
    }
    Ok(())
}

/// Allocated length of every file under `dir`.
fn bytes(dir: &Path) -> std::io::Result<u64> {
    std::fs::read_dir(dir)?.try_fold(0, |total, entry| {
        let entry = entry?;
        let meta = entry.metadata()?;
        Ok(total
            + if meta.is_dir() {
                bytes(&entry.path())?
            } else {
                meta.len()
            })
    })
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [mode, dir, records] = &args[..] {
        anyhow::ensure!(mode == "cost", "unknown mode {mode}");
        return cost(Path::new(dir), records.parse()?);
    }
    let [mount, case] = &args[..] else {
        anyhow::bail!("usage: deletion_semantics_blocks <mount> <case>");
    };
    let (name, scrub) = match case.strip_suffix("+scrub") {
        Some(name) => (name, true),
        None => (case.as_str(), false),
    };
    let tag: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
    let tag = format!("{tag}{}", if scrub { "scrub" } else { "" });
    let dir = Path::new(mount).join("store");
    let mut memory = open(&dir, scrub)?;
    // Records written first and deleted after the earlier compaction, so that what the purge
    // rewrites is smaller than what that compaction freed and does not simply reuse it.
    let bulk = if name.ends_with("-bulk") { 512 } else { 0 };
    let filler = "filler words that pad the journal ".repeat(64);
    for i in 0..bulk {
        remember(&memory, &format!("bulk{i}"), &filler)?;
    }
    remember(
        &memory,
        "keep",
        &format!("survivor note zqrawk{tag}keepxx stays"),
    )?;
    remember(
        &memory,
        "secret",
        &format!("private note zqrawm{tag}markerxx goes"),
    )?;
    for i in 0..BATCH {
        remember(
            &memory,
            &format!("other{i}"),
            &format!("unrelated note number {i}"),
        )?;
    }
    println!("seeded");
    std::io::stdout().flush()?;
    std::io::stdin().lock().read_line(&mut String::new())?;

    let drop_bulk = |memory: &Memory| {
        (0..bulk).try_for_each(|i| forget(memory, &format!("bulk{i}"), false, false))
    };
    match name.strip_suffix("-bulk").unwrap_or(name) {
        "logical" => forget(&memory, "secret", false, false)?,
        "logical-compact" => {
            forget(&memory, "secret", false, false)?;
            memory.core().compact()?;
        }
        "logical-compact-scrubbing" => {
            forget(&memory, "secret", false, false)?;
            memory.core().compact_scrubbing()?;
        }
        "deferred" => forget(&memory, "secret", true, false)?,
        "deferred-compact" => {
            forget(&memory, "secret", true, false)?;
            memory.core().compact()?;
        }
        "deferred-compact-scrubbing" => {
            forget(&memory, "secret", true, false)?;
            memory.core().compact_scrubbing()?;
        }
        "deferred-reopen" => {
            forget(&memory, "secret", true, false)?;
            drop(memory);
            memory = open(&dir, scrub)?;
        }
        "deferred-63" | "deferred-64" => {
            let total: usize = name["deferred-".len()..].parse()?;
            forget(&memory, "secret", true, false)?;
            for i in 1..total {
                forget(&memory, &format!("other{i}"), true, false)?;
            }
        }
        // A background compaction runs while the purge waits, then the call that ends it.
        "deferred-background-scrubbing" => {
            forget(&memory, "secret", true, false)?;
            memory
                .core()
                .start_compaction(CompactionOptions::default())?
                .wait();
            drop_bulk(&memory)?;
            memory.core().compact_scrubbing()?;
        }
        "synchronous" => forget(&memory, "secret", true, true)?,
        "compact-then-synchronous" => {
            memory.core().compact()?;
            drop_bulk(&memory)?;
            forget(&memory, "secret", true, true)?;
        }
        "checkpoint-then-synchronous" => {
            // Enough journal for closing to write a checkpoint.
            let filler = "filler words that pad the journal ".repeat(512);
            for i in 0..32 {
                remember(&memory, &format!("filler{i}"), &filler)?;
            }
            drop(memory);
            memory = open(&dir, scrub)?;
            forget(&memory, "secret", true, true)?;
        }
        "reopen-then-synchronous" => {
            drop(memory);
            memory = open(&dir, scrub)?;
            forget(&memory, "secret", true, true)?;
        }
        // An earlier purge of another record, then the purge of this one.
        "synchronous-twice" => {
            forget(&memory, "other0", true, true)?;
            forget(&memory, "secret", true, true)?;
        }
        _ => anyhow::bail!("unknown case {name}"),
    }
    // Exit with the store open, so that closing runs nothing after the case's calls.
    std::mem::forget(memory);
    Ok(())
}
