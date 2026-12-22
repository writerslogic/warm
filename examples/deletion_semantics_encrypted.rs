// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! What a holder of an encrypted store's directory can read without the key.
//!
//! `cargo run --release --features security --example deletion_semantics_encrypted`
//!
//! One marked record and 300 filler records go into an encrypted store whose master key is kept
//! outside the directory, and into a plaintext store as the control for the scan. Prints which
//! markers appear in which file, every file's size, the files that are plain text, how sizes
//! move when one record is added or forgotten, and what opening without the right key returns.
//! Nothing here asserts: the output is the result. Companion of `deletion_semantics.rs`; the
//! recorded output is explained in `docs/reference/deletion-semantics.md`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use writerslogic_warm::core::memory_api::*;
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::WarmCore;

const DIM: u32 = 4096;
const FILLER: usize = 300;

/// One marker per field of the marked record. Letters only, so each is one token.
const TEXT: &str = "zqtextkorvanthelm";
const ID: &str = "zqidbrenlowick";
const SUBJECT: &str = "zqsubjectharthgam";
const URI: &str = "zqurimudrinvex";
const META_KEY: &str = "zqkeyfalderwin";
const META_VALUE: &str = "zqvaluestrobenk";

/// Bytes dropped from the front of a marker before scanning: a front-coded dictionary stores a
/// term without the bytes it shares with the term sorted before it (here at most `zq`).
const SHARED: usize = 2;

fn open(dir: &Path, config: WarmConfig) -> anyhow::Result<Memory> {
    let core = WarmCore::new(DIM, Some(dir.display().to_string()), Some(config))?;
    Ok(Memory::new(Arc::new(core)).with_clock(Arc::new(ManualClock::new(1))))
}

/// The encrypted default with the master key at `key`.
fn with_key(key: &Path) -> WarmConfig {
    let mut config = WarmConfig::default();
    config.security.master_key_file = Some(key.display().to_string());
    config
}

fn with_passphrase(passphrase: &str) -> WarmConfig {
    let mut config = WarmConfig::default();
    config.security.encryption_enabled = true;
    config.security.encryption_passphrase = Some(passphrase.into());
    config
}

fn filler(i: usize) -> RememberInput {
    RememberInput {
        id: Some(format!("f{i}")),
        text: format!(
            "note {i}: the invoice review moved to week {} after the budget meeting",
            i % 52
        ),
        ..Default::default()
    }
}

fn seed(dir: &Path, config: WarmConfig) -> anyhow::Result<()> {
    let memory = open(dir, config)?;
    for i in 0..FILLER {
        memory.remember(filler(i))?;
    }
    memory.remember(RememberInput {
        id: Some(ID.into()),
        text: format!("the recovery phrase for the vault is {TEXT}"),
        subject: Some(SUBJECT.into()),
        source_uri: Some(format!("https://example.com/{URI}")),
        metadata: Some(serde_json::json!({ META_KEY: META_VALUE })),
        ..Default::default()
    })?;
    Ok(())
}

/// The files under `dir` by relative path, with the unique part of a generation's name removed
/// so that two copies of a store compare. `.hms.lock` is left out: it holds the pid of the last
/// writer, so its bytes and size differ between runs.
fn files(dir: &Path) -> anyhow::Result<BTreeMap<String, Vec<u8>>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> anyhow::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.ends_with(".hms.lock") {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out)?;
            } else {
                let name = path
                    .strip_prefix(root)?
                    .iter()
                    .map(|part| part.to_string_lossy())
                    .map(|part| match part.starts_with("gen-") {
                        true => "gen-*".into(),
                        false => part,
                    })
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(name, std::fs::read(&path)?);
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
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

/// Payload lengths of the journal frames, read from the 16-byte frame headers
/// (`[crc32, raw length, stored length, version]`, little-endian `u32`s). No key is involved.
fn frames(files: &BTreeMap<String, Vec<u8>>) -> Vec<usize> {
    let mut out = Vec::new();
    for (_, bytes) in files.iter().filter(|(name, _)| name.contains("/seg_")) {
        let mut at = 0;
        while let Some(header) = bytes.get(at..at + 16) {
            let word = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap()) as usize;
            let stored = word(8);
            if word(4) == 0 || stored == 0 || at + 16 + stored > bytes.len() {
                break;
            }
            out.push(stored);
            at += 16 + stored;
        }
    }
    out
}

fn total(files: &BTreeMap<String, Vec<u8>>) -> usize {
    files.values().map(Vec::len).sum()
}

fn print_markers(files: &BTreeMap<String, Vec<u8>>) {
    for (field, marker) in [
        ("text", TEXT),
        ("record id", ID),
        ("subject", SUBJECT),
        ("source URI", URI),
        ("metadata key", META_KEY),
        ("metadata value", META_VALUE),
        ("filler id 'f123'", "__f123"),
        ("filler word 'invoic'", "__invoic"),
    ] {
        let needle = &marker.as_bytes()[SHARED..];
        let found: Vec<_> = files
            .iter()
            .filter(|(_, bytes)| bytes.windows(needle.len()).any(|w| w == needle))
            .map(|(name, _)| name)
            .collect();
        println!("  {field:<21}: {found:?}");
    }
}

/// Prints the files that are plain text, whole.
fn print_plain<'a>(files: impl Iterator<Item = (&'a String, &'a Vec<u8>)>) {
    for (name, bytes) in files {
        match std::str::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => println!("  {name}: {}", text.trim_end()),
            _ => {}
        }
    }
}

/// Opens a fresh copy of `store` with `config` and prints how that ends.
fn try_open(label: &str, store: &Path, work: &Path, config: WarmConfig) -> anyhow::Result<()> {
    let copy = work.join("attempt");
    copy_dir(store, &copy)?;
    let outcome = match open(&copy, config) {
        Ok(memory) => format!(
            "OPENED, text = {:?}",
            memory.get(ID)?.and_then(|fact| fact.text)
        ),
        Err(error) => format!("refused: {error:#}").replace(&work.display().to_string(), "<work>"),
    };
    println!("  {label:<34}: {outcome}");
    std::fs::remove_dir_all(&copy)?;
    Ok(())
}

fn run(work: &Path) -> anyhow::Result<()> {
    let key = work.join("keys/master.key");
    let store = work.join("encrypted");
    seed(&store, with_key(&key))?;
    let control = work.join("plaintext");
    seed(&control, WarmConfig::unencrypted())?;

    println!("== EXPERIMENT 5: an encrypted store read without its key ==");
    println!(
        "{FILLER} filler facts + 1 marked fact; master key kept outside the store directory\n"
    );

    println!("[A] files that hold each marker as raw bytes: plaintext control");
    print_markers(&files(&control)?);
    println!("[A] files that hold each marker as raw bytes: encrypted store");
    let base = files(&store)?;
    print_markers(&base);

    println!(
        "\n[B] file names and sizes of the encrypted store, closed (and .hms.lock, not listed: it"
    );
    println!("    holds the last writer's pid in plain text)");
    for (name, bytes) in &base {
        println!("  {:>8}  {name}", bytes.len());
    }
    println!("  {:>8}  total in {} files", total(&base), base.len());
    let lengths = frames(&base);
    println!(
        "  journal frame headers are readable: {} frames, {} payload bytes, last frame {:?}",
        lengths.len(),
        lengths.iter().sum::<usize>(),
        lengths.last()
    );

    println!("\n[C] files of the encrypted store that are plain text");
    print_plain(base.iter());

    println!("\n[D] change against the closed store above, each on its own copy, closed again");
    type Step = fn(&Path, &Path) -> anyhow::Result<()>;
    let steps: [(&str, Step); 6] = [
        ("open and close, no write", |dir, key| {
            open(dir, with_key(key)).map(drop)
        }),
        ("add one record, 34 bytes of text", |dir, key| {
            add(&open(dir, with_key(key))?, 5)
        }),
        ("add one record, 1689 bytes of text", |dir, key| {
            add(&open(dir, with_key(key))?, 200)
        }),
        ("forget the marked record (default)", |dir, key| {
            forget(&open(dir, with_key(key))?, ForgetOptions::default())
        }),
        ("the same, then the next open", |dir, key| {
            forget(&open(dir, with_key(key))?, ForgetOptions::default())?;
            open(dir, with_key(key)).map(drop)
        }),
        ("forget it with synchronous: true", |dir, key| {
            let options = ForgetOptions {
                synchronous: true,
                ..Default::default()
            };
            forget(&open(dir, with_key(key))?, options)
        }),
    ];
    for (label, step) in steps {
        let copy = work.join("step");
        copy_dir(&store, &copy)?;
        step(&copy, &key)?;
        let after = files(&copy)?;
        println!(
            "  {label}: total {} -> {} bytes ({:+}), files {} -> {}, frames {} -> {}, last frame {:?}",
            total(&base),
            total(&after),
            total(&after) as i64 - total(&base) as i64,
            base.len(),
            after.len(),
            frames(&base).len(),
            frames(&after).len(),
            frames(&after).last(),
        );
        let names: std::collections::BTreeSet<_> = base.keys().chain(after.keys()).collect();
        for name in names {
            let (old, new) = (base.get(name), after.get(name));
            if old.map(Vec::len) != new.map(Vec::len) {
                let show = |v: Option<&Vec<u8>>| v.map_or("absent".into(), |v| v.len().to_string());
                println!("      {name}: {} -> {}", show(old), show(new));
            }
        }
        std::fs::remove_dir_all(&copy)?;
    }

    println!("\n[E] opening a copy of the directory");
    let wrong = work.join("keys/wrong.key");
    drop(open(&work.join("other"), with_key(&wrong))?); // a valid key, of another store
    try_open("the right key", &store, work, with_key(&key))?;
    try_open("another store's key", &store, work, with_key(&wrong))?;
    try_open("no key", &store, work, WarmConfig::default())?;
    try_open(
        "plaintext requested",
        &store,
        work,
        WarmConfig::unencrypted(),
    )?;
    let passphrase = work.join("passphrase");
    seed(&passphrase, with_passphrase("correct horse"))?;
    try_open(
        "passphrase store, wrong passphrase",
        &passphrase,
        work,
        with_passphrase("wrong horse"),
    )?;
    let default = work.join("default");
    seed(&default, WarmConfig::default())?;
    println!(
        "  a store with no key path configured keeps master.key in its directory: {}",
        default.join("master.key").exists()
    );
    try_open(
        "that directory, nothing else",
        &default,
        work,
        WarmConfig::default(),
    )
}

fn add(memory: &Memory, words: usize) -> anyhow::Result<()> {
    let text: Vec<String> = (0..words).map(|i| format!("added{i}")).collect();
    memory.remember(RememberInput {
        id: Some("added".into()),
        text: text.join(" "),
        ..Default::default()
    })?;
    Ok(())
}

fn forget(memory: &Memory, options: ForgetOptions) -> anyhow::Result<()> {
    memory.forget(
        &ForgetScope::Ids {
            ids: vec![ID.into()],
        },
        &options,
    )?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    // These would override the key locations and the protection the experiment compares.
    for name in [
        "WARM_MASTER_KEY_PATH",
        "HMS_MASTER_KEY_PATH",
        "WARM_ENCRYPTION",
        "HMS_ENCRYPTION",
    ] {
        std::env::remove_var(name);
    }
    let work: PathBuf = std::env::temp_dir().join(format!("warm-exp-e5-{}", std::process::id()));
    std::fs::create_dir_all(&work)?;
    let result = run(&work);
    std::fs::remove_dir_all(&work)?;
    result
}
