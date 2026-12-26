# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""Tests for writerslogic_warm.Warm: in-process document search, memory and vectors.

Run against an installed build of the extension:
    maturin develop --release && pytest tests/python
"""
import os

import numpy as np
import pytest

import writerslogic_warm as hm


def test_retained_history_preserves_document_versions(tmp_path):
    store = hm.Warm(256, str(tmp_path / "history"))
    store.memorize_document({"id": "scene", "version": "v1", "text": "café🙂 evidence"})
    before = store.query_history({"kind": "bounds"})["bounds"]["latest"]
    store.memorize_document({"id": "scene", "version": "v2", "text": "correction"})
    after = store.query_history({"kind": "bounds"})["bounds"]["latest"]
    at = {"position": before}
    doc = store.query_history({"kind": "document", "at": at, "id": "scene"})["document"]
    assert (doc["version"], doc["text"]) == ("v1", "café🙂 evidence")
    matches = store.query_history({"kind": "search", "at": at, "query": "evidence"})["results"]
    assert matches[0]["endByte"] == len(doc["text"].encode())
    revisions = store.query_history({"kind": "revisions", "from": before, "to": after})
    assert [r["version"] for r in revisions["revisions"]] == ["v1", "v2"]
    with pytest.raises(ValueError, match=r"\[invalid_request\]"):
        store.query_history({"kind": "unknown"})
    for timeout in (0, 600_001):
        with pytest.raises(ValueError, match=r"\[invalid_request\]"):
            store.query_history({"kind": "bounds"}, timeout_ms=timeout)
    for timeout in (599_999, 600_000):
        assert store.query_history({"kind": "bounds"}, timeout_ms=timeout)["bounds"]["latest"] == after


def test_document_search_memory_and_vectors(tmp_path):
    store = hm.Warm(1024, str(tmp_path / "store"))
    assert store.memorize_document({"id": "harbor", "text": "The harbor opens at six in the morning."}) >= 1
    store.memorize_document({"id": "market", "text": "The market sells fresh bread and cheese on Sundays."})
    hits = store.search_documents("when does the harbor open", {"k": 2})
    assert hits[0]["documentId"] == "harbor"

    remembered = store.memory_call("remember", {"text": "Ada prefers tea", "subject": "ada"})
    assert remembered["remembered"][0]["created"]
    recalled = store.recall("what does Ada prefer")
    assert recalled["results"][0]["text"] == "Ada prefers tea"

    rng = np.random.default_rng(3)
    rows = rng.normal(size=(50, 16)).astype(np.float32)
    for i, row in enumerate(rows):
        store.memorize_vector(f"v{i}", row.tolist())
    best = store.query_vector(rows[7].tolist(), 3)
    assert best[0][0] == "v7" and best[0][1] > 0.999

    del store
    reopened = hm.Warm(1024, str(tmp_path / "store"))
    assert reopened.search_documents("harbor", {"k": 1})[0]["documentId"] == "harbor"
    assert reopened.query_vector(rows[7].tolist(), 1)[0][0] == "v7"


FACTS = [
    ("car", "the car broke down on the highway", [1.0, 0.0, 0.0]),
    ("auto", "my automobile stopped working", [0.9, 0.1, 0.0]),
    ("order", "order zx81q7 shipped on monday", [0.0, 1.0, 0.0]),
    ("garden", "tomatoes need watering twice a week", [0.0, 0.0, 1.0]),
]


def _ids(result):
    return [r["id"] for r in result["results"]]


def _vector_store(path):
    store = hm.Warm(256, str(path), embedding_dimensions=3)
    for fact_id, text, vector in FACTS:
        store.remember({"id": fact_id, "text": text, "embedding": vector})
    return store


def test_recall_is_hybrid_when_the_caller_supplies_vectors(tmp_path):
    store = _vector_store(tmp_path / "s")
    lexical = store.recall("the vehicle failed", {"k": 2, "embedding": [1, 0, 0], "semanticWeight": 0})
    assert "auto" not in _ids(lexical)
    hybrid = store.recall("the vehicle failed", {"k": 2, "embedding": np.array([1.0, 0.0, 0.0])})
    assert set(_ids(hybrid)) == {"car", "auto"}
    # The exact term is in "order"; the query vector points at "garden". Dense alone misses it.
    dense = store.recall("zx81q7", {"k": 1, "embedding": [0, 0.2, 1], "lexicalWeight": 0})
    assert _ids(dense) == ["garden"]
    fused = store.recall("zx81q7", {"k": 2, "embedding": [0, 0.2, 1], "fusion": "rrf"})
    assert _ids(fused) == ["order", "garden"]
    # A query without an embedding on a store that has vectors ranks lexically.
    assert _ids(store.recall("zx81q7", {"k": 1})) == ["order"]


def test_embedding_errors_are_clear(tmp_path):
    store = hm.Warm(256, str(tmp_path / "s"), embedding_dimensions=3)
    with pytest.raises(ValueError, match="2 values; the store's embedding space has 3 dimensions"):
        store.remember({"id": "a", "text": "some text", "embedding": [1.0, 0.0]})
    with pytest.raises(ValueError, match="finite|JSON compliant"):
        store.remember({"id": "a", "text": "some text", "embedding": [1.0, float("nan"), 0.0]})
    with pytest.raises(ValueError, match="finite|JSON compliant"):
        store.recall("some", {"embedding": np.array([1.0, np.inf, 0.0])})
    with pytest.raises(ValueError, match="all zeros"):
        store.recall("some", {"embedding": [0, 0, 0]})
    with pytest.raises(ValueError, match="4 values"):
        store.recall("some", {"embedding": [1, 0, 0, 0]})
    assert store.memory_call("get", {"id": "a"})["fact"] is None
    plain = hm.Warm(256, str(tmp_path / "plain"))
    with pytest.raises(ValueError, match="embedding space"):
        plain.remember({"id": "a", "text": "some text", "embedding": [1.0, 0.0, 0.0]})
    with pytest.raises(ValueError, match="not both"):
        hm.Warm(256, str(tmp_path / "both"), embedder=object(), embedding_dimensions=3)


def test_stores_without_vectors_rank_as_before(tmp_path):
    plain = hm.Warm(256, str(tmp_path / "plain"))
    spaced = hm.Warm(256, str(tmp_path / "spaced"), embedding_dimensions=3)
    for store in (plain, spaced):
        for fact_id, text, _ in FACTS:
            store.remember({"id": fact_id, "text": text})
    for query in ("car highway", "zx81q7 monday", "tomatoes", "unseen words"):
        a, b = plain.recall(query, {"k": 4}), spaced.recall(query, {"k": 4})
        assert [(r["id"], r["score"]) for r in a["results"]] == [(r["id"], r["score"]) for r in b["results"]]


@pytest.mark.skipif(not os.environ.get("WARM_TEST_EMBEDDER"), reason="needs the local embedding model")
def test_embedder_makes_recall_hybrid_in_the_engine(tmp_path):
    embedder = hm.Embedder()
    store = hm.Warm(1024, str(tmp_path / "s"), embedder=embedder)
    store.remember({"id": "a", "text": "The harbor opens at six in the morning."})
    store.remember({"id": "b", "text": "The market sells fresh bread and cheese on Sundays."})
    hits = store.recall("when do the boats start sailing", {"k": 1, "explain": True})
    assert hits["results"][0]["id"] == "a"
    assert hits["results"][0]["explanation"]["semanticScore"] is not None
    lexical = store.recall("harbor", {"k": 1, "semanticWeight": 0, "explain": True})
    assert lexical["results"][0]["explanation"]["semanticScore"] is None


FORM_PAGE = "\n".join([
    "RootWebArea 'Checkout'",
    "\t[12] textbox 'Email', required, value='a@b.c'",
    "\t[13] combobox 'Country', expanded=False",
    "\t\t[14] option 'Chile', selected=True",
    "\t\t[15] option 'Peru'",
    "\t[16] button 'Pay'",
])


def _observation(step, page):
    return {"episode": "run-1", "step": step, "url": "http://shop/checkout",
            "tree": {"role": "RootWebArea", "name": "Checkout"}, "accessibilityTree": page}


def test_experience_form_tables_round_trip(tmp_path):
    store = hm.Warm(1024, str(tmp_path / "store"))
    store.remember(_observation(0, FORM_PAGE))
    store.remember(_observation(1, FORM_PAGE.replace("a@b.c", "x@y.z")))
    header = "- Form controls (structured from the page text; * = selected option):\n"
    expected = [
        header + "  textbox 'Email' value='a@b.c', required\n"
        "  combobox 'Country' expanded=False options: *Chile | Peru\n  button 'Pay'\n",
        header + "  textbox 'Email' value='x@y.z', required\n"
        "  [2 controls unchanged from an earlier state omitted]\n",
        "",
    ]
    assert store.experience_form_tables([("run-1", 0), ("run-1", 1), ("run-1", 9)]) == expected
    del store
    assert hm.Warm(1024, str(tmp_path / "store")).experience_form_tables(
        [("run-1", 0), ("run-1", 1), ("run-1", 9)]) == expected


def test_experience_form_state_switch_off_stores_no_controls(tmp_path):
    store = hm.Warm(1024, str(tmp_path / "store"), experience_form_state=False)
    store.remember(_observation(0, FORM_PAGE))
    assert store.experience_form_tables([("run-1", 0)]) == [""]


def test_master_key_path_outside_the_store(tmp_path):
    store, key = str(tmp_path / "store"), tmp_path / "keys" / "nested" / "master.key"
    first = hm.Warm(1024, store, master_key_path=str(key))
    first.memorize_document({"id": "harbor", "text": "The harbor opens at six."})
    del first
    assert key.stat().st_size == 32
    if os.name == "posix":
        assert key.stat().st_mode & 0o777 == 0o600
    assert not (tmp_path / "store" / "master.key").exists()

    kept = key.read_bytes()
    key.unlink()
    with pytest.raises(Exception, match="master key"):
        hm.Warm(1024, store, master_key_path=str(key))
    assert not key.exists()

    key.write_bytes(b"\x07" * 32)
    key.chmod(0o600)
    with pytest.raises(Exception, match="does not open this store"):
        hm.Warm(1024, store, master_key_path=str(key))

    key.write_bytes(kept)
    key.chmod(0o600)
    reopened = hm.Warm(1024, store, master_key_path=str(key))
    assert reopened.search_documents("harbor", {"k": 1})[0]["documentId"] == "harbor"
    with pytest.raises(Exception, match="not a directory"):
        hm.Warm(1024, str(tmp_path / "other"), master_key_path=str(key.parent))


def test_read_only_reader_uses_the_external_master_key(tmp_path):
    path, key = str(tmp_path / "store"), tmp_path / "keys" / "master.key"
    with hm.Warm(1024, path, master_key_path=str(key)) as writer:
        writer.memorize_document({"id": "one", "text": "harbor opens at six"})
        reader = hm.Warm.open_read_only(1024, path, master_key_path=str(key))
        assert reader.search_documents("harbor", {"k": 1})[0]["documentId"] == "one"
        writer.memorize_document({"id": "two", "text": "market opens at nine"})
        assert reader.refresh() is True
        assert reader.search_documents("market", {"k": 1})[0]["documentId"] == "two"
        reader.close()
        with pytest.raises(Exception, match="master key"):
            hm.Warm.open_read_only(1024, path)


def test_read_only_reader_refresh_and_context_manager(tmp_path):
    path = str(tmp_path / "store")
    with hm.Warm(1024, path) as writer:
        writer.memorize_document({"id": "one", "text": "first committed document"})
        reader = hm.Warm.open_read_only(1024, path)
        assert reader.read_only and not writer.read_only
        assert reader.refresh() is False

        writer.memorize_document({"id": "two", "text": "second committed document"})
        with pytest.raises(hm.ReadOnlyError):
            reader.memorize_document({"id": "x", "text": "denied"})
        assert reader.refresh() is True
        assert reader.refresh() is False
        hits = reader.search_documents("second committed", {"k": 2})
        assert "two" in {hit["documentId"] for hit in hits}
        reader.close()
        assert not os.path.exists(os.path.join(path, ".hms.readers"))


def test_close_releases_the_lock_and_later_calls_fail(tmp_path):
    path = str(tmp_path / "store")
    store = hm.Warm(1024, path)
    store.memorize_document({"id": "one", "text": "committed before close"})
    with pytest.raises(hm.StoreLockedError, match="already open"):
        hm.Warm(1024, path)
    store.close()
    store.close()
    assert store.closed
    with pytest.raises(hm.StoreClosedError):
        store.memorize_document({"id": "two", "text": "late"})
    with hm.Warm(1024, path) as again:
        assert not again.closed
    assert again.closed


def test_write_batch_is_atomic_ordered_and_reports_each_operation(tmp_path):
    path = str(tmp_path / "store")
    store = hm.Warm(1024, path)
    store.memorize_document({"id": "old", "text": "old document to remove"})
    put = lambda i, t: {"op": "memorize", "document": {"id": i, "text": t}}
    delete = lambda i: {"op": "delete", "id": i}

    results = store.write_batch(
        [put("a", "first document"), delete("old"), put("a", "final version of a"), delete("missing")]
    )
    assert results == [
        {"op": "memorize", "chunks": 1},
        {"op": "delete", "existed": True},
        {"op": "memorize", "chunks": 1},
        {"op": "delete", "existed": False},
    ]
    assert store.get_document("old") is None
    assert store.search_documents("final version", {"k": 1})[0]["documentId"] == "a"

    before = store.search_documents("final version", {"k": 5})
    for bad in (put("", "no id"), delete(""), {"op": "upsert", "id": "x"}, {"op": "delete"}):
        with pytest.raises(ValueError):
            store.write_batch([put("new", "would be added"), delete("a"), bad])
        assert store.get_document("new") is None
        assert store.get_document("a") is not None
    with pytest.raises(ValueError):
        store.write_batch([])
    with pytest.raises(ValueError, match="4096"):
        store.write_batch([delete(f"x{i}") for i in range(4097)])
    assert store.search_documents("final version", {"k": 5}) == before

    del store
    reopened = hm.Warm(1024, path)
    assert reopened.get_document("old") is None
    assert reopened.search_documents("final version", {"k": 1})[0]["documentId"] == "a"


def test_write_batch_is_visible_whole_to_a_reader_and_denied_to_it(tmp_path):
    path = str(tmp_path / "store")
    writer = hm.Warm(1024, path)
    writer.memorize_document({"id": "seed", "text": "seed document"})
    reader = hm.Warm.open_read_only(1024, path)
    with pytest.raises(hm.ReadOnlyError):
        reader.write_batch([{"op": "delete", "id": "seed"}])
    writer.write_batch(
        [
            {"op": "memorize", "document": {"id": "p", "text": "pair zebra"}},
            {"op": "memorize", "document": {"id": "q", "text": "pair zebra"}},
            {"op": "delete", "id": "seed"},
        ]
    )
    assert reader.refresh()
    ids = sorted(h["documentId"] for h in reader.search_documents("pair zebra", {"k": 5}))
    assert ids == ["p", "q"]
    assert reader.get_document("seed") is None


def test_a_bookmark_commits_with_its_batch_and_survives_reopening(tmp_path):
    path = str(tmp_path / "store")
    store = hm.Warm(1024, path)
    assert store.bookmark() is None
    put = lambda i: {"op": "memorize", "document": {"id": i, "text": "a save"}}
    store.write_batch([put("a")], bookmark=b"\x00\xff")
    store.write_batch([put("b")])
    assert store.bookmark() == b"\x00\xff"
    with pytest.raises(ValueError, match="1024"):
        store.write_batch([put("c")], bookmark=bytes(1025))
    assert store.get_document("c") is None
    assert store.write_batch([], bookmark=bytes(1024)) == []
    del store
    assert hm.Warm.open_read_only(1024, path).bookmark() == bytes(1024)


def _filter_ids(store, filter):
    return sorted(hit["documentId"] for hit in store.search_documents("memo", {"filter": filter, "k": 10}))


def test_in_eq_and_list_filters_and_unsupported_operators(tmp_path):
    store = hm.Warm(1024, str(tmp_path / "store"))
    store.memorize_document({"id": "a", "text": "memo a", "metadata": {"team": "red", "n": 1, "tags": ["x", "y"]}})
    store.memorize_document({"id": "b", "text": "memo b", "metadata": {"team": "blue", "n": 2, "tags": ["y", "z"]}})
    store.memorize_document({"id": "c", "text": "memo c", "metadata": {"team": "green", "n": 3}})
    assert _filter_ids(store, {"team": {"$eq": "red"}}) == ["a"]
    assert _filter_ids(store, {"team": {"$in": ["red", "green"]}}) == ["a", "c"]
    assert _filter_ids(store, {"n": {"$in": [2, 3]}}) == ["b", "c"]
    assert _filter_ids(store, {"tags": "y"}) == ["a", "b"]
    assert _filter_ids(store, {"tags": {"$in": ["x", "z"]}}) == ["a", "b"]
    with pytest.raises(Exception, match=r"\$gt"):
        _filter_ids(store, {"n": {"$gt": 1}})
    with pytest.raises(Exception, match=r"\$or"):
        _filter_ids(store, {"$or": [{"team": "red"}]})


def test_semantic_score_embedding_model_and_stemmer(tmp_path):
    store = hm.Warm(1024, str(tmp_path / "store"), embedding_dimensions=4, embedding_model="fixture", embedding_revision="rev-1")
    for doc_id, vector in (("a", [1, 0, 0, 0]), ("b", [0, 1, 0, 0])):
        store.memorize_document({"id": doc_id, "text": f"memo {doc_id}", "embeddings": [vector]})
    hits = store.search_documents("memo", {"embedding": [1, 1, 0, 0], "k": 2, "minSemanticScore": -1})
    assert hits and all(isinstance(hit["semanticScore"], float) for hit in hits)
    assert hits[0]["semanticScore"] == pytest.approx(2 ** -0.5, abs=1e-6)
    model = store.embedding_model()
    assert model["model"] == "fixture" and model["dimensions"] == 4
    assert hm.Warm(1024, str(tmp_path / "plain")).embedding_model() is None
    assert hm.analyze("harbors harbor") == [hm.stem("harbors"), hm.stem("harbor")]


def test_conversation_turns_are_stored_once_and_recalled_by_role(tmp_path):
    store = hm.Warm(1024, str(tmp_path / "store"))
    batch = {"sessionId": "s", "turns": [
        {"role": "user", "text": "The harbor ferry leaves at noon"},
        {"role": "assistant", "text": "Noted that the harbor ferry leaves at noon"},
    ]}
    first = store.remember_conversation(batch)["remembered"]
    assert [item["created"] for item in first] == [True, True]
    assert [item["created"] for item in store.remember_conversation(batch)["remembered"]] == [False, False]
    user, assistant = (item["id"] for item in first)
    assert store.memory_call("get", {"id": user})["fact"]["turn"] == {"sessionId": "s", "position": 0, "role": "user", "nextId": assistant}
    hits = store.recall("harbor ferry", {"roles": ["assistant"]})["results"]
    assert [hit["id"] for hit in hits] == [assistant]
    assert hits[0]["turn"]["previousId"] == user
    with pytest.raises(ValueError, match="turn 0:"):
        store.remember_conversation({"sessionId": "s", "turns": [{"role": "user", "text": "Other"}]})


def test_master_key_location_is_reported_and_never_replaced(tmp_path):
    assert hm.Warm(256, str(tmp_path / "beside")).security_status()["keyBesideData"] is True
    store, key = tmp_path / "store", tmp_path / "keys" / "store.key"
    warm = hm.Warm(256, str(store), master_key_path=str(key), scrub_every_compaction=True)
    assert warm.security_status()["keyBesideData"] is False
    assert not (store / "master.key").exists()
    warm.close()
    key.rename(key.with_suffix(".moved"))
    with pytest.raises(Exception, match="master key is missing"):
        hm.Warm(256, str(store), master_key_path=str(key))
    assert not key.exists() and not (store / "master.key").exists()


def test_lifecycle_and_diagnostics(tmp_path):
    warm = hm.Warm(1024, str(tmp_path / "store"), meaning_enabled=True)
    warm.memorize_documents([{"id": f"d{n}", "text": f"harbor note {n}"} for n in range(5)])
    warm.memorize_triplet("t", "boat", "in", "harbor")
    assert [d["id"] for d in warm.list_documents(limit=2)] == ["d0", "d1"]
    assert [d["id"] for d in warm.list_documents("d1\0", 10)] == ["d2", "d3", "d4"]
    assert warm.delete("t") is True
    assert warm.delete("t") is False

    status = warm.index_status()
    assert warm.maintain_indices() == status
    assert warm.explain_query("harbor", 3)
    warm.flush()
    before = warm.storage_health()
    warm.delete_document("d0")
    warm.compact()
    warm.train_document_index()
    after = warm.storage_health()
    assert before.keys() == after.keys()
    assert len(warm.list_documents()) == 4
    assert warm.search_documents("harbor")
    warm.close()
    with pytest.raises(Exception, match="closed"):
        warm.compact()
