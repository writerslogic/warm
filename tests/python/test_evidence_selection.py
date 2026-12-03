# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import pytest

import writerslogic_warm as warm


def size(text):
    return len(text.encode())


def words(text):
    return len(text.split())


def put(store, document, title, text, version="v1", **metadata):
    store.memorize_document({
        "id": document, "version": version, "text": text, "sourceUri": f"urn:evidence:{document}",
        "metadata": {"title": title, **metadata},
    })


def assert_sources(store, evidence):
    for span in evidence.spans:
        source = store.get_document(span.document_id)
        assert (span.version, span.source_uri) == (source["version"], source["sourceUri"])
        for index in range(source["chunkCount"]):
            chunk = store.read_document_chunk(span.document_id, index)
            if chunk["startByte"] <= span.start_byte < span.end_byte <= chunk["endByte"]:
                assert span.version == chunk["document"]["version"]
                begin = span.start_byte - chunk["startByte"]
                end = span.end_byte - chunk["startByte"]
                assert chunk["text"].encode()[begin:end].decode() == span.text
                break
        else:
            pytest.fail(f"citation did not address a retained chunk of {span.document_id}")
        assert span.text in evidence.context


def test_utf8_spans_from_native_chunks_and_exact_budget(tmp_path):
    with warm.Warm(256, str(tmp_path / "store")) as store:
        store.memorize_document({
            "id": "menu", "version": "v1", "sourceUri": "urn:menu", "metadata": {"title": "Café"},
            "text": "Warm lemon bread. Fresh café été. Island soup served. Brussels waffle cone.",
            "chunkWords": 3, "overlapWords": 0,
        })
        [hit] = store.search_documents("été", {"k": 1})
        assert hit["startByte"] > 0
        complete = warm.select_evidence("What has été?", [hit], count_tokens=size)
        assert complete.spans and "été" in complete.context
        assert_sources(store, complete)
        for delta in (-1, 0, 1):
            budget = complete.tokens + delta
            result = warm.select_evidence("What has été?", [hit], count_tokens=size, max_tokens=budget)
            assert result.tokens == size(result.context) <= budget
            assert bool(result.spans) == (delta >= 0)
        with pytest.raises(ValueError, match="UTF-8 codepoint"):
            utf8 = hit["text"].encode().index("é".encode())
            warm.select_evidence("été", [hit], count_tokens=size, ranges=[[(0, utf8 + 1)]])


def test_two_hop_selection_can_use_the_correct_alias_candidate(tmp_path):
    with warm.Warm(256, str(tmp_path / "store")) as store:
        put(store, "r", "Glass Harbor", "Glass Harbor was directed by Jordan Lee.")
        put(store, "p", "Jordan Lee (painter)", "Jordan Lee was a painter who studied at Elmwood.")
        put(store, "f", "Jordan Lee (filmmaker)", "Jordan Lee directed Glass Harbor and studied at Olney.")
        put(store, "u", "Riverton College", "Riverton College is a university located in Norfolk.")
        hits = store.search_documents("Glass Harbor director Jordan Lee studied College", {"k": 6})
        by_id = {hit["documentId"]: hit for hit in hits}
        candidates = [by_id[doc] for doc in ("r", "p", "f", "u")]
        result = warm.select_evidence("Where did the director of Glass Harbor study?", candidates,
                                      count_tokens=words, max_tokens=32)
        assert {"r", "f"} <= {span.document_id for span in result.spans}
        assert_sources(store, result)


def test_active_intervals_and_competing_negative_evidence(tmp_path):
    with warm.Warm(256, str(tmp_path / "store")) as store:
        put(store, "local", "Harbor permit", "The harbor permit allows overnight docking.",
            observationKey="overnight", validFrom=5, validUntil=12)
        put(store, "regional", "Harbor correction", "The corrected harbor permit does not allow overnight docking.",
            observationKey="overnight", validFrom=10)
        question = "Does the harbor permit allow overnight docking?"
        hits = store.search_documents(question, {"k": 6})
        for instant, selected in ((4, set()), (5, {"local"}), (9, {"local"}), (10, {"local", "regional"}),
                                  (11, {"local", "regional"}), (12, {"regional"}), (13, {"regional"})):
            evidence = warm.select_evidence(question, hits, count_tokens=words, as_of=instant)
            assert {span.document_id for span in evidence.spans} == selected
            assert bool(evidence.conflicts) == (len(selected) == 2)
            assert_sources(store, evidence)
        assert warm.search_evidence(store, "glorbat", count_tokens=words).spans == ()


def test_conflict_in_a_relation_not_named_by_the_query(tmp_path):
    with warm.Warm(256, str(tmp_path / "store")) as store:
        put(store, "ferry", "Harbor ferry report",
            "The harbor ferry was launched on Monday. The harbor ferry was not launched on Monday.")
        result = warm.search_evidence(store, "Harbor ferry report", count_tokens=words)
        [conflict] = result.conflicts
        assert conflict.first.text == "The harbor ferry was launched on Monday."
        assert conflict.second.text == "The harbor ferry was not launched on Monday."
        assert_sources(store, result)


def test_expired_hits_do_not_fill_the_delivery_cut(tmp_path):
    question = "Harbor entry schedule"
    with warm.Warm(256, str(tmp_path / "store")) as store:
        for number in range(9):
            put(store, f"old-{number}", question, f"Harbor entry schedule was 8 a.m. on day {number}.",
                validUntil=10)
        put(store, "active", "Port update", "The harbor entry now starts at noon.", validFrom=10)
        [highest] = store.search_documents(question, {"k": 1})
        assert highest["documentId"].startswith("old-")
        before = warm.search_evidence(store, question, count_tokens=words, as_of=9, options={"k": 1})
        assert before.spans and all(span.document_id.startswith("old-") for span in before.spans)
        at = warm.acquire_evidence_candidates(store, question, as_of=10, options={"k": 1})
        assert at.materializations <= 12 and at.searches == 1
        assert at.materialized_ids == ("active",)
        evidence = warm.search_evidence(store, question, count_tokens=words, as_of=10, options={"k": 1})
        assert {span.document_id for span in evidence.spans} == {"active"}
        assert_sources(store, evidence)


def test_public_acquisition_resolves_a_bridge_and_respects_the_filter(tmp_path):
    question = "Where did the director of Amber Stage die?"
    with warm.Warm(256, str(tmp_path / "store")) as store:
        put(store, "stage", "Amber Stage", "Amber Stage was directed by Jordan Lee.", scope="stage")
        put(store, "director", "Jordan Lee", "Jordan Lee passed away in Dublin.", scope="private")
        for index in range(8):
            put(store, f"decoy-{index}", f"Program {index}", "Amber Stage director details.", scope="stage")
        assert "director" not in {hit["documentId"] for hit in store.search_documents(question, {"k": 3})}
        index = {"amber stage": ["stage"], "jordan lee": ["director"]}
        candidates = warm.acquire_evidence_candidates(store, question, options={"k": 3}, title_index=index)
        assert {hit["documentId"] for hit in candidates.hits} >= {"stage", "director"}
        assert 1 <= candidates.searches <= 5
        assert len(candidates.hits) <= 3 and candidates.materializations <= 12
        assert {hit["documentId"] for hit in candidates.hits} <= set(candidates.materialized_ids)
        assert candidates.revision == store.revision() and candidates.verified_bridges == 1
        evidence = warm.search_evidence(store, question, count_tokens=words, options={"k": 3}, title_index=index)
        assert {span.document_id for span in evidence.spans} >= {"stage", "director"}
        assert_sources(store, evidence)
        scoped = warm.search_evidence(
            store, question, count_tokens=words, options={"filter": {"scope": "stage"}}, title_index=index,
        )
        assert all(span.document_id != "director" for span in scoped.spans)
        store.delete_document("director")
        missing = warm.search_evidence(store, question, count_tokens=words, title_index=index)
        assert all(span.document_id != "director" for span in missing.spans)


def test_a_title_lookup_can_find_the_binding_in_a_later_chunk(tmp_path):
    question = "Where did the director of Amber Stage die?"
    with warm.Warm(256, str(tmp_path / "store")) as store:
        store.memorize_document({
            "id": "stage", "version": "v1", "sourceUri": "urn:evidence:stage",
            "metadata": {"title": "Amber Stage"}, "chunkWords": 8, "overlapWords": 0,
            "text": "Archive records list eight other performances from summer. Directed by Jordan Lee, Amber Stage opened late.",
        })
        put(store, "director", "Jordan Lee", "Jordan Lee passed away in Dublin.")
        index = {"amber stage": ["stage"], "jordan lee": ["director"]}
        candidates = warm.acquire_evidence_candidates(store, question, title_index=index)
        assert candidates.hits[0]["startByte"] > 0
        assert {"stage", "director"} <= set(candidates.materialized_ids)
        assert candidates.materializations <= 12 and candidates.searches <= 5
        evidence = warm.search_evidence(store, question, count_tokens=words, title_index=index)
        assert {span.document_id for span in evidence.spans} == {"stage", "director"}
        assert_sources(store, evidence)


def test_focused_title_lookup_keeps_complementary_opening_evidence(tmp_path):
    opening = "At the Paris benefit writers first announced this production publicly."
    binding = "Amber Stage was the feature debut directed by Jordan Lee."
    terminal = "Jordan Lee died in Dublin."
    question = "Where did the person who directed the Amber Stage feature debut for Paris die?"
    with warm.Warm(256, str(tmp_path / "store")) as store:
        store.memorize_document({
            "id": "stage", "version": "v1", "sourceUri": "urn:evidence:stage",
            "metadata": {"title": "Amber Stage"}, "chunkWords": 10, "overlapWords": 0,
            "text": f"{opening} {binding}",
        })
        put(store, "director", "Jordan Lee", terminal)
        index = {"amber stage": ["stage"], "jordan lee": ["director"]}
        acquired = warm.acquire_evidence_candidates(store, question, title_index=index)
        assert acquired.hits[0]["text"] == binding
        assert acquired.verified_bridges == 1
        assert acquired.title_anchors == ("stage",) and acquired.closed_by_bridge
        assert acquired.materializations == 3 and acquired.searches == 2
        evidence = warm.search_evidence(store, question, title_index=index, count_tokens=words, max_tokens=30)
        assert {span.text for span in evidence.spans} == {opening, binding, terminal}
        assert evidence.context.count("Amber Stage\n") == 1
        assert_sources(store, evidence)


def test_postings_rank_identities_before_reading_retained_text(tmp_path):
    with warm.Warm(256, str(tmp_path / "store")) as store:
        put(store, "first", "Old Harbor", "The Old Harbor docks opened in May.")
        put(store, "second", "New Ferry", "A ferry passed Old Harbor on every trip.")
        put(store, "excluded", "New Harbor", "The new harbor added many ferry trips.")
        result = store.search_lexical("+old +harbor ferry -docks", 5)
        [hit] = result["hits"]
        assert set(hit) == {"documentId", "chunkIndex", "score"}
        assert hit["documentId"] == "second"
        chunk = store.read_document_chunk(hit["documentId"], hit["chunkIndex"])
        assert chunk["text"] == "A ferry passed Old Harbor on every trip."


def test_relevant_retained_range_after_the_first_32_is_available(tmp_path):
    excerpts = ["Unrelated notice."] * 36 + ["The Café archive closes in December."]
    ranges, start = [], 0
    for line in excerpts:
        end = start + len(line.encode())
        ranges.append([start, end])
        start = end + 1
    with warm.Warm(256, str(tmp_path / "store")) as store:
        put(store, "archive", "Café archive", "\n".join(excerpts), evidenceRanges=ranges)
        evidence = warm.search_evidence(store, "When does the Café archive close?", count_tokens=words, max_tokens=30)
        assert "closes in December" in evidence.context
        assert any(span.start_byte == ranges[-1][0] for span in evidence.spans)
        assert_sources(store, evidence)


@pytest.mark.parametrize("scoped", (False, True))
def test_a_late_retained_binding_acquires_its_exact_target(tmp_path, scoped):
    question = "Where did the director of Amber Stage die?"
    excerpts = [f"Archive notice {n} lists performances from previous years." for n in range(36)]
    binding = "Amber Stage was directed by Jordan Lee."
    excerpts.append(binding)
    ranges, start = [], 0
    for excerpt in excerpts:
        end = start + size(excerpt)
        ranges.append([start, end])
        start = end + 1
    with warm.Warm(256, str(tmp_path / "store")) as store:
        store.memorize_document({
            "id": "stage", "version": "v1", "sourceUri": "urn:evidence:stage",
            "metadata": {"title": "Amber Stage", "evidenceRanges": ranges, "project": "reef"},
            "chunkWords": 512, "overlapWords": 0, "text": "\n".join(excerpts),
        })
        for n in range(18):
            put(store, f"unrelated-{n}", f"Question index {n}",
                f"Where did the director of Amber Stage die? The question appeared in bulletin {n}.", project="reef")
        put(store, "director", "Jordan Lee", "Jordan Lee died in Dublin.", project="reef")
        assert "director" not in {hit["documentId"] for hit in store.search_documents(question, {"k": 12})}
        title_index = {"amber stage": ["stage"], "jordan lee": ["director"]}
        options = None
        if scoped:
            put(store, "outside", "Jordan Lee", "Jordan Lee died in Oslo.", project="offshore")
            title_index["jordan lee"].append("outside")
            options = {"filter": {"project": "reef"},
                       "documentIds": ["stage", "director", *(f"unrelated-{n}" for n in range(18))]}
        candidates = warm.acquire_evidence_candidates(store, question, title_index=title_index, options=options)
        assert {"stage", "director"} <= {hit["documentId"] for hit in candidates.hits}
        assert candidates.materializations <= 12 and candidates.searches <= 5
        result = warm.search_evidence(store, question, title_index=title_index, options=options,
                                      count_tokens=words, max_tokens=32)
        assert {binding, "Jordan Lee died in Dublin."} <= {span.text for span in result.spans}
        if scoped:
            assert set(candidates.materialized_ids) <= set(options["documentIds"])
            blocked = {"filter": {"project": "reef"}, "documentIds": ["stage", "outside"]}
            excluded = warm.acquire_evidence_candidates(store, question, title_index=title_index, options=blocked)
            assert excluded.materialized_ids == ("stage",)
        assert_sources(store, result)


def test_overlapping_chunks_share_one_heading_and_citation(tmp_path):
    first = "L’Étoile ferry leaves Monday."
    second = "Kestrel ferry leaves Tuesday."
    text = f"Spring field log under review. {first} Archive entry for the west harbor reviewed. {second}"
    raw = text.encode()
    offsets = [(raw.index(line.encode()), raw.index(line.encode()) + size(line)) for line in (first, second)]
    with warm.Warm(256, str(tmp_path / "store")) as store:
        store.memorize_document({
            "id": "crossings", "version": "v1", "text": text, "sourceUri": "urn:crossings",
            "chunkWords": 10, "overlapWords": 5,
            "metadata": {"title": "Crossings schedule", "evidenceRanges": offsets},
        })
        question = "Which ferry leaves Monday and which ferry leaves Tuesday?"
        acquired = warm.acquire_evidence_candidates(store, question)
        assert sum(first in hit["text"] for hit in acquired.hits) == 2
        assert sum(second in hit["text"] for hit in acquired.hits) == 1
        evidence = warm.search_evidence(store, question, count_tokens=words, max_tokens=10)
        assert evidence.context == f"Crossings schedule\n{first}\n{second}\n"
        assert evidence.tokens == 10
        assert [(span.start_byte, span.end_byte) for span in evidence.spans] == offsets
        assert_sources(store, evidence)


def test_crossing_chunk_boundaries_require_identical_retained_bytes(tmp_path):
    question = "When does the harbor boat depart?"
    with warm.Warm(256, str(tmp_path / "store")) as store:
        store.memorize_document({
            "id": "schedule", "version": "v1", "chunkWords": 8, "overlapWords": 4,
            "text": "Cold schedule mentions only the harbor boat departing Monday near sunset.",
        })
        earlier, later = sorted(store.search_documents(question), key=lambda hit: hit["startByte"])
        assert earlier["startByte"] < later["startByte"] < earlier["endByte"] < later["endByte"]
        result = warm.select_evidence(question, [earlier, later], count_tokens=words)
        assert len(result.spans) == 1
        assert_sources(store, result)
        mismatched = {**later, "text": later["text"].replace("harbor", "museum")}
        with pytest.raises(ValueError, match="disagree on retained evidence text"):
            warm.select_evidence(question, [earlier, mismatched], count_tokens=words)


def test_update_delete_refresh_and_reopen(tmp_path):
    path = str(tmp_path / "store")
    question = "When does Ægir ferry depart?"
    with warm.Warm(256, path) as writer:
        put(writer, "ferry", "Ægir ferry", "Ægir ferry departs at six.", version="v1")
        position = writer.query_history({"kind": "bounds"})["bounds"]["latest"]
        with warm.Warm.open_read_only(256, path) as snapshot:
            before = warm.search_evidence(snapshot, question, count_tokens=words)
            assert "at six" in before.context
            assert_sources(snapshot, before)
            old = snapshot.search_documents(question)
            put(writer, "ferry", "Ægir ferry", "Ægir ferry departs at eight.", version="v2")
            assert snapshot.refresh()
            new = snapshot.search_documents(question)
            with pytest.raises(ValueError, match="mix revisions"):
                warm.select_evidence(question, old + new, count_tokens=words)
            updated = warm.search_evidence(snapshot, question, count_tokens=words)
            assert "at eight" in updated.context
            assert all(span.version == "v2" for span in updated.spans)
            assert_sources(snapshot, updated)
            historical = writer.query_history({
                "kind": "document", "id": "ferry", "at": {"position": position},
            })["document"]
            assert historical["version"] == "v1"
            [span] = before.spans
            assert historical["text"].encode()[span.start_byte:span.end_byte].decode() == span.text
            assert writer.delete_document("ferry")
            assert snapshot.refresh()
            assert warm.search_evidence(snapshot, question, count_tokens=words).spans == ()
    with warm.Warm.open_read_only(256, path) as reopened:
        assert warm.search_evidence(reopened, question, count_tokens=words).spans == ()
