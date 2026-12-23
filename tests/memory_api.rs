// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
// Separate test target, outside integration_tests: re-executes this binary by test name to abort a child.

//! Invariants of the memory API: history is never lost, as-of queries are consistent and
//! independent of arrival order, forget is complete for its scope, retries are idempotent,
//! and mutations survive restart and an abrupt process death.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::json;
use writerslogic_warm::core::memory_api::*;
use writerslogic_warm::core::pack::{estimate_tokens, ESTIMATOR};
use writerslogic_warm::core::WarmConfig;
use writerslogic_warm::{DocumentInput, EmbeddingSpace, SearchOptions, WarmCore};

const DIM: u32 = 4096;

fn retry_contention<T>(mut call: impl FnMut() -> anyhow::Result<T>) -> T {
    for _ in 0..200 {
        match call() {
            Ok(value) => return value,
            Err(error)
                if matches!(
                    error.downcast_ref::<MemoryError>(),
                    Some(MemoryError::Concurrent(_))
                ) =>
            {
                std::thread::yield_now();
            }
            Err(error) => panic!("unexpected memory failure: {error:#}"),
        }
    }
    panic!("finite concurrent writers did not make progress");
}

fn open(path: &std::path::Path) -> Arc<WarmCore> {
    Arc::new(
        WarmCore::new(
            DIM,
            Some(path.display().to_string()),
            Some(writerslogic_warm::core::WarmConfig::unencrypted()),
        )
        .unwrap(),
    )
}

fn memory_at(path: &std::path::Path, clock: &Arc<ManualClock>) -> Memory {
    Memory::new(open(path)).with_clock(clock.clone())
}

fn latest_by_subject(path: &std::path::Path, clock: &Arc<ManualClock>) -> Memory {
    let config = MemoryConfig {
        supersession: SupersessionSpec::LatestBySubject,
        ..MemoryConfig::default()
    };
    Memory::with_config(open(path), config)
        .unwrap()
        .with_clock(clock.clone())
}

fn fact(id: &str, text: &str) -> RememberInput {
    RememberInput {
        id: Some(id.into()),
        text: text.into(),
        ..RememberInput::default()
    }
}

fn ids(results: &[Recalled]) -> Vec<&str> {
    results.iter().map(|r| r.id.as_str()).collect()
}

fn recall(memory: &Memory, query: &str, options: RecallOptions) -> Vec<Recalled> {
    memory.recall(query, &options).unwrap()
}

#[test]
fn knowledge_eligibility_preserves_unstamped_documents_before_selection() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    core.memorize_document(
        serde_json::from_value(json!({
            "id": "plain", "text": "station timetable available", "sourceUri": "fixture:plain"
        }))
        .unwrap(),
    )
    .unwrap();
    let clock = Arc::new(ManualClock::new(2000));
    let memory = Memory::new(core).with_clock(clock);
    memory
        .remember(fact("future", "station timetable priority priority"))
        .unwrap();
    let hits = memory
        .recall(
            "station timetable priority",
            &RecallOptions {
                known_at: Some(1000),
                history: Some(HistoryMode::All),
                k: Some(1),
                candidate_limit: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(ids(&hits), ["plain"]);
    assert_eq!(hits[0].text.as_deref(), Some("station timetable available"));
}

#[test]
fn supersession_keeps_history_and_defaults_to_current_only() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1_000));
    let memory = memory_at(dir.path(), &clock);
    memory
        .remember(fact("city-1", "Alice lives in Paris"))
        .unwrap();
    clock.advance(10);
    let mut newer = fact("city-2", "Alice lives in Berlin");
    newer.supersedes = Some(vec!["city-1".into()]);
    let outcome = memory.remember(newer).unwrap();
    assert_eq!(outcome.supersedes, vec!["city-1".to_string()]);

    let current = recall(&memory, "where does Alice live", RecallOptions::default());
    assert_eq!(ids(&current), ["city-2"]);
    assert_eq!(current[0].status, FactStatus::Current);

    let all = recall(
        &memory,
        "where does Alice live",
        RecallOptions {
            history: Some(HistoryMode::All),
            ..RecallOptions::default()
        },
    );
    assert_eq!(all.len(), 2);
    let old = all.iter().find(|r| r.id == "city-1").unwrap();
    assert_eq!(old.status, FactStatus::Superseded);
    assert_eq!(old.superseded_by, vec!["city-2".to_string()]);
    assert_eq!(old.text.as_deref(), Some("Alice lives in Paris"));

    let historical = recall(
        &memory,
        "Alice",
        RecallOptions {
            history: Some(HistoryMode::Historical),
            ..RecallOptions::default()
        },
    );
    assert_eq!(ids(&historical), ["city-1"]);

    let chain = memory.history("city-1").unwrap();
    assert_eq!(
        chain.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["city-1", "city-2"]
    );
    // The superseded fact is untouched: still a stored document with its own text.
    assert!(memory.core().has_document("city-1"));
    assert_eq!(
        memory.get("city-1").unwrap().unwrap().text.as_deref(),
        Some("Alice lives in Paris")
    );
}

#[test]
fn default_history_is_tunable_per_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = MemoryConfig {
        default_history: HistoryMode::All,
        ..MemoryConfig::default()
    };
    let memory = Memory::with_config(open(dir.path()), config).unwrap();
    memory.remember(fact("a", "alpha topic")).unwrap();
    let mut b = fact("b", "alpha topic updated");
    b.supersedes = Some(vec!["a".into()]);
    memory.remember(b).unwrap();
    assert_eq!(recall(&memory, "alpha", RecallOptions::default()).len(), 2);
    let current_only = RecallOptions {
        history: Some(HistoryMode::Current),
        ..RecallOptions::default()
    };
    assert_eq!(ids(&recall(&memory, "alpha", current_only)), ["b"]);
}

/// All permutations of `items`.
fn permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut out = Vec::new();
    for i in 0..items.len() {
        let mut rest = items.to_vec();
        let head = rest.remove(i);
        for mut tail in permutations(&rest) {
            tail.insert(0, head.clone());
            out.push(tail);
        }
    }
    out
}

#[test]
fn as_of_results_are_independent_of_arrival_order_and_match_the_timeline() {
    // Four facts of one slot, valid from 100, 200, 300, 400. Whatever order they are
    // remembered in, the current fact at time t is the latest one that has begun by t.
    let timeline: [(&str, i64); 4] = [("v1", 100), ("v2", 200), ("v3", 300), ("v4", 400)];
    for order in permutations(&timeline) {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::new(10_000));
        let memory = latest_by_subject(dir.path(), &clock);
        for (id, from) in &order {
            clock.advance(1);
            memory
                .remember(RememberInput {
                    id: Some((*id).into()),
                    text: format!("slot value {id}"),
                    subject: Some("slot".into()),
                    valid_from: Some(*from),
                    ..RememberInput::default()
                })
                .unwrap();
        }
        for t in [50, 100, 150, 199, 200, 250, 399, 400, 10_000] {
            let expected: Vec<&str> = timeline
                .iter()
                .filter(|(_, from)| *from <= t)
                .map(|(id, _)| *id)
                .next_back()
                .into_iter()
                .collect();
            let got = recall(
                &memory,
                "slot value",
                RecallOptions {
                    as_of: Some(t),
                    ..RecallOptions::default()
                },
            );
            assert_eq!(ids(&got), expected, "order {order:?} as of {t}");
        }
        // Nothing was lost along the way.
        let history = memory.history("v1").unwrap();
        assert_eq!(history.len(), 4, "order {order:?}");
    }
}

#[test]
fn validity_windows_and_known_at_are_separate_axes() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(5_000));
    let memory = memory_at(dir.path(), &clock);
    memory
        .remember(RememberInput {
            id: Some("promo".into()),
            text: "promotion code SAVE10 applies".into(),
            valid_from: Some(1_000),
            valid_to: Some(2_000),
            ..RememberInput::default()
        })
        .unwrap();
    let at = |t: i64, history| RecallOptions {
        as_of: Some(t),
        history: Some(history),
        ..RecallOptions::default()
    };
    assert!(recall(&memory, "promotion", at(999, HistoryMode::Current)).is_empty());
    assert_eq!(
        recall(&memory, "promotion", at(1_000, HistoryMode::Current)).len(),
        1
    );
    assert_eq!(
        recall(&memory, "promotion", at(1_999, HistoryMode::Current)).len(),
        1
    );
    assert!(recall(&memory, "promotion", at(2_000, HistoryMode::Current)).is_empty());
    let expired = recall(&memory, "promotion", at(2_500, HistoryMode::All));
    assert_eq!(expired[0].status, FactStatus::Expired);
    let early = recall(&memory, "promotion", at(500, HistoryMode::All));
    assert_eq!(early[0].status, FactStatus::NotYetValid);

    // Knowledge time: the store ingested the fact at 5_000, so it knew nothing at 4_000.
    let known = |t: i64| RecallOptions {
        as_of: Some(1_500),
        known_at: Some(t),
        ..RecallOptions::default()
    };
    assert!(recall(&memory, "promotion", known(4_000)).is_empty());
    assert_eq!(recall(&memory, "promotion", known(5_000)).len(), 1);

    // A supersession ingested later does not exist yet in an earlier view of the store.
    clock.set(9_000);
    memory
        .remember(RememberInput {
            id: Some("promo2".into()),
            text: "promotion code SAVE20 applies".into(),
            valid_from: Some(1_500),
            supersedes: Some(vec!["promo".into()]),
            ..RememberInput::default()
        })
        .unwrap();
    let view = |known_at| RecallOptions {
        as_of: Some(1_700),
        known_at,
        ..RecallOptions::default()
    };
    assert_eq!(
        ids(&recall(&memory, "promotion", view(Some(6_000)))),
        ["promo"]
    );
    assert_eq!(
        ids(&recall(&memory, "promotion", view(Some(9_000)))),
        ["promo2"]
    );
    assert_eq!(ids(&recall(&memory, "promotion", view(None))), ["promo2"]);
}

#[test]
fn late_arriving_older_fact_is_born_history() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let memory = latest_by_subject(dir.path(), &clock);
    let slot = |id: &str, from| RememberInput {
        id: Some(id.into()),
        text: format!("residence {id}"),
        subject: Some("alice/city".into()),
        valid_from: Some(from),
        ..RememberInput::default()
    };
    memory.remember(slot("new", 500)).unwrap();
    let late = memory.remember(slot("old", 100)).unwrap();
    assert_eq!(late.superseded_by, vec!["new".to_string()]);
    assert_eq!(
        ids(&recall(&memory, "residence", RecallOptions::default())),
        ["new"]
    );
    let at_150 = recall(
        &memory,
        "residence",
        RecallOptions {
            as_of: Some(150),
            ..RecallOptions::default()
        },
    );
    assert_eq!(ids(&at_150), ["old"]);
}

#[test]
fn retries_are_idempotent_and_conflicts_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(100));
    let memory = memory_at(dir.path(), &clock);
    let mut input = fact("f", "the capital of France is Paris");
    input.entities = Some(vec!["France".into()]);
    let first = memory.remember(input.clone()).unwrap();
    assert!(first.created);
    let revision = memory.core().revision();
    clock.advance(500);
    let again = memory.remember(input.clone()).unwrap();
    assert!(!again.created);
    assert_eq!(
        again.ingest_time, first.ingest_time,
        "a retry keeps the original ingest time"
    );
    assert_eq!(memory.core().revision(), revision, "a retry writes nothing");

    let mut changed = input.clone();
    changed.text = "the capital of France is Lyon".into();
    assert!(memory.remember(changed).is_err());

    // Without an id the id is derived from the content, so a retried call stores one fact.
    let anonymous = RememberInput {
        text: "tea is hot".into(),
        ..RememberInput::default()
    };
    let a = memory.remember(anonymous.clone()).unwrap();
    let b = memory.remember(anonymous).unwrap();
    assert_eq!(a.id, b.id);
    assert!(a.created && !b.created);

    // Retrying a supersession adds no duplicate link.
    let mut newer = fact("g", "the capital of France is still Paris");
    newer.supersedes = Some(vec!["f".into()]);
    memory.remember(newer.clone()).unwrap();
    memory.remember(newer).unwrap();
    assert_eq!(memory.get("f").unwrap().unwrap().superseded_by, ["g"]);
    assert_eq!(memory.history("f").unwrap().len(), 2);

    // A batch that names the same id twice is refused whole.
    assert!(memory
        .remember_many(vec![fact("dup", "x one"), fact("dup", "x two")])
        .is_err());
    assert!(!memory.core().has_document("dup"));
}

#[test]
fn replace_conflict_mode_overwrites_and_reindexes() {
    let dir = tempfile::tempdir().unwrap();
    let config = MemoryConfig {
        on_id_conflict: IdConflict::Replace,
        ..MemoryConfig::default()
    };
    let memory = Memory::with_config(open(dir.path()), config).unwrap();
    memory.remember(fact("f", "first wording")).unwrap();
    memory.remember(fact("f", "second wording")).unwrap();
    let got = recall(&memory, "wording", RecallOptions::default());
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].text.as_deref(), Some("second wording"));
}

#[test]
fn invalid_input_is_rejected_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let memory = memory_at(dir.path(), &Arc::new(ManualClock::new(1)));
    let revision = memory.core().revision();
    for bad in [
        fact("x", "   "),
        fact("hms:x", "text"),
        RememberInput {
            valid_from: Some(5),
            valid_to: Some(5),
            ..fact("x", "text")
        },
        RememberInput {
            metadata: Some(json!({"_mem": 1})),
            ..fact("x", "text")
        },
        RememberInput {
            supersedes: Some(vec!["missing".into()]),
            ..fact("x", "text")
        },
        RememberInput {
            supersedes: Some(vec!["x".into()]),
            ..fact("x", "text")
        },
        RememberInput {
            metadata: Some(json!([1])),
            ..fact("x", "text")
        },
    ] {
        assert!(memory.remember(bad).is_err());
    }
    assert_eq!(memory.core().revision(), revision);
    // A failing fact fails the whole batch.
    assert!(memory
        .remember_many(vec![fact("ok", "fine text"), fact("hms:no", "bad id")])
        .is_err());
    assert!(!memory.core().has_document("ok"));
}

#[test]
fn forget_is_complete_for_each_scope_and_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1_000));
    let memory = latest_by_subject(dir.path(), &clock);
    let secret = "zebracrossing";
    let add = |id: &str, subject: Option<&str>, entity: Option<&str>, tenant: &str| {
        memory
            .remember(RememberInput {
                id: Some(id.into()),
                text: format!("{secret} {id} note"),
                subject: subject.map(str::to_owned),
                entities: entity.map(|e| vec![e.to_owned()]),
                metadata: Some(json!({"tenant": tenant})),
                valid_from: Some(clock.now_millis()),
                ..RememberInput::default()
            })
            .unwrap();
        clock.advance(10);
    };
    add("s1", Some("slot/a"), None, "t1");
    add("s2", Some("slot/a"), None, "t1");
    add("s3", Some("slot/a"), None, "t1");
    add("e1", None, Some("Acme"), "t2");
    add("e2", None, Some("Acme"), "t2");
    add("m1", None, None, "t3");
    add("m2", None, None, "t3");
    add("keep", None, None, "t4");

    let remaining = |memory: &Memory| -> BTreeSet<String> {
        recall(
            memory,
            secret,
            RecallOptions {
                k: Some(50),
                history: Some(HistoryMode::All),
                ..RecallOptions::default()
            },
        )
        .into_iter()
        .map(|r| r.id)
        .collect()
    };
    let raw = |memory: &Memory| -> BTreeSet<String> {
        memory
            .core()
            .search_documents(
                secret,
                &SearchOptions {
                    k: Some(50),
                    ..Default::default()
                },
            )
            .unwrap()
            .into_iter()
            .map(|r| r.document_id)
            .collect()
    };
    assert_eq!(remaining(&memory).len(), 8);

    // Dry run changes nothing.
    let dry = memory
        .forget(
            &ForgetScope::Subject {
                subject: "slot/a".into(),
            },
            &ForgetOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(dry.forgotten, ["s1", "s2", "s3"]);
    assert_eq!(remaining(&memory).len(), 8);

    // One fact of a chain: its predecessor is current again.
    let report = memory
        .forget(
            &ForgetScope::Ids {
                ids: vec!["s3".into()],
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    assert_eq!(report.forgotten, ["s3"]);
    assert_eq!(
        memory.get("s2").unwrap().unwrap().status,
        FactStatus::Current
    );
    assert!(!memory.core().has_document("s3"));

    // The rest of the chain, by subject.
    let report = memory
        .forget(
            &ForgetScope::Subject {
                subject: "slot/a".into(),
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    assert_eq!(report.forgotten, ["s1", "s2"]);

    memory
        .forget(
            &ForgetScope::Entity {
                entity: "Acme".into(),
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    memory
        .forget(
            &ForgetScope::Matching {
                filter: json!({"tenant": "t3"}),
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    assert_eq!(remaining(&memory), BTreeSet::from(["keep".to_string()]));
    assert_eq!(raw(&memory), BTreeSet::from(["keep".to_string()]));
    for gone in ["s1", "s2", "s3", "e1", "e2", "m1", "m2"] {
        assert!(!memory.core().has_document(gone), "{gone}");
        assert!(memory.get(gone).unwrap().is_none());
        assert!(memory.history(gone).is_err());
        assert!(memory
            .explain(secret, gone, &RecallOptions::default())
            .is_err());
    }
    // Repeating removes nothing more.
    let again = memory
        .forget(
            &ForgetScope::Entity {
                entity: "Acme".into(),
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    assert!(again.forgotten.is_empty());

    // Time-based scopes.
    clock.set(50_000);
    add("old1", None, None, "t5");
    clock.set(60_000);
    add("new1", None, None, "t5");
    let report = memory
        .forget(
            &ForgetScope::IngestedBefore { time: 55_000 },
            &ForgetOptions::default(),
        )
        .unwrap();
    assert!(report.forgotten.contains(&"keep".to_string()));
    assert!(report.forgotten.contains(&"old1".to_string()));
    assert!(!report.forgotten.contains(&"new1".to_string()));
    assert_eq!(remaining(&memory), BTreeSet::from(["new1".to_string()]));

    // And the removal survives a restart.
    drop(memory);
    let memory = latest_by_subject(dir.path(), &clock);
    assert_eq!(remaining(&memory), BTreeSet::from(["new1".to_string()]));
    assert_eq!(raw(&memory), BTreeSet::from(["new1".to_string()]));
}

#[test]
fn forget_with_chain_removes_every_version_and_purge_rewrites_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1));
    let memory = latest_by_subject(dir.path(), &clock);
    for (i, word) in ["quartzite", "feldspar", "obsidian"].iter().enumerate() {
        clock.advance(1);
        memory
            .remember(RememberInput {
                id: Some(format!("v{i}")),
                text: format!("mineral {word}"),
                subject: Some("rock".into()),
                valid_from: Some(i as i64 * 10),
                ..RememberInput::default()
            })
            .unwrap();
    }
    memory
        .remember(fact("other", "unrelated mineral basalt"))
        .unwrap();
    // Without purge the journal still holds the text; with it, the text is gone from the store's files.
    let on_disk = |needle: &str| -> bool {
        std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_file())
            .any(|entry| {
                std::fs::read(entry.path())
                    .map(|bytes| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
                    .unwrap_or(false)
            })
    };
    assert!(on_disk("feldspar"));
    let report = memory
        .forget(
            &ForgetScope::Ids {
                ids: vec!["v1".into()],
            },
            &ForgetOptions {
                include_chain: true,
                purge: true,
                synchronous: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(report.forgotten, ["v0", "v1", "v2"]);
    assert!(report.purged);
    // The journal is rewritten without the text at once; the in-memory text segment file
    // (`documents.text`) is rebuilt from the journal the next time the store opens.
    drop(memory);
    let memory = latest_by_subject(dir.path(), &clock);
    for word in ["quartzite", "feldspar", "obsidian"] {
        assert!(!on_disk(word), "{word} survived the purge");
    }
    assert!(on_disk("basalt"));
    assert_eq!(
        ids(&recall(&memory, "mineral", RecallOptions::default())),
        ["other"]
    );
}

#[test]
fn forgetting_a_middle_version_does_not_resurrect_an_older_one() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let memory = latest_by_subject(dir.path(), &clock);
    for i in 0..4 {
        clock.advance(1);
        memory
            .remember(RememberInput {
                id: Some(format!("v{i}")),
                text: format!("setting is value {i}"),
                subject: Some("setting".into()),
                valid_from: Some(100 * (i + 1)),
                ..RememberInput::default()
            })
            .unwrap();
    }
    memory
        .forget(
            &ForgetScope::Ids {
                ids: vec!["v1".into(), "v2".into()],
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    let check = |memory: &Memory| {
        assert_eq!(
            ids(&recall(memory, "setting", RecallOptions::default())),
            ["v3"]
        );
        let chain: Vec<String> = memory
            .history("v0")
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(chain, ["v0", "v3"]);
        assert_eq!(
            memory.get("v0").unwrap().unwrap().status,
            FactStatus::Superseded
        );
        let early = recall(
            memory,
            "setting",
            RecallOptions {
                as_of: Some(150),
                ..RecallOptions::default()
            },
        );
        assert_eq!(ids(&early), ["v0"]);
    };
    check(&memory);
    drop(memory);
    check(&latest_by_subject(dir.path(), &clock));
}

#[test]
fn default_recall_is_document_search_when_nothing_is_constrained() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    for i in 0..40 {
        memory
            .remember(fact(
                &format!("d{i}"),
                &format!("note {i} about topic{} and shared words", i % 5),
            ))
            .unwrap();
    }
    let options = RecallOptions {
        k: Some(7),
        ..RecallOptions::default()
    };
    let recalled = memory.recall("topic3 shared", &options).unwrap();
    let raw = memory
        .core()
        .search_documents(
            "topic3 shared",
            &SearchOptions {
                k: Some(7),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(recalled.len(), raw.len());
    for (a, b) in recalled.iter().zip(&raw) {
        assert_eq!(a.id, b.document_id);
        assert_eq!(
            a.score.to_bits(),
            b.score.to_bits(),
            "scores are bit-identical"
        );
    }
}

#[test]
fn plain_documents_and_old_stores_work_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    {
        // A store written with no memory API at all.
        let core = open(dir.path());
        core.memorize_document(
            serde_json::from_value::<DocumentInput>(json!({
                "id": "legacy", "text": "legacy document about glaciers",
                "metadata": {"kind": "old"}
            }))
            .unwrap(),
        )
        .unwrap();
    }
    let memory = Memory::new(open(dir.path()));
    let got = recall(&memory, "glaciers", RecallOptions::default());
    assert_eq!(ids(&got), ["legacy"]);
    assert_eq!(got[0].status, FactStatus::Current);
    assert_eq!(got[0].metadata, json!({"kind": "old"}));
    assert!(got[0].ingest_time.is_none());
    // A plain document can be superseded and forgotten like a fact.
    let mut next = fact("fresh", "new document about glaciers");
    next.supersedes = Some(vec!["legacy".into()]);
    memory.remember(next).unwrap();
    assert_eq!(
        ids(&recall(&memory, "glaciers", RecallOptions::default())),
        ["fresh"]
    );
    assert_eq!(memory.history("legacy").unwrap().len(), 2);
}

#[test]
fn state_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    {
        let memory = latest_by_subject(dir.path(), &clock);
        for (i, city) in ["Paris", "Rome", "Oslo"].iter().enumerate() {
            clock.advance(1);
            memory
                .remember(RememberInput {
                    id: Some(format!("c{i}")),
                    text: format!("Alice lives in {city}"),
                    subject: Some("alice/city".into()),
                    valid_from: Some(100 * (i as i64 + 1)),
                    entities: Some(vec!["Alice".into()]),
                    metadata: Some(json!({"src": "chat"})),
                    ..RememberInput::default()
                })
                .unwrap();
        }
    }
    let memory = latest_by_subject(dir.path(), &clock);
    assert_eq!(
        ids(&recall(&memory, "Alice lives", RecallOptions::default())),
        ["c2"]
    );
    let chain = memory.history("c1").unwrap();
    assert_eq!(chain.len(), 3);
    assert_eq!(chain[0].status, FactStatus::Superseded);
    assert_eq!(chain[0].metadata, json!({"src": "chat"}));
    let at_250 = recall(
        &memory,
        "Alice lives",
        RecallOptions {
            as_of: Some(250),
            ..RecallOptions::default()
        },
    );
    assert_eq!(ids(&at_250), ["c1"]);
    let by_entity = recall(
        &memory,
        "lives",
        RecallOptions {
            entities: Some(vec!["Alice".into()]),
            ..RecallOptions::default()
        },
    );
    assert_eq!(ids(&by_entity), ["c2"]);
    // A new fact after restart still resolves against the persisted chain.
    clock.advance(1);
    memory
        .remember(RememberInput {
            id: Some("c3".into()),
            text: "Alice lives in Bergen".into(),
            subject: Some("alice/city".into()),
            valid_from: Some(1_000),
            ..RememberInput::default()
        })
        .unwrap();
    assert_eq!(memory.get("c2").unwrap().unwrap().superseded_by, ["c3"]);
}

#[test]
fn explain_reports_scores_terms_validity_and_chain() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1_000));
    let memory = memory_at(dir.path(), &clock);
    memory
        .remember(fact("a", "the migration to postgres finished"))
        .unwrap();
    clock.advance(5);
    let mut b = fact("b", "the migration to postgres was reverted");
    b.supersedes = Some(vec!["a".into()]);
    memory.remember(b).unwrap();
    memory.remember(fact("c", "lunch menu for friday")).unwrap();

    let options = RecallOptions {
        explain: true,
        ..RecallOptions::default()
    };
    let results = memory
        .recall("postgres migration reverted", &options)
        .unwrap();
    assert_eq!(results[0].id, "b");
    let explanation = results[0].explanation.as_ref().unwrap();
    assert!(explanation.retrieved);
    assert_eq!(explanation.rank, Some(1));
    assert_eq!(
        explanation.matched_terms,
        ["postgres", "migration", "reverted"]
    );
    assert!(explanation.lexical_score.unwrap() > 0.0);
    assert_eq!(explanation.final_score, Some(results[0].score));
    assert_eq!(explanation.status, FactStatus::Current);
    assert_eq!(explanation.chain.len(), 1);
    assert_eq!(explanation.chain[0].id, "a");
    assert_eq!(explanation.chain[0].relation, ChainRelation::Predecessor);
    // No explanation unless asked.
    assert!(memory
        .recall("postgres", &RecallOptions::default())
        .unwrap()
        .iter()
        .all(|r| r.explanation.is_none()));

    // Explaining a superseded fact shows its successor; it is retrieved with history included.
    let old = memory
        .explain(
            "postgres migration finished",
            "a",
            &RecallOptions::default(),
        )
        .unwrap();
    assert!(old.retrieved);
    assert_eq!(old.status, FactStatus::Superseded);
    assert_eq!(old.chain[0].relation, ChainRelation::Successor);
    // A fact that shares no query terms is not retrieved, and says so.
    let miss = memory
        .explain("postgres migration", "c", &RecallOptions::default())
        .unwrap();
    assert!(!miss.retrieved);
    assert!(miss.matched_terms.is_empty());
}

#[test]
fn explain_reports_semantic_scores_with_an_embedding_space() {
    let dir = tempfile::tempdir().unwrap();
    let config = WarmConfig {
        embedding_space: Some(EmbeddingSpace {
            model: "test".into(),
            revision: "1".into(),
            dimensions: 4,
            normalization: "l2".into(),
            metric: "cosine".into(),
        }),
        ..WarmConfig::unencrypted()
    };
    let core =
        Arc::new(WarmCore::new(DIM, Some(dir.path().display().to_string()), Some(config)).unwrap());
    let memory = Memory::new(core);
    let with = |id: &str, text: &str, e: [f64; 4]| RememberInput {
        embedding: Some(e.to_vec()),
        ..fact(id, text)
    };
    memory
        .remember(with("x", "apples are red", [1.0, 0.0, 0.0, 0.0]))
        .unwrap();
    memory
        .remember(with("y", "bananas are yellow", [0.0, 1.0, 0.0, 0.0]))
        .unwrap();
    let options = RecallOptions {
        embedding: Some(vec![0.0, 1.0, 0.0, 0.0]),
        explain: true,
        ..RecallOptions::default()
    };
    let got = memory.recall("fruit", &options).unwrap();
    assert_eq!(got[0].id, "y");
    let explanation = got[0].explanation.as_ref().unwrap();
    assert!((explanation.semantic_score.unwrap() - 1.0).abs() < 1e-9);
    assert!(explanation.matched_terms.is_empty());
}

#[test]
fn recency_and_historical_weight_rescale_scores_deterministically() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1_000_000));
    let config = MemoryConfig {
        recency: RecencySpec::Exponential {
            half_life_ms: 1_000,
            basis: RecencyBasis::Event,
            floor: 0.0,
        },
        ..MemoryConfig::default()
    };
    let memory = Memory::with_config(open(dir.path()), config)
        .unwrap()
        .with_clock(clock.clone());
    let at = |id: &str, event: i64| RememberInput {
        event_time: Some(event),
        ..fact(id, "identical words about launch")
    };
    memory.remember(at("old", 1_000_000 - 5_000)).unwrap();
    memory.remember(at("fresh", 1_000_000)).unwrap();
    let got = memory
        .recall(
            "launch",
            &RecallOptions {
                explain: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(ids(&got), ["fresh", "old"]);
    let factor = got[1].explanation.as_ref().unwrap().recency_factor;
    assert!((factor - 0.5f64.powi(5)).abs() < 1e-12);
    let again = memory.recall("launch", &RecallOptions::default()).unwrap();
    assert_eq!(ids(&again), ids(&got));
}

#[test]
fn forgetting_and_consolidation_defaults_do_nothing_and_policies_are_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let memory = memory_at(dir.path(), &clock);
    let timed = |id: &str, to: Option<i64>| RememberInput {
        valid_to: to,
        ..fact(id, "reminder about the standup meeting")
    };
    memory.remember(timed("expired", Some(2_000))).unwrap();
    memory
        .remember(RememberInput {
            text: "completely different Standup meeting".into(),
            ..timed("open", None)
        })
        .unwrap();
    // Defaults: nothing selected, nothing planned.
    assert!(memory
        .apply_forgetting(&ForgetOptions::default())
        .unwrap()
        .forgotten
        .is_empty());
    assert!(memory
        .consolidate(&ConsolidateOptions::default())
        .unwrap()
        .created
        .is_empty());

    let policy = ExpiredFor { grace_ms: 1_000 };
    let dry = memory
        .apply_forgetting_with(
            &policy,
            &ForgetOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(dry.forgotten, ["expired"]);
    assert!(memory.core().has_document("expired"));
    let real = memory
        .apply_forgetting_with(&policy, &ForgetOptions::default())
        .unwrap();
    assert_eq!(real.forgotten, ["expired"]);
    assert!(!memory.core().has_document("expired"));

    // Consolidation is non-destructive: duplicates are superseded, not deleted, and a
    // repeated run adds nothing.
    let dup = |id: &str| fact(id, "Water boils at 100 degrees");
    memory.remember(dup("w1")).unwrap();
    clock.advance(1);
    memory
        .remember(RememberInput {
            text: "water  boils at 100 DEGREES".into(),
            ..dup("w2")
        })
        .unwrap();
    let report = memory
        .consolidate_with(&CollapseDuplicates, &ConsolidateOptions::default())
        .unwrap();
    assert_eq!(report.created.len(), 1);
    assert!(report.forgotten.is_empty());
    assert_eq!(
        memory.get("w1").unwrap().unwrap().status,
        FactStatus::Superseded
    );
    assert!(memory.core().has_document("w2"));
    let repeat = memory
        .consolidate_with(&CollapseDuplicates, &ConsolidateOptions::default())
        .unwrap();
    assert!(repeat.created.is_empty());
    let current = recall(&memory, "water boils", RecallOptions::default());
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].id, report.created[0].id);

    // Forgetting policies built in and custom.
    struct Everything;
    impl ForgettingPolicy for Everything {
        fn select(&self, facts: &[FactSummary], _: i64) -> Vec<String> {
            facts.iter().map(|f| f.id.clone()).collect()
        }
    }
    let dry = memory
        .apply_forgetting_with(
            &Everything,
            &ForgetOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(dry.forgotten.len() >= 4);
    let capped = memory
        .apply_forgetting_with(&MaxFacts { limit: 2 }, &ForgetOptions::default())
        .unwrap();
    assert_eq!(memory.summaries(false).len(), 2);
    // The non-current facts went first, so the current ones remain.
    assert!(capped.forgotten.iter().all(|id| id != &current[0].id));
}

#[test]
fn destructive_consolidation_needs_an_explicit_opt_in() {
    struct Merge;
    impl ConsolidationPolicy for Merge {
        fn plan(&self, facts: &[FactSummary], _: i64) -> Vec<ConsolidationAction> {
            let sources: Vec<String> = facts.iter().map(|f| f.id.clone()).collect();
            vec![ConsolidationAction {
                summary: RememberInput {
                    text: "summary of notes".into(),
                    ..Default::default()
                },
                sources,
                forget_sources: true,
            }]
        }
    }
    for allow in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let memory = Memory::new(open(dir.path()));
        memory.remember(fact("n1", "note one")).unwrap();
        memory.remember(fact("n2", "note two")).unwrap();
        let report = memory
            .consolidate_with(
                &Merge,
                &ConsolidateOptions {
                    allow_destructive: allow,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(report.forgotten.len(), if allow { 2 } else { 0 });
        assert_eq!(memory.core().has_document("n1"), !allow);
    }
}

#[test]
fn entity_extractor_and_observer_are_optional_hooks() {
    use std::sync::Mutex;
    struct Log(Mutex<Vec<String>>);
    impl MemoryObserver for Log {
        fn on_remembered(&self, fact: &Remembered, _: &RememberInput) {
            self.0
                .lock()
                .unwrap()
                .push(format!("remembered {}", fact.id));
        }
        fn on_forgotten(&self, ids: &[String]) {
            self.0
                .lock()
                .unwrap()
                .push(format!("forgotten {}", ids.join(",")));
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let log = Arc::new(Log(Mutex::new(Vec::new())));
    let memory = Memory::new(open(dir.path()))
        .with_entity_extractor(Arc::new(|text: &str| {
            text.split_whitespace()
                .filter(|word| word.chars().next().is_some_and(char::is_uppercase))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        }))
        .with_observer(log.clone());
    memory
        .remember(fact("a", "Bob met Carol in Lisbon"))
        .unwrap();
    memory
        .remember(fact("a", "Bob met Carol in Lisbon"))
        .unwrap();
    let got = recall(
        &memory,
        "met",
        RecallOptions {
            entities: Some(vec!["Carol".into()]),
            ..Default::default()
        },
    );
    assert_eq!(ids(&got), ["a"]);
    assert!(recall(
        &memory,
        "met",
        RecallOptions {
            entities: Some(vec!["Zed".into()]),
            ..Default::default()
        }
    )
    .is_empty());
    memory
        .forget(
            &ForgetScope::Entity {
                entity: "Bob".into(),
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    // The retry did not notify twice.
    assert_eq!(*log.0.lock().unwrap(), ["remembered a", "forgotten a"]);
}

#[test]
fn custom_supersession_policy_is_validated() {
    struct Bad;
    impl SupersessionPolicy for Bad {
        fn resolve(&self, _: &FactView, _: &[FactView]) -> Resolution {
            Resolution {
                supersedes: vec!["not-in-subject".into()],
                superseded_by: vec![],
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path())).with_supersession(Arc::new(Bad));
    let result = memory.remember(RememberInput {
        subject: Some("s".into()),
        ..fact("a", "text here")
    });
    assert!(result.is_err());
    assert!(!memory.core().has_document("a"));
}

/// A clock that runs one armed action the next time it is read. Recall reads the clock
/// between its search and its index check, so the action lands a commit in that window.
struct InterleavingClock {
    armed: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Clock for InterleavingClock {
    fn now_millis(&self) -> Millis {
        let action = self.armed.lock().unwrap().take();
        if let Some(action) = action {
            action();
        }
        1_000
    }
}

#[test]
fn recall_judges_status_from_the_revision_it_searched() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(InterleavingClock {
        armed: std::sync::Mutex::new(None),
    });
    let config = MemoryConfig {
        supersession: SupersessionSpec::LatestBySubject,
        ..MemoryConfig::default()
    };
    let memory = Arc::new(
        Memory::with_config(open(dir.path()), config)
            .unwrap()
            .with_clock(clock.clone()),
    );
    let version = |id: &str, from: i64| RememberInput {
        subject: Some("worker".into()),
        valid_from: Some(from),
        ..fact(id, &format!("worker reports {id}"))
    };
    memory.remember(version("v0", 1)).unwrap();
    let writer = Arc::downgrade(&memory);
    *clock.armed.lock().unwrap() = Some(Box::new(move || {
        writer
            .upgrade()
            .unwrap()
            .remember(version("v1", 2))
            .unwrap();
    }));
    let got = memory
        .recall("worker reports", &RecallOptions::default())
        .unwrap();
    assert!(
        clock.armed.lock().unwrap().is_none(),
        "the commit did not interleave"
    );
    let current: Vec<&str> = got.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(current, ["v1"]);
}

#[test]
fn concurrent_writers_and_readers_stay_consistent_with_foreign_writes() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let config = MemoryConfig {
        supersession: SupersessionSpec::LatestBySubject,
        ..MemoryConfig::default()
    };
    let memory = Arc::new(Memory::with_config(core.clone(), config).unwrap());
    const WRITERS: usize = 4;
    const VERSIONS: usize = 12;
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let memory = memory.clone();
            scope.spawn(move || {
                for version in 0..VERSIONS {
                    retry_contention(|| {
                        memory.remember(RememberInput {
                            id: Some(format!("w{writer}-v{version}")),
                            text: format!("worker {writer} reports version {version}"),
                            subject: Some(format!("worker/{writer}")),
                            valid_from: Some(version as i64),
                            ..RememberInput::default()
                        })
                    });
                }
            });
        }
        // A foreign writer using the raw document API on the same core.
        let foreign = core.clone();
        scope.spawn(move || {
            for i in 0..10 {
                foreign
                    .memorize_document(
                        serde_json::from_value::<DocumentInput>(
                            json!({"id": format!("raw{i}"), "text": "raw document about workers"}),
                        )
                        .unwrap(),
                    )
                    .unwrap();
            }
        });
        for _ in 0..2 {
            let memory = memory.clone();
            scope.spawn(move || {
                for _ in 0..40 {
                    let got = retry_contention(|| {
                        memory.recall(
                            "worker reports version",
                            &RecallOptions {
                                k: Some(20),
                                ..Default::default()
                            },
                        )
                    });
                    // Current-only recall never shows two versions of one worker.
                    let mut seen = BTreeSet::new();
                    for r in &got {
                        if let Some(subject) = &r.subject {
                            assert!(
                                seen.insert(subject.clone()),
                                "two current facts for {subject}"
                            );
                        }
                    }
                }
            });
        }
    });
    let got = memory
        .recall(
            "worker reports version",
            &RecallOptions {
                k: Some(20),
                candidate_limit: Some(200),
                ..Default::default()
            },
        )
        .unwrap();
    let current: BTreeSet<&str> = got
        .iter()
        .filter(|r| r.subject.is_some())
        .map(|r| r.id.as_str())
        .collect();
    let expected: BTreeSet<String> = (0..WRITERS)
        .map(|w| format!("w{w}-v{}", VERSIONS - 1))
        .collect();
    assert_eq!(current, expected.iter().map(String::as_str).collect());
    for writer in 0..WRITERS {
        assert_eq!(
            memory.history(&format!("w{writer}-v0")).unwrap().len(),
            VERSIONS
        );
    }
    // A second handle over the same core agrees.
    let other = Memory::with_config(
        core,
        MemoryConfig {
            supersession: SupersessionSpec::LatestBySubject,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(other.history("w0-v5").unwrap().len(), VERSIONS);
}

/// Child half of the crash test: remembers, then dies without unwinding or flushing.
#[test]
fn crash_child() {
    let Ok(path) = std::env::var("WARM_MEMORY_CRASH_DIR") else {
        return;
    };
    let clock = Arc::new(ManualClock::new(1));
    let memory = latest_by_subject(std::path::Path::new(&path), &clock);
    for version in 0..5i64 {
        clock.advance(1);
        memory
            .remember(RememberInput {
                id: Some(format!("c{version}")),
                text: format!("crash fact version {version}"),
                subject: Some("crash".into()),
                valid_from: Some(version),
                ..RememberInput::default()
            })
            .unwrap();
        println!("acked c{version}");
    }
    memory
        .forget(
            &ForgetScope::Ids {
                ids: vec!["c1".into()],
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    println!("acked forget");
    std::process::abort();
}

#[test]
fn acknowledged_mutations_survive_an_abrupt_process_death() {
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child", "--nocapture", "--test-threads=1"])
        .env("WARM_MEMORY_CRASH_DIR", dir.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "the child must die by abort");
    assert!(stdout.contains("acked forget"), "{stdout}");
    let clock = Arc::new(ManualClock::new(100));
    let memory = latest_by_subject(dir.path(), &clock);
    // c1 was forgotten; the others and their chain survive.
    assert!(!memory.core().has_document("c1"));
    let history: Vec<String> = memory
        .history("c4")
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(history, ["c0", "c2", "c3", "c4"]);
    assert_eq!(
        ids(&recall(&memory, "crash fact", RecallOptions::default())),
        ["c4"]
    );
    // The store is writable after recovery and keeps resolving the chain.
    clock.advance(1);
    memory
        .remember(RememberInput {
            id: Some("c5".into()),
            text: "crash fact version 5".into(),
            subject: Some("crash".into()),
            valid_from: Some(5),
            ..RememberInput::default()
        })
        .unwrap();
    assert_eq!(
        ids(&recall(&memory, "crash fact", RecallOptions::default())),
        ["c5"]
    );
}

#[test]
fn a_stamp_too_large_for_the_version_string_falls_back_to_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let entities: Vec<String> = (0..100).map(|i| format!("entity-number-{i:04}")).collect();
    {
        let memory = Memory::new(open(dir.path()));
        memory
            .remember(RememberInput {
                entities: Some(entities.clone()),
                metadata: Some(json!({"k": "v"})),
                ..fact("big", "fact with many entities")
            })
            .unwrap();
        let mut next = fact("big2", "newer fact with many entities");
        next.supersedes = Some(vec!["big".into()]);
        memory.remember(next).unwrap();
    }
    let memory = Memory::new(open(dir.path()));
    let got = recall(
        &memory,
        "entities",
        RecallOptions {
            entities: Some(vec!["entity-number-0099".into()]),
            history: Some(HistoryMode::All),
            ..Default::default()
        },
    );
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "big");
    assert_eq!(got[0].status, FactStatus::Superseded);
    assert_eq!(got[0].metadata, json!({"k": "v"}));
    assert_eq!(got[0].entities.len(), 100);
}

#[test]
fn json_dispatch_carries_every_operation_and_classifies_errors() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    let call = |op: &str, request: serde_json::Value| memory.call(op, request);
    let out = call(
        "remember",
        json!({"id": "a", "text": "alpha beta", "entities": ["X"]}),
    )
    .unwrap();
    assert_eq!(out["remembered"][0]["created"], json!(true));
    let out = call(
        "remember",
        json!({"facts": [{"id": "b", "text": "alpha gamma", "supersedes": ["a"]}]}),
    )
    .unwrap();
    assert_eq!(out["remembered"][0]["supersedes"], json!(["a"]));
    let out = call(
        "recall",
        json!({"query": "alpha", "history": "all", "explain": true}),
    )
    .unwrap();
    assert_eq!(out["results"].as_array().unwrap().len(), 2);
    assert!(out["results"][0]["explanation"].is_object());
    assert_eq!(
        call("get", json!({"id": "a"})).unwrap()["fact"]["status"],
        json!("superseded")
    );
    assert_eq!(
        call("get", json!({"id": "zzz"})).unwrap()["fact"],
        json!(null)
    );
    assert_eq!(
        call("history", json!({"id": "a"})).unwrap()["history"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        call("explain", json!({"query": "alpha", "id": "b"})).unwrap()["explanation"]["retrieved"]
            .as_bool()
            .unwrap()
    );
    // Maintenance defaults to a dry run.
    let report = call("applyForgetting", json!({})).unwrap();
    assert_eq!(report["dryRun"], json!(true));
    assert_eq!(
        call("consolidate", json!(null)).unwrap()["dryRun"],
        json!(true)
    );
    let report = call(
        "forget",
        json!({"scope": {"kind": "entity", "entity": "X"}, "includeChain": true}),
    )
    .unwrap();
    assert_eq!(report["forgotten"], json!(["a", "b"]));

    let class = |result: anyhow::Result<serde_json::Value>| match result
        .unwrap_err()
        .downcast_ref::<MemoryError>()
    {
        Some(MemoryError::Invalid(_)) => "invalid",
        Some(MemoryError::NotFound(_)) => "not-found",
        Some(MemoryError::Conflict(_)) => "conflict",
        Some(MemoryError::Concurrent(_)) => "concurrent",
        None => "internal",
    };
    assert_eq!(class(call("nope", json!({}))), "invalid");
    assert_eq!(
        class(call("recall", json!({"query": "x", "asOff": 1}))),
        "invalid"
    );
    assert_eq!(class(call("recall", json!({"k": 3}))), "invalid");
    assert_eq!(
        class(call("recall", json!({"query": "x", "k": 0}))),
        "invalid"
    );
    assert_eq!(class(call("history", json!({"id": "gone"}))), "not-found");
    assert_eq!(
        class(call("explain", json!({"query": "x", "id": "gone"}))),
        "not-found"
    );
    call("remember", json!({"id": "c", "text": "one"})).unwrap();
    assert_eq!(
        class(call("remember", json!({"id": "c", "text": "two"}))),
        "conflict"
    );
    assert_eq!(
        class(call("remember", json!({"facts": [], "text": "x"}))),
        "invalid"
    );
    assert_eq!(
        class(call("forget", json!({"scope": {"kind": "nothing"}}))),
        "invalid"
    );
}

#[test]
fn identical_inputs_give_byte_identical_results_in_separate_stores() {
    let run = || {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::new(50_000));
        let config = MemoryConfig {
            supersession: SupersessionSpec::LatestBySubject,
            recency: RecencySpec::Exponential {
                half_life_ms: 5_000,
                basis: RecencyBasis::Event,
                floor: 0.1,
            },
            ..MemoryConfig::default()
        };
        let memory = Memory::with_config(open(dir.path()), config)
            .unwrap()
            .with_clock(clock.clone());
        let mut written = Vec::new();
        for i in 0..30 {
            clock.advance(7);
            let outcome = memory
                .remember(RememberInput {
                    text: format!("report {i} about service{} latency", i % 4),
                    subject: Some(format!("service/{}", i % 4)),
                    event_time: Some(40_000 + i * 300),
                    valid_from: Some(40_000 + i * 300),
                    entities: Some(vec![format!("svc{}", i % 4)]),
                    ..RememberInput::default()
                })
                .unwrap();
            written.push(outcome);
        }
        let mut out = vec![serde_json::to_value(&written).unwrap()];
        for query in ["service1 latency", "report 7", "latency"] {
            for history in [HistoryMode::Current, HistoryMode::All] {
                let got = memory
                    .recall(
                        query,
                        &RecallOptions {
                            k: Some(12),
                            history: Some(history),
                            explain: true,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                out.push(serde_json::to_value(&got).unwrap());
            }
        }
        serde_json::to_string(&out).unwrap()
    };
    let first = run();
    assert_eq!(first, run());
    // Auto ids are content hashes, so they are stable across stores and runs.
    assert!(first.contains("\"id\":\"mem:"));
}

#[cfg(feature = "security")]
#[test]
fn encrypted_stores_hold_facts_and_hide_text_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = WarmConfig::unencrypted();
    config.security.encryption_enabled = true;
    config.security.encryption_passphrase = Some("memory-api-test-passphrase".into());
    let open_encrypted = || {
        Arc::new(
            WarmCore::new(
                DIM,
                Some(dir.path().display().to_string()),
                Some(config.clone()),
            )
            .unwrap(),
        )
    };
    let clock = Arc::new(ManualClock::new(1));
    {
        let memory = Memory::new(open_encrypted()).with_clock(clock.clone());
        memory
            .remember(fact("e1", "confidential marmalade recipe"))
            .unwrap();
        let mut newer = fact("e2", "confidential marmalade recipe v2");
        newer.supersedes = Some(vec!["e1".into()]);
        memory.remember(newer).unwrap();
    }
    // `documents.text` is the engine's plaintext text cache, outside the encrypted journal
    // (an engine property that predates the memory API); every other file must be opaque.
    for entry in std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name() != "documents.text")
    {
        if let Ok(bytes) = std::fs::read(entry.path()) {
            assert!(
                !bytes.windows(9).any(|w| w == b"marmalade"),
                "{:?} holds plaintext",
                entry.path()
            );
        }
    }
    let memory = Memory::new(open_encrypted());
    assert_eq!(
        ids(&recall(&memory, "marmalade", RecallOptions::default())),
        ["e2"]
    );
    assert_eq!(memory.history("e1").unwrap().len(), 2);
}

/// Conversation turns: batch ingest, derived neighbour links, role filter and weights.
mod turns {
    use super::*;
    use TurnRole::{Assistant, System, Tool, User};

    fn item(role: TurnRole, text: &str) -> TurnItem {
        TurnItem {
            role,
            text: text.into(),
            ..TurnItem::default()
        }
    }

    fn batch(session: &str, start: u32, turns: Vec<TurnItem>) -> TurnBatch {
        TurnBatch {
            session_id: session.into(),
            start_position: (start != 0).then_some(start),
            turns,
        }
    }

    fn chat() -> Vec<TurnItem> {
        vec![
            item(User, "I planted basalt tulips"),
            item(Assistant, "basalt tulips need drainage"),
            item(User, "the tulips bloomed in April"),
        ]
    }

    fn view(memory: &Memory, id: &str) -> TurnView {
        memory.get(id).unwrap().unwrap().turn.unwrap()
    }

    fn stored(memory: &Memory) -> usize {
        memory.core().document_count()
    }

    fn invalid(result: anyhow::Result<Vec<Remembered>>) -> String {
        let error = result.unwrap_err();
        match error.downcast_ref::<MemoryError>() {
            Some(MemoryError::Invalid(message)) => message.clone(),
            _ => panic!("expected an invalid request, got {error:#}"),
        }
    }

    fn conflicts(result: anyhow::Result<Vec<Remembered>>) -> bool {
        matches!(
            result.unwrap_err().downcast_ref::<MemoryError>(),
            Some(MemoryError::Conflict(_))
        )
    }

    fn scratch() -> (tempfile::TempDir, Arc<ManualClock>, Memory) {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::new(1000));
        let memory = memory_at(dir.path(), &clock);
        (dir, clock, memory)
    }

    #[test]
    fn conversation_batch_stores_positions_roles_and_links() {
        let (_dir, _clock, memory) = scratch();
        let mut turns = chat();
        turns[1].event_time = Some(77);
        let out = memory.remember_conversation(batch("s1", 5, turns)).unwrap();
        let ids: Vec<&str> = out.iter().map(|r| r.id.as_str()).collect();
        assert!(ids.iter().all(|id| id.starts_with("mem:turn:")));
        for (i, (role, prev, next)) in [
            (User, None, Some(ids[1])),
            (Assistant, Some(ids[0]), Some(ids[2])),
            (User, Some(ids[1]), None),
        ]
        .into_iter()
        .enumerate()
        {
            let got = view(&memory, ids[i]);
            assert_eq!(got.session_id, "s1");
            assert_eq!(got.position, 5 + i as u32);
            assert_eq!(got.role, role);
            assert_eq!(got.previous_id.as_deref(), prev);
            assert_eq!(got.next_id.as_deref(), next);
        }
        assert_eq!(memory.get(ids[1]).unwrap().unwrap().event_time, Some(77));
        let hits = recall(&memory, "drainage", RecallOptions::default());
        assert_eq!(hits[0].turn, Some(view(&memory, ids[1])));
        assert_eq!(
            memory.history(ids[0]).unwrap()[0].turn,
            Some(view(&memory, ids[0]))
        );
    }

    #[test]
    fn conversation_batch_retry_creates_nothing_and_changed_turn_conflicts() {
        let (dir, clock, memory) = scratch();
        let first = memory.remember_conversation(batch("s", 0, chat())).unwrap();
        let again = memory.remember_conversation(batch("s", 0, chat())).unwrap();
        assert!(again.iter().all(|r| !r.created));
        assert_eq!(
            first.iter().map(|r| &r.id).collect::<Vec<_>>(),
            again.iter().map(|r| &r.id).collect::<Vec<_>>()
        );
        // A single remember of the same turn resolves to the same id.
        let single = memory
            .remember(RememberInput {
                text: chat()[0].text.clone(),
                turn: Some(Turn {
                    session_id: "s".into(),
                    position: 0,
                    role: User,
                }),
                ..RememberInput::default()
            })
            .unwrap();
        assert!(!single.created && single.id == first[0].id);
        let mut changed = chat();
        changed[2].text = "the tulips wilted".into();
        changed.push(item(User, "new tail"));
        assert!(conflicts(memory.remember_conversation(batch(
            "s",
            0,
            changed.clone()
        ))));
        assert_eq!(stored(&memory), 3, "a conflicting batch stores nothing");
        drop(memory);
        let config = MemoryConfig {
            on_id_conflict: IdConflict::Replace,
            ..MemoryConfig::default()
        };
        let memory = Memory::with_config(open(dir.path()), config)
            .unwrap()
            .with_clock(clock);
        let out = memory
            .remember_conversation(batch("s", 0, changed))
            .unwrap();
        assert_eq!(out.iter().filter(|r| r.created).count(), 2);
        assert_eq!(
            memory.get(&first[2].id).unwrap().unwrap().text.as_deref(),
            Some("the tulips wilted")
        );
        assert_eq!(
            view(&memory, &first[2].id).next_id.as_deref(),
            Some(out[3].id.as_str())
        );
    }

    #[test]
    fn conversation_batch_bounds() {
        let (_dir, _clock, memory) = scratch();
        let many = |n: usize| (0..n).map(|_| item(User, "word")).collect::<Vec<_>>();
        invalid(memory.remember_conversation(batch("s", 0, Vec::new())));
        invalid(memory.remember_conversation(batch("s", 0, many(4097))));
        invalid(memory.remember_conversation(batch("", 0, many(1))));
        invalid(memory.remember_conversation(batch(&"x".repeat(257), 0, many(1))));
        invalid(memory.remember_conversation(batch("a\nb", 0, many(1))));
        invalid(memory.remember_conversation(batch("s", u32::MAX, many(2))));
        let mut oversized = many(4);
        oversized[2].text = "w ".repeat(4097);
        let message = invalid(memory.remember_conversation(batch("s", 0, oversized)));
        assert!(message.contains("turn 2"), "{message}");
        assert_eq!(stored(&memory), 0);
        memory
            .remember_conversation(batch(&"x".repeat(256), u32::MAX - 1, many(2)))
            .unwrap();
        memory
            .remember_conversation(batch("s", 0, many(1)))
            .unwrap();
        assert_eq!(
            memory
                .remember_conversation(batch("full", 0, many(4096)))
                .unwrap()
                .len(),
            4096
        );
    }

    #[test]
    fn conversation_batch_embedding_cap() {
        const DIMS: usize = 4096;
        const FIT: usize = 1_048_576 / DIMS;
        let config = WarmConfig {
            embedding_space: Some(EmbeddingSpace {
                model: "test".into(),
                revision: "1".into(),
                dimensions: DIMS,
                normalization: "l2".into(),
                metric: "cosine".into(),
            }),
            ..WarmConfig::unencrypted()
        };
        for (n, fits) in [(FIT - 1, true), (FIT, true), (FIT + 1, false)] {
            let dir = tempfile::tempdir().unwrap();
            let core = Arc::new(
                WarmCore::new(
                    DIM,
                    Some(dir.path().display().to_string()),
                    Some(config.clone()),
                )
                .unwrap(),
            );
            let memory = Memory::new(core);
            let turns = (0..n)
                .map(|_| TurnItem {
                    embedding: Some(vec![1.0; DIMS]),
                    ..item(User, "word")
                })
                .collect();
            let result = memory.remember_conversation(batch("s", 0, turns));
            assert_eq!(result.is_ok(), fits, "{n}");
            assert_eq!(stored(&memory), if fits { n } else { 0 });
        }
    }

    #[test]
    fn occupied_position_with_another_id_conflicts() {
        let (_dir, _clock, memory) = scratch();
        memory.remember_conversation(batch("s", 0, chat())).unwrap();
        let other = TurnItem {
            id: Some("mine".into()),
            ..item(User, "something else")
        };
        assert!(conflicts(memory.remember_conversation(batch(
            "s",
            1,
            vec![other.clone()]
        ))));
        let at = |id: &str, position| RememberInput {
            turn: Some(Turn {
                session_id: "s".into(),
                position,
                role: User,
            }),
            ..fact(id, "one of two")
        };
        assert!(conflicts(
            memory.remember_many(vec![at("a", 9), at("b", 9)])
        ));
        assert_eq!(stored(&memory), 3);
        memory
            .remember_conversation(batch("other", 1, vec![other]))
            .unwrap();
    }

    #[test]
    fn forgetting_a_middle_turn_relinks_neighbours_and_keeps_positions() {
        let (dir, clock, memory) = scratch();
        let out = memory.remember_conversation(batch("s", 0, chat())).unwrap();
        memory
            .forget(
                &ForgetScope::Ids {
                    ids: vec![out[1].id.clone()],
                },
                &ForgetOptions::default(),
            )
            .unwrap();
        let check = |memory: &Memory| {
            let (first, last) = (view(memory, &out[0].id), view(memory, &out[2].id));
            assert_eq!(first.next_id.as_ref(), Some(&out[2].id));
            assert_eq!(last.previous_id.as_ref(), Some(&out[0].id));
            assert_eq!(last.position, 2);
        };
        check(&memory);
        // A second instance rebuilds its index from the store and agrees.
        check(&Memory::new(memory.core().clone()));
        drop(memory);
        let memory = memory_at(dir.path(), &clock);
        check(&memory);
        // The freed position takes a new turn; a retry after a forget recreates the old one.
        let again = memory.remember_conversation(batch("s", 0, chat())).unwrap();
        assert_eq!(again.iter().filter(|r| r.created).count(), 1);
        assert_eq!(again[1].id, out[1].id);
    }

    #[test]
    fn include_chain_does_not_follow_turn_links() {
        let (_dir, _clock, memory) = scratch();
        let out = memory.remember_conversation(batch("s", 0, chat())).unwrap();
        let report = memory
            .forget(
                &ForgetScope::Ids {
                    ids: vec![out[1].id.clone()],
                },
                &ForgetOptions {
                    include_chain: true,
                    ..ForgetOptions::default()
                },
            )
            .unwrap();
        assert_eq!(report.forgotten, vec![out[1].id.clone()]);
        assert_eq!(memory.history(&out[0].id).unwrap().len(), 1);
    }

    #[test]
    fn forgetting_a_superseded_turn_keeps_the_successor_a_turn() {
        let (_dir, _clock, memory) = scratch();
        let old = memory
            .remember_conversation(batch("s", 0, vec![item(User, "I live in Oslo")]))
            .unwrap();
        memory
            .remember(RememberInput {
                supersedes: Some(vec![old[0].id.clone()]),
                turn: Some(Turn {
                    session_id: "s".into(),
                    position: 1,
                    role: User,
                }),
                ..fact("new", "I live in Bergen")
            })
            .unwrap();
        memory
            .forget(
                &ForgetScope::Ids {
                    ids: vec![old[0].id.clone()],
                },
                &ForgetOptions::default(),
            )
            .unwrap();
        assert_eq!(view(&memory, "new").position, 1);
    }

    #[test]
    fn known_at_links_skip_later_turns() {
        let (_dir, clock, memory) = scratch();
        let first = memory
            .remember_conversation(batch("s", 0, vec![item(User, "tulips one")]))
            .unwrap();
        clock.set(5000);
        memory
            .remember_conversation(batch("s", 1, vec![item(User, "tulips two")]))
            .unwrap();
        let hits = recall(
            &memory,
            "tulips",
            RecallOptions {
                known_at: Some(2000),
                ..RecallOptions::default()
            },
        );
        assert_eq!(ids(&hits), [first[0].id.as_str()]);
        assert_eq!(hits[0].turn.as_ref().unwrap().next_id, None);
    }

    #[test]
    fn role_filter_applies_before_k() {
        let (_dir, _clock, memory) = scratch();
        let mut turns: Vec<TurnItem> = (0..8)
            .map(|i| item(Assistant, &format!("tulips tulips tulips {i}")))
            .collect();
        turns.push(item(
            User,
            "one mention of tulips among many other words here",
        ));
        turns.push(item(System, "tulips policy"));
        let out = memory.remember_conversation(batch("s", 0, turns)).unwrap();
        memory.remember(fact("plain", "tulips tulips")).unwrap();
        let only = |roles: Vec<TurnRole>, k| {
            memory.recall(
                "tulips",
                &RecallOptions {
                    roles: Some(roles),
                    k: Some(k),
                    ..RecallOptions::default()
                },
            )
        };
        assert_eq!(ids(&only(vec![User], 1).unwrap()), [out[8].id.as_str()]);
        assert_eq!(only(vec![User, System], 5).unwrap().len(), 2);
        assert_eq!(only(vec![Assistant], 100).unwrap().len(), 8);
        assert!(only(vec![Tool], 5).unwrap().is_empty());
        for bad in [vec![], vec![User, User]] {
            assert!(only(bad, 5).unwrap_err().is::<MemoryError>());
        }
        memory
            .forget(
                &ForgetScope::Ids {
                    ids: vec![out[8].id.clone()],
                },
                &ForgetOptions::default(),
            )
            .unwrap();
        assert!(only(vec![User], 5).unwrap().is_empty());
    }

    #[test]
    fn role_filter_combines_with_filters_validity_and_entities() {
        let (_dir, _clock, memory) = scratch();
        let turns = [User, Assistant, User]
            .into_iter()
            .enumerate()
            .map(|(i, role)| TurnItem {
                metadata: Some(json!({"topic": if i < 2 { "a" } else { "b" }})),
                entities: Some(vec![format!("e{i}")]),
                ..item(role, &format!("tulips {i}"))
            })
            .collect();
        let out = memory.remember_conversation(batch("s", 0, turns)).unwrap();
        // A validity window anywhere in the store takes recall down its temporal path.
        memory
            .remember(RememberInput {
                valid_to: Some(1),
                ..fact("old", "tulips expired")
            })
            .unwrap();
        let user = RecallOptions {
            roles: Some(vec![User]),
            ..RecallOptions::default()
        };
        let got = |options: RecallOptions| -> BTreeSet<String> {
            recall(&memory, "tulips", options)
                .into_iter()
                .map(|r| r.id)
                .collect()
        };
        let set =
            |i: &[usize]| -> BTreeSet<String> { i.iter().map(|&i| out[i].id.clone()).collect() };
        assert_eq!(got(user.clone()), set(&[0, 2]));
        assert_eq!(
            got(RecallOptions {
                filter: Some(json!({"topic": "a"})),
                ..user.clone()
            }),
            set(&[0])
        );
        assert_eq!(
            got(RecallOptions {
                entities: Some(vec!["e1".into(), "e2".into()]),
                ..user
            }),
            set(&[2])
        );
    }

    #[test]
    fn role_weight_reorders_and_neutral_weight_is_identical() {
        let (_dir, _clock, memory) = scratch();
        let out = memory
            .remember_conversation(batch(
                "s",
                0,
                vec![
                    item(Assistant, "tulips tulips tulips"),
                    item(User, "tulips grow slowly in the cold garden"),
                    // The weakest candidate: blend normalizes it to zero, which no weight lifts.
                    item(
                        System,
                        "a long note that names tulips once among very many other words so that \
                         it ranks below both of the others in every case",
                    ),
                ],
            ))
            .unwrap();
        let weighted = |weights: Option<RoleWeights>| {
            recall(
                &memory,
                "tulips",
                RecallOptions {
                    role_weights: weights,
                    explain: true,
                    ..RecallOptions::default()
                },
            )
        };
        let plain = weighted(None);
        assert_eq!(plain[0].id, out[0].id);
        assert_eq!(plain[0].explanation.as_ref().unwrap().role_factor, None);
        let neutral = weighted(Some(RoleWeights {
            user: Some(1.0),
            ..RoleWeights::default()
        }));
        for (a, b) in plain.iter().zip(&neutral) {
            assert_eq!((&a.id, a.score), (&b.id, b.score));
            assert_eq!(b.explanation.as_ref().unwrap().role_factor, Some(1.0));
        }
        let preferred = weighted(Some(RoleWeights {
            user: Some(4.0),
            ..RoleWeights::default()
        }));
        assert_eq!(preferred[0].id, out[1].id);
        assert_eq!(preferred[0].score, plain[1].score * 4.0);
        let explanation = preferred[0].explanation.as_ref().unwrap();
        assert_eq!(explanation.role_factor, Some(4.0));
        assert_eq!(explanation.final_score, Some(preferred[0].score));
        assert_eq!(explanation.retrieval_score, Some(plain[1].score));
        for bad in [-0.1, 4.1, f64::NAN, f64::INFINITY] {
            let options = RecallOptions {
                role_weights: Some(RoleWeights {
                    tool: Some(bad),
                    ..RoleWeights::default()
                }),
                ..RecallOptions::default()
            };
            let error = memory.recall("tulips", &options).unwrap_err();
            assert!(error.is::<MemoryError>(), "{bad}");
        }
    }

    #[test]
    fn unused_turn_options_serialize_as_before() {
        let (_dir, _clock, memory) = scratch();
        let id = memory
            .remember(RememberInput {
                text: "plain tulips".into(),
                ..RememberInput::default()
            })
            .unwrap()
            .id;
        // The default id of a plain fact is unchanged by the turn field.
        assert_eq!(id, "mem:0efefa71c691880634e749dae056985f");
        let keys = |value: serde_json::Value| -> BTreeSet<String> {
            value.as_object().unwrap().keys().cloned().collect()
        };
        let hit =
            serde_json::to_value(&recall(&memory, "tulips", RecallOptions::default())[0]).unwrap();
        let record = serde_json::to_value(memory.get(&id).unwrap().unwrap()).unwrap();
        for value in [&hit, &record] {
            assert!(!keys(value.clone()).contains("turn"));
        }
        let explanation = serde_json::to_value(
            memory
                .explain("tulips", &id, &RecallOptions::default())
                .unwrap(),
        )
        .unwrap();
        assert!(!keys(explanation).contains("roleFactor"));
        let request = serde_json::to_value(RememberInput::default()).unwrap();
        assert!(!keys(request).contains("turn"));
        let options = keys(serde_json::to_value(RecallOptions::default()).unwrap());
        assert!(!options.contains("roles") && !options.contains("roleWeights"));
    }

    #[test]
    fn collapse_duplicates_leaves_turns_alone() {
        let dir = tempfile::tempdir().unwrap();
        let config = MemoryConfig {
            consolidation: ConsolidationSpec::CollapseDuplicates,
            ..MemoryConfig::default()
        };
        let memory = Memory::with_config(open(dir.path()), config).unwrap();
        memory
            .remember_conversation(batch("s", 0, vec![item(User, "yes"), item(User, "yes")]))
            .unwrap();
        assert!(memory.summaries(false).iter().all(|f| f.turn.is_some()));
        let report = memory.consolidate(&ConsolidateOptions::default()).unwrap();
        assert!(report.created.is_empty());
        memory.remember(fact("a", "no")).unwrap();
        memory.remember(fact("b", "no")).unwrap();
        let report = memory.consolidate(&ConsolidateOptions::default()).unwrap();
        assert_eq!(report.created.len(), 1);
    }

    #[test]
    fn role_filter_excludes_observation_regions() {
        let (_dir, _clock, memory) = scratch();
        memory
            .call(
                "remember",
                json!({"episode": "e", "step": 0, "url": "http://shop/tulips", "tree": {
                    "role": "RootWebArea", "name": "tulips",
                    "children": [{"role": "button", "name": "order tulips", "handle": "1"}]}}),
            )
            .unwrap();
        let all = memory.call("recall", json!({"query": "tulips"})).unwrap();
        assert!(!all["results"].as_array().unwrap().is_empty());
        let only = memory
            .call("recall", json!({"query": "tulips", "roles": ["user"]}))
            .unwrap();
        assert!(only["results"].as_array().unwrap().is_empty());
    }

    #[test]
    fn json_dispatch_stores_a_conversation() {
        let (_dir, _clock, memory) = scratch();
        let request = json!({"sessionId": "s", "turns": [
            {"role": "user", "text": "tulips", "eventTime": 5.0},
            {"role": "assistant", "text": "roses"},
        ]});
        let out = memory.call("remember", request.clone()).unwrap();
        assert_eq!(out["remembered"].as_array().unwrap().len(), 2);
        let again = memory.call("remember", request).unwrap();
        assert_eq!(again["remembered"][0]["created"], false);
        let got = memory
            .call("get", json!({"id": out["remembered"][0]["id"]}))
            .unwrap();
        assert_eq!(
            got["fact"]["turn"],
            json!({"sessionId": "s", "position": 0, "role": "user",
                   "nextId": out["remembered"][1]["id"]})
        );
        for mixed in [
            json!({"sessionId": "s", "turns": [], "facts": []}),
            json!({"sessionId": "s", "turns": [{"role": "user", "text": "a"}], "text": "a"}),
            json!({"sessionId": "s", "turns": [{"role": "user", "text": "a", "subject": "x"}]}),
            json!({"turns": [{"role": "user", "text": "a"}]}),
        ] {
            let error = memory.call("remember", mixed).unwrap_err();
            assert!(error.is::<MemoryError>(), "{error:#}");
        }
    }
}

/// Equal in shape, keys and strings; floats within a last-place difference between platforms.
fn assert_same_output(actual: &serde_json::Value, golden: &serde_json::Value, at: &str) {
    use serde_json::Value;
    match (actual, golden) {
        (Value::Object(a), Value::Object(g)) => {
            let keys = |m: &serde_json::Map<String, Value>| m.keys().cloned().collect::<Vec<_>>();
            assert_eq!(keys(a), keys(g), "{at}");
            for (key, value) in a {
                assert_same_output(value, &g[key], &format!("{at}.{key}"));
            }
        }
        (Value::Array(a), Value::Array(g)) => {
            assert_eq!(a.len(), g.len(), "{at}");
            for (i, (a, g)) in a.iter().zip(g).enumerate() {
                assert_same_output(a, g, &format!("{at}[{i}]"));
            }
        }
        (Value::Number(a), Value::Number(g)) if a.is_f64() || g.is_f64() => {
            let (a, g) = (a.as_f64().unwrap(), g.as_f64().unwrap());
            assert!((a - g).abs() <= 1e-12, "{at}: {a} != {g}");
        }
        _ => assert_eq!(actual, golden, "{at}"),
    }
}

#[test]
fn default_recall_and_explain_output_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(5_000));
    let memory = memory_at(dir.path(), &clock);
    let call = |op: &str, request: serde_json::Value| memory.call(op, request).unwrap();
    call(
        "remember",
        json!({"facts": [
            {"id": "old", "text": "The station timetable lists the morning train.", "eventTime": 1000},
            {"id": "new", "text": "The station timetable lists the evening train.", "supersedes": ["old"]},
            {"id": "note", "text": "Bring the umbrella to the station.", "subject": "umbrella",
             "entities": ["station"], "metadata": {"group": "a"}, "sourceUri": "fixture:note"},
        ]}),
    );
    call(
        "remember",
        json!({"sessionId": "s", "turns": [
            {"role": "user", "text": "When does the train leave the station?"},
            {"role": "assistant", "text": "The train leaves the station at nine."},
        ]}),
    );
    call(
        "remember",
        json!({"episode": "trip", "step": 0, "tree": {"role": "main", "name": "station",
            "children": [{"role": "button", "name": "train timetable"}]}}),
    );
    let query = "station train timetable";
    let actual = json!({
        "recall": call("recall", json!({"query": query})),
        "explained": call("recall", json!({"query": query, "explain": true, "history": "all"})),
        "explain": call("explain", json!({"query": query, "id": "old"})),
    });
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/memory_default_output_v1.json"
    );
    if std::env::var_os("WARM_WRITE_GOLDEN").is_some() {
        std::fs::write(path, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
    }
    let golden = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_same_output(&actual, &golden, "$");
}

fn budget(tokens: u32) -> RecallOptions {
    RecallOptions {
        token_budget: Some(tokens),
        ..RecallOptions::default()
    }
}

fn packed(memory: &Memory, query: &str, options: &RecallOptions) -> RecallPack {
    let pack = memory.recall_packed(query, options).unwrap();
    let used: u32 = pack
        .results
        .iter()
        .map(|r| {
            let tokens = r.packed.as_ref().unwrap().tokens;
            let text = r.text.as_deref().unwrap();
            assert_eq!(tokens as usize, estimate_tokens(text), "{text:?}");
            tokens
        })
        .sum();
    assert_eq!(used, pack.packing.tokens_used);
    assert!(used <= options.token_budget.unwrap(), "{used}");
    pack
}

fn cut_reason(pack: &RecallPack, id: &str) -> Option<PackReason> {
    let cut = pack.packing.cut.as_ref()?;
    cut.iter().find(|c| c.id == id).map(|c| c.reason)
}

fn remember_all(memory: &Memory, facts: &[(&str, &str)]) {
    memory
        .remember_many(facts.iter().map(|(id, text)| fact(id, text)).collect())
        .unwrap();
}

#[test]
fn packed_recall_never_exceeds_the_budget_at_its_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    remember_all(
        &memory,
        &[
            ("a", "The harbour ferry leaves at noon from the north pier."),
            ("b", "Ferry tickets are sold in the harbour office."),
            ("c", "The harbour cafe opens early."),
        ],
    );
    let all = packed(&memory, "harbour ferry", &budget(200_000));
    assert_eq!(all.results.len(), 3);
    assert_eq!(all.packing.estimator, ESTIMATOR);
    assert_eq!(all.packing.candidates, 3);
    let total = all.packing.tokens_used;
    for (tokens, kept) in [(total - 1, 2), (total, 3), (total + 1, 3)] {
        let pack = packed(&memory, "harbour ferry", &budget(tokens));
        assert_eq!(pack.results.len(), kept, "{tokens}");
    }
    for tokens in [1, 95, 96] {
        packed(&memory, "harbour ferry", &budget(tokens));
    }
    // `k` caps the packed results.
    let options = RecallOptions {
        k: Some(1),
        explain: true,
        ..budget(1000)
    };
    let capped = packed(&memory, "harbour ferry", &options);
    assert_eq!(capped.results.len(), 1);
    assert_eq!(capped.packing.cut.as_ref().unwrap().len(), 2);
    assert!(capped
        .packing
        .cut
        .unwrap()
        .iter()
        .all(|c| c.reason == PackReason::Limit));
    // `recall` returns the same results.
    assert_eq!(
        memory.recall("harbour ferry", &budget(1000)).unwrap(),
        packed(&memory, "harbour ferry", &budget(1000)).results
    );
}

#[test]
fn packing_options_are_bounded_and_need_a_budget() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    remember_all(&memory, &[("a", "harbour")]);
    let invalid = |options: RecallOptions| {
        let error = memory.recall("harbour", &options).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<MemoryError>(),
                Some(MemoryError::Invalid(_))
            ),
            "{options:?}: {error:#}"
        );
    };
    let valid = |options: RecallOptions| {
        memory.recall("harbour", &options).unwrap();
    };
    invalid(budget(0));
    valid(budget(1));
    valid(budget(200_000));
    invalid(budget(200_001));
    for (tokens, ok) in [(31, false), (32, true), (8192, true), (8193, false)] {
        let options = RecallOptions {
            passage_tokens: Some(tokens),
            ..budget(100)
        };
        if ok {
            valid(options)
        } else {
            invalid(options)
        }
    }
    for options in [
        RecallOptions {
            passage_tokens: Some(100),
            ..Default::default()
        },
        RecallOptions {
            dedupe: Some(Dedupe::Flag(false)),
            ..Default::default()
        },
        RecallOptions {
            neighbors: Some(true),
            ..Default::default()
        },
        RecallOptions {
            k: Some(0),
            ..budget(10)
        },
        RecallOptions {
            candidate_limit: Some(0),
            ..budget(10)
        },
    ] {
        invalid(options);
    }
    assert!(memory
        .recall_packed("harbour", &RecallOptions::default())
        .is_err());
}

#[test]
fn packing_keeps_the_top_three_and_fills_by_value_per_token() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    let long = |tag: &str| format!("lantern beacon beacon {tag} {}", "filler words ".repeat(60));
    let mut facts: Vec<(String, String)> = (0..5)
        .map(|i| (format!("long{i}"), long(&format!("entry{i}"))))
        .collect();
    facts.extend((0..20).map(|i| (format!("short{i:02}"), format!("lantern note {i}"))));
    let facts: Vec<(&str, &str)> = facts
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    remember_all(&memory, &facts);
    let ranked = recall(
        &memory,
        "lantern beacon",
        RecallOptions {
            k: Some(25),
            ..Default::default()
        },
    );
    assert!(ids(&ranked[..3]).iter().all(|id| id.starts_with("long")));
    let options = RecallOptions {
        dedupe: Some(Dedupe::Flag(false)),
        explain: true,
        ..budget(600)
    };
    let pack = packed(&memory, "lantern beacon", &options);
    let reasons: Vec<PackReason> = pack
        .results
        .iter()
        .map(|r| {
            r.explanation
                .as_ref()
                .unwrap()
                .packing
                .as_ref()
                .unwrap()
                .reason
        })
        .collect();
    // Relevance order is rank order; the top three survive twenty cheap low ranked items.
    assert_eq!(ids(&pack.results[..3]), ids(&ranked[..3]));
    // The two orders take turns, so each takes some of the three.
    assert_eq!(reasons[0], PackReason::Rank);
    assert!(reasons[1..3].contains(&PackReason::Density));
    assert!(reasons[3..].contains(&PackReason::Density));
    assert!(pack.results.len() > 10, "k does not cap a budgeted recall");
    // Every candidate is a result or a cut, once.
    let mut seen: Vec<&str> = ids(&pack.results);
    seen.extend(
        pack.packing
            .cut
            .as_ref()
            .unwrap()
            .iter()
            .map(|c| c.id.as_str()),
    );
    seen.sort_unstable();
    let mut all = ids(&ranked);
    all.sort_unstable();
    assert_eq!(seen, all);
    // explain reports the same decision for one fact.
    for result in &pack.results[..4] {
        let explanation = memory
            .explain("lantern beacon", &result.id, &options)
            .unwrap();
        assert_eq!(
            explanation.packing,
            result.explanation.as_ref().unwrap().packing
        );
    }
    let cut = &pack.packing.cut.as_ref().unwrap()[0];
    let explanation = memory.explain("lantern beacon", &cut.id, &options).unwrap();
    assert_eq!(explanation.packing.unwrap().reason, cut.reason);
    remember_all(&memory, &[("unrelated", "a quiet afternoon")]);
    let explanation = memory
        .explain("lantern beacon", "unrelated", &options)
        .unwrap();
    assert_eq!(
        explanation.packing.unwrap().reason,
        PackReason::NotCandidate
    );
    assert!(memory
        .explain("lantern beacon", "unrelated", &Default::default())
        .unwrap()
        .packing
        .is_none());
}

#[test]
fn half_the_budget_follows_rank_order_whatever_the_lengths() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    let long = format!("lantern beacon {}", "filler words ".repeat(60));
    let mut facts: Vec<(String, String)> = (0..3)
        .map(|i| (format!("top{i}"), format!("lantern beacon beacon {i}")))
        .collect();
    facts.push(("long".into(), long));
    facts.extend((0..30).map(|i| {
        (
            format!("short{i:02}"),
            format!("lantern note {i} {}", "quiet words ".repeat(14)),
        )
    }));
    let facts: Vec<(&str, &str)> = facts
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    remember_all(&memory, &facts);
    let ranked = recall(
        &memory,
        "lantern beacon",
        RecallOptions {
            k: Some(40),
            ..Default::default()
        },
    );
    assert_eq!(ranked[3].id, "long");
    let options = RecallOptions {
        dedupe: Some(Dedupe::Flag(false)),
        explain: true,
        ..budget(600)
    };
    let pack = packed(&memory, "lantern beacon", &options);
    let reason = |id: &str| {
        let result = pack.results.iter().find(|r| r.id == id).unwrap();
        let explanation = result.explanation.as_ref().unwrap();
        explanation.packing.as_ref().unwrap().reason
    };
    // Shortness alone would spend everything on the short notes first.
    assert_eq!(reason("long"), PackReason::Rank);
    assert!(pack
        .results
        .iter()
        .any(|r| reason(&r.id) == PackReason::Density));
    // A candidate that both orders reach is reported once.
    let mut seen: Vec<&str> = ids(&pack.results);
    let cut = pack.packing.cut.as_ref().unwrap();
    seen.extend(cut.iter().map(|c| c.id.as_str()));
    seen.sort_unstable();
    let mut all = ids(&ranked);
    all.sort_unstable();
    assert_eq!(seen, all);
}

#[test]
fn packed_results_are_the_same_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let options = RecallOptions {
        explain: true,
        ..budget(120)
    };
    let run = |memory: &Memory| {
        let pack = packed(memory, "orchard harvest", &options);
        let results: Vec<_> = pack
            .results
            .iter()
            .map(|r| (r.id.clone(), r.text.clone(), r.packed.clone()))
            .collect();
        (results, pack.packing)
    };
    let clock = Arc::new(ManualClock::new(100));
    let first = {
        let memory = memory_at(dir.path(), &clock);
        for i in 0..30 {
            memory
                .remember(fact(
                    &format!("f{i}"),
                    &format!(
                        "orchard harvest report number {i} {}",
                        "apple ".repeat(i % 7)
                    ),
                ))
                .unwrap();
        }
        run(&memory)
    };
    assert_eq!(run(&memory_at(dir.path(), &clock)), first);
}

#[test]
fn a_long_fact_is_returned_as_its_matching_passage() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    let filler = "Café crème — the weather stayed mild 😀 all week. ".repeat(20);
    let needle = "The spare key is under the blue flowerpot.";
    // Stored text reads back without trailing whitespace.
    let text = format!("{filler}{needle} 安裝後請重新啟動。\n{}", filler.trim_end());
    remember_all(&memory, &[("long", &text)]);
    let options = RecallOptions {
        passage_tokens: Some(32),
        ..budget(1000)
    };
    let pack = packed(&memory, "spare key flowerpot", &options);
    let result = &pack.results[0];
    let delivered = result.text.as_deref().unwrap();
    assert!(delivered.contains(needle), "{delivered:?}");
    assert!(result.packed.as_ref().unwrap().tokens <= 32);
    let at = result.packed.as_ref().unwrap().passage.unwrap();
    assert_eq!(
        &text[at.start_byte as usize..at.end_byte as usize],
        delivered
    );
    let utf16: Vec<u16> = text.encode_utf16().collect();
    assert_eq!(
        String::from_utf16(&utf16[at.start_utf16 as usize..at.end_utf16 as usize]).unwrap(),
        delivered
    );
    let chars: String = text
        .chars()
        .skip(at.start_char as usize)
        .take((at.end_char - at.start_char) as usize)
        .collect();
    assert_eq!(chars, delivered);
    // Without a match the passage is the head; a whole fact has no passage.
    let head = packed(&memory, "weather zebra", &budget(200));
    assert!(text.starts_with(head.results[0].text.as_deref().unwrap()));
    let whole = packed(&memory, "spare key", &budget(200_000));
    let whole = &whole.results[0];
    assert_eq!(whole.text.as_deref(), Some(text.as_str()));
    assert!(whole.packed.as_ref().unwrap().passage.is_none());
    // One unbroken run is split at a character boundary.
    remember_all(&memory, &[("run", &format!("quartz {}", "é".repeat(500)))]);
    let options = RecallOptions {
        passage_tokens: Some(32),
        ..budget(64)
    };
    let pack = packed(&memory, "quartz", &options);
    assert!(pack.results.iter().any(|r| r.id == "run"));
}

#[test]
fn near_duplicates_are_cut_unless_something_tells_them_apart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(100));
    let memory = memory_at(dir.path(), &clock);
    let base = "The committee approved the garden plan for the eastern courtyard after a long \
                discussion about drainage, paving, planting beds, benches and evening lighting \
                along the two paths";
    let mut facts = vec![
        fact("original", base),
        fact("copy", &format!("{base}!")),
        fact("nearly", &format!("{base} too")),
        fact("negated", &base.replace("approved", "never approved")),
        fact("numbered", &format!("{base} 7")),
    ];
    let mut dated = fact("dated", base);
    dated.event_time = Some(50);
    facts.push(dated);
    let mut expired = fact("expired", base);
    expired.valid_to = Some(10);
    facts.push(expired);
    memory.remember_many(facts).unwrap();
    memory
        .remember_conversation(TurnBatch {
            session_id: "s".into(),
            start_position: None,
            turns: vec![TurnItem {
                id: Some("spoken".into()),
                text: base.into(),
                ..Default::default()
            }],
        })
        .unwrap();
    let options = RecallOptions {
        history: Some(HistoryMode::All),
        dedupe: Some(Dedupe::Mode(DedupeMode::Similar)),
        explain: true,
        ..budget(4000)
    };
    let pack = packed(&memory, "garden plan courtyard", &options);
    let mut kept = ids(&pack.results);
    kept.sort_unstable();
    let cut = pack.packing.cut.as_ref().unwrap();
    assert_eq!(cut.len(), 2, "{cut:?}");
    for entry in cut {
        assert_eq!(entry.reason, PackReason::Duplicate);
        assert!(kept.contains(&entry.duplicate_of.as_deref().unwrap()));
    }
    for id in ["negated", "numbered", "dated", "expired", "spoken"] {
        assert!(kept.contains(&id), "{id}: {kept:?}");
    }
    let off = RecallOptions {
        dedupe: Some(Dedupe::Flag(false)),
        ..options
    };
    assert_eq!(
        packed(&memory, "garden plan courtyard", &off).results.len(),
        8
    );
}

#[test]
fn neighbor_turns_fill_only_what_is_left_and_pass_the_same_filters() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(100));
    let memory = memory_at(dir.path(), &clock);
    let turn = |id: &str, role, text: &str| TurnItem {
        id: Some(id.into()),
        role,
        text: text.into(),
        ..Default::default()
    };
    use TurnRole::{Assistant, User};
    memory
        .remember_conversation(TurnBatch {
            session_id: "s".into(),
            start_position: None,
            turns: vec![
                turn("before", Assistant, "Shall we begin?"),
                turn("hit", User, "My bicycle is painted turquoise."),
                turn("after", Assistant, "Noted, a fine colour."),
                turn("far", User, "Goodbye for now."),
            ],
        })
        .unwrap();
    let query = "bicycle turquoise";
    let plain = packed(&memory, query, &budget(1000));
    assert_eq!(ids(&plain.results), ["hit"]);
    let with = RecallOptions {
        neighbors: Some(true),
        explain: true,
        ..budget(1000)
    };
    let pack = packed(&memory, query, &with);
    assert_eq!(ids(&pack.results), ["hit", "before", "after"]);
    for neighbor in &pack.results[1..] {
        assert_eq!(neighbor.score, 0.0);
        let packed = neighbor.packed.as_ref().unwrap();
        assert_eq!(packed.neighbor_of.as_deref(), Some("hit"));
        let explanation = neighbor.explanation.as_ref().unwrap();
        assert_eq!(
            explanation.packing.as_ref().unwrap().reason,
            PackReason::Neighbor
        );
        assert_eq!(
            memory.explain(query, &neighbor.id, &with).unwrap().packing,
            explanation.packing
        );
    }
    // Neighbors count toward `k`, the budget, the roles and the filters.
    let k = RecallOptions {
        k: Some(2),
        ..with.clone()
    };
    assert_eq!(ids(&packed(&memory, query, &k).results), ["hit", "before"]);
    let tight = RecallOptions {
        token_budget: Some(plain.packing.tokens_used),
        ..with.clone()
    };
    assert_eq!(ids(&packed(&memory, query, &tight).results), ["hit"]);
    let users = RecallOptions {
        roles: Some(vec![User]),
        ..with.clone()
    };
    assert_eq!(ids(&packed(&memory, query, &users).results), ["hit"]);
    // A turn ingested after `knownAt` is no neighbor, and a forgotten one is never returned.
    memory
        .forget(
            &ForgetScope::Ids {
                ids: vec!["before".into()],
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    let pack = packed(&memory, query, &with);
    assert_eq!(ids(&pack.results), ["hit", "after"]);
    assert_eq!(cut_reason(&pack, "before"), None);
}

#[test]
fn coverage_is_the_best_share_of_the_query_found_in_one_result() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    remember_all(
        &memory,
        &[("a", "violin lessons"), ("b", "tuesday mornings")],
    );
    let coverage = |query: &str| packed(&memory, query, &budget(100)).packing.coverage;
    assert_eq!(coverage("violin lessons"), Some(1.0));
    let partial = coverage("violin tuesday").unwrap();
    assert!(partial > 0.0 && partial < 1.0, "{partial}");
    assert_eq!(coverage("submarine"), Some(0.0));
    assert_eq!(coverage("?!"), None);
}

#[test]
fn chronological_order_sorts_without_changing_the_selection() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let memory = memory_at(dir.path(), &clock);
    let at = |id: &str, text: &str, time| RememberInput {
        event_time: time,
        ..fact(id, text)
    };
    memory
        .remember_many(vec![
            at("late", "piano piano piano recital", Some(300)),
            at("early", "piano recital notes", Some(100)),
            at("ingested", "piano tuning", None),
            at("middle", "piano", Some(200)),
        ])
        .unwrap();
    for base in [RecallOptions::default(), budget(1000)] {
        let relevance = recall(&memory, "piano recital", base.clone());
        let options = RecallOptions {
            order: Some(RecallOrder::Chronological),
            ..base
        };
        let ordered = recall(&memory, "piano recital", options);
        assert_eq!(ids(&ordered), ["early", "middle", "late", "ingested"]);
        assert_eq!(ordered.len(), relevance.len());
    }
}

#[test]
fn forgotten_text_is_in_no_packed_reply() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    remember_all(
        &memory,
        &[("secret", "amber passphrase"), ("kept", "amber lamp")],
    );
    memory
        .forget(
            &ForgetScope::Ids {
                ids: vec!["secret".into()],
            },
            &ForgetOptions::default(),
        )
        .unwrap();
    let options = RecallOptions {
        explain: true,
        ..budget(100)
    };
    let reply = serde_json::to_string(&packed(&memory, "amber passphrase", &options)).unwrap();
    assert!(!reply.contains("secret"), "{reply}");
}

#[test]
fn experience_results_count_against_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    let facts: Vec<RememberInput> = (0..15)
        .map(|i| fact(&format!("f{i:02}"), &format!("station note {i}")))
        .collect();
    memory.remember_many(facts).unwrap();
    memory
        .call(
            "remember",
            json!({"episode": "trip", "step": 0, "tree": {"role": "main", "name": "station",
                "children": [{"role": "button", "name": "station timetable"}]}}),
        )
        .unwrap();
    let options = RecallOptions {
        dedupe: Some(Dedupe::Flag(false)),
        ..budget(10_000)
    };
    // The pool is not cut to the default k of 10 when regions merge in.
    let pack = packed(&memory, "station", &options);
    assert!(pack.results.len() > 15, "{}", pack.results.len());
    assert!(pack.results.iter().any(|r| r.id.starts_with("experience:")));
    packed(&memory, "station", &budget(12));
}

fn both_kept(first: RememberInput, second: RememberInput) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(100));
    let memory = memory_at(dir.path(), &clock);
    memory.remember_many(vec![first, second]).unwrap();
    let options = RecallOptions {
        history: Some(HistoryMode::All),
        ..budget(100_000)
    };
    packed(&memory, "harbour", &options).results.len() == 2
}

#[test]
fn default_deduplication_keeps_every_distinct_fact() {
    let long = |city: &str, day: &str| {
        format!(
            "The harbour committee met and agreed that the annual regatta will be held in {city} \
             on the first {day} of June, with the usual mooring fees, safety briefings, volunteer \
             rota, prize table, catering tent, first aid post and evening concert on the quay"
        )
    };
    for (a, b) in [
        ("harbour is -5 degrees", "harbour is 5 degrees"),
        ("harbour moved -500", "harbour moved 500"),
        ("harbour depth > 3", "harbour depth < 3"),
        ("harbour == open", "harbour != open"),
        ("harbour code is C++", "harbour code is C#"),
        ("harbour code is C#", "harbour code is C"),
        ("harbour toll 5%", "harbour toll 5"),
        ("harbour toll $300", "harbour toll €300"),
        (&long("Lisbon", "Sunday"), &long("Porto", "Sunday")),
        (&long("Lisbon", "Sunday"), &long("Lisbon", "Monday")),
    ] {
        assert!(both_kept(fact("a", a), fact("b", b)), "{a:?} {b:?}");
    }
    let text = "The harbour ferry is late.";
    let with = |id: &str, change: fn(&mut RememberInput)| {
        let mut input = fact(id, text);
        change(&mut input);
        input
    };
    let changes: [fn(&mut RememberInput); 5] = [
        |f| f.subject = Some("bob".into()),
        |f| f.entities = Some(vec!["bob".into()]),
        |f| f.event_time = Some(50),
        |f| f.valid_from = Some(1),
        |f| f.valid_to = Some(1_000),
    ];
    for (n, change) in changes.into_iter().enumerate() {
        assert!(both_kept(fact("a", text), with("b", change)), "{n}");
    }
    for other in [text, "  the   HARBOUR ferry\nis late "] {
        assert!(!both_kept(fact("a", text), fact("b", other)), "{other:?}");
    }
    assert!(both_kept(
        fact("a", text),
        fact("b", "The harbour ferry is late!?…")
    ));
}

#[test]
fn similarity_deduplication_is_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    let long = |city: &str| {
        format!(
            "The harbour committee met and agreed that the annual regatta will be held in {city} \
             with the usual mooring fees, safety briefings, volunteer rota, prize table, catering \
             tent, first aid post, evening concert, lantern parade, rowing heats, sailing final, \
             swimming race, fish market, craft stalls, brass band, pottery demonstration, poetry \
             reading, knot tying contest, model boat pond, weather station tour, lifeboat open \
             day, chandlery discount, photography exhibition and fireworks on the quay"
        )
    };
    remember_all(&memory, &[("a", &long("Lisbon")), ("b", &long("Porto"))]);
    let count = |dedupe: serde_json::Value| {
        let request = json!({"query": "harbour", "tokenBudget": 1000, "dedupe": dedupe});
        let reply = memory.call("recall", request).unwrap();
        reply["results"].as_array().unwrap().len()
    };
    assert_eq!(count(json!(true)), 2);
    assert_eq!(count(json!("similar")), 1);
    assert_eq!(count(json!(false)), 2);
}

#[test]
fn budgeted_explain_succeeds_where_recall_does() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    remember_all(&memory, &[("a", "harbour one"), ("b", "harbour two")]);
    for (k, candidate_limit) in [(None, 5), (Some(10), 5), (Some(100), 50), (None, 1)] {
        let options = RecallOptions {
            k,
            candidate_limit: Some(candidate_limit),
            ..budget(100)
        };
        let results = memory.recall("harbour", &options).unwrap();
        let explanation = memory.explain("harbour", &results[0].id, &options).unwrap();
        assert_eq!(explanation.packing.unwrap().reason, PackReason::Rank);
    }
}

fn vector_memory(path: &std::path::Path) -> Memory {
    let config = WarmConfig {
        embedding_space: Some(EmbeddingSpace {
            model: "test".into(),
            revision: "1".into(),
            dimensions: 4,
            normalization: "l2".into(),
            metric: "cosine".into(),
        }),
        ..WarmConfig::unencrypted()
    };
    let core = WarmCore::new(DIM, Some(path.display().to_string()), Some(config)).unwrap();
    Memory::new(Arc::new(core))
}

#[test]
fn a_semantic_floor_admits_no_unscored_neighbor() {
    let dir = tempfile::tempdir().unwrap();
    let memory = vector_memory(dir.path());
    memory
        .remember_conversation(TurnBatch {
            session_id: "s".into(),
            start_position: None,
            turns: [("hit", "harbour"), ("next", "weather")]
                .into_iter()
                .map(|(id, text)| TurnItem {
                    id: Some(id.into()),
                    text: text.into(),
                    embedding: Some(vec![1.0, 0.0, 0.0, 0.0]),
                    ..Default::default()
                })
                .collect(),
        })
        .unwrap();
    let options = RecallOptions {
        neighbors: Some(true),
        candidate_limit: Some(1),
        embedding: Some(vec![1.0, 0.0, 0.0, 0.0]),
        ..budget(100)
    };
    assert_eq!(packed(&memory, "harbour", &options).results.len(), 2);
    let floor = RecallOptions {
        min_semantic_score: Some(0.5),
        ..options
    };
    assert_eq!(ids(&packed(&memory, "harbour", &floor).results), ["hit"]);
}

#[test]
fn rejected_neighbors_are_listed_as_cut() {
    use TurnRole::User;
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    memory
        .remember_conversation(TurnBatch {
            session_id: "s".into(),
            start_position: None,
            turns: [
                ("before", "weather talk ".repeat(20)),
                ("hit", "the spare key".into()),
                ("after", "the spare key".into()),
            ]
            .into_iter()
            .map(|(id, text)| TurnItem {
                id: Some(id.into()),
                text,
                role: User,
                ..Default::default()
            })
            .collect(),
        })
        .unwrap();
    let options = RecallOptions {
        k: Some(3),
        candidate_limit: Some(1),
        neighbors: Some(true),
        explain: true,
        ..budget(8)
    };
    let pack = packed(&memory, "spare key", &options);
    assert_eq!(pack.results.len(), 1);
    let first = pack.results[0].id.clone();
    let cut = pack.packing.cut.as_ref().unwrap();
    assert!(!cut.is_empty());
    for entry in cut {
        assert_ne!(entry.id, first);
        let explanation = memory.explain("spare key", &entry.id, &options).unwrap();
        assert_eq!(explanation.packing.unwrap().reason, entry.reason);
    }
}

#[test]
fn a_long_run_of_whitespace_costs_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::new(open(dir.path()));
    let text = format!("harbour{}ferry", " ".repeat(60_000));
    remember_all(&memory, &[("a", &text)]);
    let pack = packed(&memory, "harbour", &budget(8));
    assert!(pack
        .results
        .iter()
        .all(|r| r.text.as_ref().unwrap().len() < 200));
}

#[test]
fn a_question_exclamation_source_or_metadata_is_not_a_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1));
    let memory = memory_at(dir.path(), &clock);
    let with = |id: &str, text: &str, uri: Option<&str>, metadata: Option<serde_json::Value>| {
        RememberInput {
            source_uri: uri.map(str::to_owned),
            metadata,
            ..fact(id, text)
        }
    };
    memory
        .remember_many(vec![
            with("asked", "the harbour gate is open?", None, None),
            with("stated", "the harbour gate is open.", None, None),
            with("shouted", "the harbour gate is open!", None, None),
            with("bare", "the harbour gate is open", None, None),
            with("north", "harbour ferry docked", Some("log:north"), None),
            with("south", "harbour ferry docked", Some("log:south"), None),
            with("red", "harbour buoy lit", None, Some(json!({"c": "red"}))),
            with(
                "green",
                "harbour buoy lit",
                None,
                Some(json!({"c": "green"})),
            ),
        ])
        .unwrap();
    let pack = packed(&memory, "harbour gate ferry buoy", &budget(4000));
    let kept = ids(&pack.results);
    for id in ["asked", "shouted", "north", "south", "red", "green"] {
        assert!(kept.contains(&id), "{id}: {kept:?}");
    }
    // A final period alone is ignored.
    assert_eq!(
        usize::from(kept.contains(&"stated")) + usize::from(kept.contains(&"bare")),
        1,
        "{kept:?}"
    );
}
