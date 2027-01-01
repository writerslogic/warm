// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

//! The bookmark of a batch write (`WarmCore::write_batch_bookmarked`): it commits with the
//! batch's operations, survives everything that rewrites or copies the store, and is never ahead
//! of the documents. Process death at each durability point is in `bookmark_crash.rs`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use writerslogic_warm::core::admin::migrate_store;
use writerslogic_warm::core::documents::{BatchTooLarge, EncodeMode, IngestOptions};
use writerslogic_warm::core::engine::Refresh;
use writerslogic_warm::core::format::{verify_path, Verdict, VerifyOptions};
use writerslogic_warm::core::memory_api::{Memory, RememberInput};
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{BatchOp, ReadOnlyError, WarmCore, MAX_BOOKMARK_BYTES};

const DIM: u32 = 256;

fn plain() -> WarmConfig {
    let mut config = WarmConfig::unencrypted();
    config.document_checkpoint.min_journal_bytes = 0;
    config
}

fn configs() -> Vec<(&'static str, WarmConfig)> {
    vec![
        ("plain", plain()),
        #[cfg(feature = "security")]
        ("sealed", {
            let mut config = plain();
            config.security.plaintext = false;
            config.security.encryption_enabled = true;
            config.security.encryption_passphrase = Some("bookmark-test-passphrase".into());
            config
        }),
    ]
}

fn open(dir: &Path, config: &WarmConfig) -> Arc<WarmCore> {
    let path = Some(dir.display().to_string());
    Arc::new(WarmCore::new(DIM, path, Some(config.clone())).unwrap())
}

fn open_reader(dir: &Path, config: &WarmConfig) -> WarmCore {
    let path = Some(dir.display().to_string());
    WarmCore::open_read_only(DIM, path, Some(config.clone())).unwrap()
}

fn put(id: &str, text: &str) -> BatchOp {
    let document = serde_json::json!({ "id": id, "text": text });
    BatchOp::Memorize {
        document: serde_json::from_value(document).unwrap(),
    }
}

fn del(id: &str) -> BatchOp {
    BatchOp::Delete { id: id.into() }
}

fn options(encode: EncodeMode) -> IngestOptions {
    IngestOptions {
        encode,
        ..Default::default()
    }
}

fn save(core: &WarmCore, n: usize, encode: EncodeMode) {
    let ops = vec![
        put(&format!("doc-{n}"), &format!("chapter {n}")),
        put("saved", &format!("save {n}")),
    ];
    core.write_batch_bookmarked(ops, &options(encode), format!("save {n}").as_bytes())
        .unwrap();
}

fn bookmark(core: &WarmCore) -> Option<String> {
    core.bookmark().map(|b| String::from_utf8(b).unwrap())
}

fn saved(core: &WarmCore) -> Option<String> {
    loop {
        match core.get_document("saved") {
            // A read that kept losing to the writer; the caller is expected to retry.
            Err(error) if error.is::<writerslogic_warm::DocumentReadChanged>() => continue,
            read => return read.unwrap().and_then(|d| d.text),
        }
    }
}

#[track_caller]
fn assert_at(core: &WarmCore, n: usize, documents: usize) {
    let expected = Some(format!("save {n}"));
    assert_eq!(bookmark(core), expected);
    assert_eq!(saved(core), expected);
    assert_eq!(core.document_count(), documents);
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

fn on_disk(dir: &Path, needle: &[u8]) -> bool {
    files(dir).iter().any(|path| {
        let bytes = std::fs::read(path).unwrap_or_default();
        bytes.windows(needle.len()).any(|window| window == needle)
    })
}

fn generation(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("vectors_data.bin/CURRENT")).ok()
}

#[track_caller]
fn assert_kept(dir: &Path, config: &WarmConfig, n: usize, documents: usize) {
    assert_at(&open(dir, config), n, documents);
    assert_at(&open_reader(dir, config), n, documents);
    let root = tempfile::tempdir().unwrap();
    let copy = root.path().join("restored");
    migrate_store(dir, &copy).unwrap();
    assert_at(&open(&copy, config), n, documents);
    let report = verify_path(&copy, &VerifyOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Ok, "{:?}", report.findings);
}

#[test]
fn a_bookmark_survives_replay_checkpoints_compactions_and_copies() {
    for (name, config) in configs() {
        for encode in [EncodeMode::Lexical, EncodeMode::Eager] {
            let context = format!("{name} {encode:?}");
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("store");
            let mut journal = config.clone();
            journal.document_checkpoint.enabled = false;
            let core = open(&dir, &journal);
            assert_eq!(core.bookmark(), None, "{context}");
            save(&core, 1, encode);
            assert_at(&core, 1, 2);
            drop(core);
            assert_kept(&dir, &journal, 1, 2);

            let core = open(&dir, &config);
            save(&core, 2, encode);
            drop(core);
            assert_kept(&dir, &config, 2, 3);
            let core = open(&dir, &config);
            save(&core, 3, encode);
            core.flush().unwrap();
            assert_at(&core, 3, 4);

            core.compact().unwrap();
            core.compact_without_reorder().unwrap();
            assert_at(&core, 3, 4);
            let checkpoint = files(&dir).iter().any(|f| f.ends_with("documents.ckpt"));
            assert_eq!(checkpoint, encode == EncodeMode::Lexical, "{context}");
            drop(core);
            assert_kept(&dir, &config, 3, 4);

            let core = open(&dir, &config);
            let options = writerslogic_warm::CompactionOptions {
                require_reclaim: false,
                ..Default::default()
            };
            let job = core.start_compaction(options).unwrap();
            save(&core, 4, encode);
            save(&core, 5, encode);
            assert!(job.wait().published, "{context}");
            drop(job);
            assert_at(&core, 5, 6);
            drop(core);
            assert_kept(&dir, &config, 5, 6);

            let core = open(&dir, &config);
            core.compact_scrubbing().unwrap();
            assert_at(&core, 5, 6);
            drop(core);
            assert_kept(&dir, &config, 5, 6);
        }
    }
}

#[test]
fn a_carried_bookmark_does_not_make_every_close_compact() {
    let dir = tempfile::tempdir().unwrap();
    let config = plain();
    save(&open(dir.path(), &config), 1, EncodeMode::Lexical);
    let folded = generation(dir.path()).expect("closing folded the journal");
    for _ in 0..3 {
        let core = open(dir.path(), &config);
        assert!(core.serves_from_checkpoint());
        core.flush().unwrap();
        assert_at(&core, 1, 2);
        drop(core);
        assert_eq!(generation(dir.path()).as_ref(), Some(&folded));
    }
    let core = open(dir.path(), &config);
    save(&core, 2, EncodeMode::Lexical);
    assert!(core.serves_from_checkpoint());
    drop(core);
    assert_ne!(generation(dir.path()), Some(folded));
    assert_kept(dir.path(), &config, 2, 3);
}

#[test]
fn a_bookmark_covered_by_a_document_image_survives() {
    for (name, config) in configs() {
        let dir = tempfile::tempdir().unwrap();
        for n in 1..=4 {
            let core = open(dir.path(), &config);
            let imaged = files(dir.path())
                .iter()
                .any(|f| f.ends_with("seg_documents.meta.bin"));
            assert_eq!((imaged, core.serves_from_checkpoint()), (n > 1, n > 1));
            if n > 1 {
                assert_at(&core, n - 1, 2 * n - 1);
            }
            let fact = RememberInput {
                id: Some(format!("fact-{n}")),
                text: format!("fact number {n}"),
                ..Default::default()
            };
            Memory::new(core.clone()).remember(fact).unwrap();
            save(&core, n, EncodeMode::Lexical);
            if n % 2 == 0 {
                core.flush().unwrap();
            }
            assert_at(&core, n, 2 * n + 1);
        }
        assert_kept(dir.path(), &config, 4, 9);
        if name == "plain" {
            let path = dir.path().join("vectors_data.bin/seg_documents.meta.bin");
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("52],"), "the bookmark ends in \"4\": {text}");
            std::fs::write(&path, text.replace("52],", "53],")).unwrap();
            assert_at(&open(dir.path(), &config), 4, 9);
        }
    }
}

#[test]
fn a_bookmark_alone_advances_and_other_writes_leave_it() {
    for (name, config) in configs() {
        let dir = tempfile::tempdir().unwrap();
        let core = open(dir.path(), &config);
        let move_to = |bookmark: &[u8]| {
            core.write_batch_bookmarked(Vec::new(), &Default::default(), bookmark)
                .unwrap()
        };
        assert!(move_to(b"\0\xff").is_empty(), "{name}");
        assert_eq!(core.bookmark().as_deref(), Some(&b"\0\xff"[..]));
        assert_eq!(core.document_count(), 0);

        core.write_batch(vec![put("a", "one"), put("b", "two")])
            .unwrap();
        core.write_batch_with(vec![del("a")], &options(EncodeMode::Lexical))
            .unwrap();
        core.memorize_document(
            serde_json::from_value(serde_json::json!({"id": "c", "text": "x"})).unwrap(),
        )
        .unwrap();
        core.delete_document("b").unwrap();
        assert_eq!(core.bookmark().as_deref(), Some(&b"\0\xff"[..]));
        assert!(core.write_batch(Vec::new()).is_err());

        move_to(b"");
        assert_eq!(core.bookmark().as_deref(), Some(&b""[..]));
        drop(core);
        assert_eq!(
            open(dir.path(), &config).bookmark().as_deref(),
            Some(&b""[..])
        );

        let reader = open_reader(dir.path(), &config);
        let refused = reader
            .write_batch_bookmarked(Vec::new(), &Default::default(), b"x")
            .unwrap_err();
        assert!(refused.is::<ReadOnlyError>());
    }
}

#[test]
fn limits_hold_and_a_rejected_batch_writes_nothing() {
    for (_, config) in configs() {
        let dir = tempfile::tempdir().unwrap();
        let core = open(dir.path(), &config);
        for len in [MAX_BOOKMARK_BYTES - 1, MAX_BOOKMARK_BYTES] {
            let bookmark = vec![len as u8; len];
            core.write_batch_bookmarked(vec![put("a", "kept")], &Default::default(), &bookmark)
                .unwrap();
            assert_eq!(core.bookmark(), Some(bookmark));
        }
        let before = (core.journal_position(), core.revision());
        let rejected = |ops, len: usize| {
            let error = core
                .write_batch_bookmarked(ops, &Default::default(), &vec![1; len])
                .unwrap_err();
            assert_eq!((core.journal_position(), core.revision()), before);
            assert_eq!(core.bookmark(), Some(vec![0; MAX_BOOKMARK_BYTES]));
            error
        };
        let error = rejected(vec![put("b", "new")], MAX_BOOKMARK_BYTES + 1);
        assert!(error.is::<BatchTooLarge>(), "{error:#}");
        rejected(vec![put("b", "new"), del("")], 1);

        let deletes = |n: usize| (0..n).map(|i| del(&format!("x{i}"))).collect::<Vec<_>>();
        assert!(rejected(deletes(4097), 1).is::<BatchTooLarge>());
        for n in [4095, 4096] {
            core.write_batch_bookmarked(deletes(n), &Default::default(), b"full")
                .unwrap();
        }
        drop(core);
        let core = open(dir.path(), &config);
        assert_eq!(core.bookmark().as_deref(), Some(&b"full"[..]));
        assert!(!core.has_document("b"));
        drop(core);
        let report = verify_path(dir.path(), &VerifyOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Ok, "{:?}", report.findings);
    }
}

#[test]
fn a_purge_keeps_the_bookmark_until_no_document_is_left() {
    for encode in [EncodeMode::Lexical, EncodeMode::Eager] {
        let dir = tempfile::tempdir().unwrap();
        let config = plain();
        let core = open(dir.path(), &config);
        let purge = |ids: &[&str]| {
            let ticket = core.mark_purge_pending().unwrap();
            for id in ids {
                core.delete_document(id).unwrap();
            }
            core.finish_purge(ticket).unwrap();
        };
        for bookmark in ["position-old", "position-now"] {
            let ops = vec![put("a", "alpha"), put("b", "beta")];
            core.write_batch_bookmarked(ops, &options(encode), bookmark.as_bytes())
                .unwrap();
        }
        assert!(on_disk(dir.path(), b"position-old"));
        purge(&["a"]);
        assert_eq!(bookmark(&core).as_deref(), Some("position-now"));
        assert!(!on_disk(dir.path(), b"position-old"));
        assert!(on_disk(dir.path(), b"position-now"));

        purge(&["b"]);
        assert_eq!(core.bookmark(), None);
        assert!(!on_disk(dir.path(), b"position-now"));
        assert_eq!(open_reader(dir.path(), &config).bookmark(), None);

        core.write_batch_bookmarked(Vec::new(), &Default::default(), b"again")
            .unwrap();
        core.compact().unwrap();
        drop(core);
        assert_eq!(
            bookmark(&open(dir.path(), &config)).as_deref(),
            Some("again")
        );
    }
}

#[cfg(feature = "security")]
#[test]
fn an_encrypted_store_never_holds_the_bookmark_in_the_clear() {
    for (name, config) in configs() {
        let dir = tempfile::tempdir().unwrap();
        let core = open(dir.path(), &config);
        let fact = RememberInput {
            text: "a fact, so that an image is written".into(),
            ..Default::default()
        };
        let position = b"secret-position-0123456789";
        let as_json = serde_json::to_vec(position).unwrap();
        core.write_batch_bookmarked(vec![put("a", "x")], &Default::default(), position)
            .unwrap();
        let clear = || on_disk(dir.path(), position) || on_disk(dir.path(), &as_json);
        assert_eq!(clear(), name == "plain");
        Memory::new(core.clone()).remember(fact).unwrap();
        core.flush().unwrap();
        assert_eq!(on_disk(dir.path(), &as_json), name == "plain", "image");
        assert_eq!(clear(), name == "plain");
        core.compact().unwrap();
        assert_eq!(clear(), name == "plain");
    }
}

#[test]
fn a_torn_append_keeps_the_documents_and_the_bookmark_together() {
    for (name, mut config) in configs() {
        config.document_checkpoint.enabled = false;
        let root = tempfile::tempdir().unwrap();
        let (before, after) = (root.path().join("before"), root.path().join("after"));
        save(&open(&before, &config), 1, EncodeMode::Lexical);
        migrate_store(&before, &after).unwrap();
        // The first checksum byte can match the previous end marker.
        let (start, end) = {
            let core = open(&after, &config);
            let start = core.journal_position().offset as usize;
            save(&core, 2, EncodeMode::Lexical);
            (start, core.journal_position().offset as usize)
        };
        assert!(start < end, "the batch wrote a frame");
        let segment = |store: &Path| store.join("vectors_data.bin/seg_0.bin");
        let old = std::fs::read(segment(&before)).unwrap();
        let new = std::fs::read(segment(&after)).unwrap();
        let frame = &new[start..end];
        let cuts = (0..=frame.len()).filter(|c| *c < 24 || c + 24 > frame.len() || c % 11 == 0);
        for cut in cuts {
            let store = root.path().join(format!("cut-{cut}"));
            migrate_store(&before, &store).unwrap();
            let mut bytes = old.clone();
            bytes[start..start + cut].copy_from_slice(&frame[..cut]);
            std::fs::write(segment(&store), bytes).unwrap();
            let core = open(&store, &config);
            let n = if cut == frame.len() { 2 } else { 1 };
            assert_eq!(bookmark(&core), saved(&core), "{name}: cut at {cut}");
            assert_at(&core, n, n + 1);
        }
    }
}

#[test]
fn a_bookmark_is_never_ahead_of_the_documents() {
    use std::sync::atomic::{AtomicBool, Ordering};
    fn number(text: Option<String>) -> usize {
        text.unwrap()["save ".len()..].parse().unwrap()
    }
    for (name, config) in configs() {
        let dir = tempfile::tempdir().unwrap();
        let writer = open(dir.path(), &config);
        save(&writer, 0, EncodeMode::Lexical);
        let done = AtomicBool::new(false);
        let rounds = 150;
        let check = |core: &WarmCore, last: &mut usize| {
            let mark = number(bookmark(core));
            let document = number(saved(core));
            assert!(mark <= document, "{name}: {mark} ahead of {document}");
            assert!(mark >= *last, "{name}: the bookmark went back");
            *last = mark;
        };
        // Not `refresh`, which does not keep the passphrase it would reopen the store with.
        let follow = |reader: &mut WarmCore| {
            if reader.refresh_in_place().unwrap() == Refresh::Reopen {
                *reader = open_reader(dir.path(), &config);
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let mut last = 0;
                    while !done.load(Ordering::Acquire) {
                        check(&writer, &mut last);
                    }
                });
                scope.spawn(|| {
                    let mut reader = open_reader(dir.path(), &config);
                    let mut last = 0;
                    while !done.load(Ordering::Acquire) {
                        follow(&mut reader);
                        check(&reader, &mut last);
                        assert_eq!(bookmark(&reader), saved(&reader), "{name}");
                    }
                    follow(&mut reader);
                    assert_eq!(number(bookmark(&reader)), rounds, "{name}");
                });
            }
            let wrote = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                for n in 1..=rounds {
                    save(&writer, n, EncodeMode::Lexical);
                    if n % 40 == 0 {
                        writer.compact().unwrap();
                    }
                }
            }));
            done.store(true, Ordering::Release);
            wrote.unwrap();
        });
    }
}
