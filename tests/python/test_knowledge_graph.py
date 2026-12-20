# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""Knowledge-graph operations of writerslogic_warm.Warm: the triplet, structural, analogy and
relation calls of the Rust engine and the Node binding, held to the outcomes their tests
assert (src/tests/meaning.rs, src/tests/engine.rs, tests/node/api.test.cjs).

Run against an installed build of the extension:
    maturin develop --release && pytest tests/python
"""
import pytest

import writerslogic_warm as hm


def test_triplets_are_exact_and_structural_queries_survive_reopen(tmp_path):
    path = str(tmp_path / "triplets")
    with hm.Warm(4096, path, meaning_enabled=True) as warm:
        warm.memorize_triplet("t1", "paris", "capital_of", "france")
        warm.memorize_triplet("t2", "john", "father", "mark")
        warm.memorize_triplet("t3", "mark", "father", "bob")
        warm.memorize_triplet("owner-a", "mira", "works_at", "acme")
        warm.memorize_triplet("owner-b", "mira", "works_at", "acme")
        assert warm.query_triplet("mira", "works_at", 10) == [("owner-a", 1.0), ("owner-b", 1.0)]
        assert warm.query_triplet("mira", "works_at", 1) == [("owner-a", 1.0)]
        assert warm.query_triplet("france", "capital_of", 10) == []
        assert warm.structural_query(["paris"], ["capital_of"], "object")[0]["entityId"] == "france"
        assert warm.structural_query([], [], "object") == []
        # Replacing a fact by id keeps one fact under that id.
        warm.memorize_triplet("t1", "paris", "capital_of", "france")
        assert warm.query_triplet("paris", "capital_of", 10) == [("t1", 1.0)]
    with hm.Warm.open_read_only(4096, path, meaning_enabled=True) as reader:
        assert reader.structural_query(["paris"], ["capital_of"], "object")[0]["entityId"] == "france"
        assert reader.query_triplet("john", "father", 10) == [("t2", 1.0)]
        with pytest.raises(hm.ReadOnlyError):
            reader.memorize_triplet("t4", "bob", "father", "carl")


def test_triplets_require_meaning_memory(tmp_path):
    with hm.Warm(4096, str(tmp_path / "plain")) as warm:
        with pytest.raises(ValueError, match="meaningEnabled"):
            warm.query_triplet("paris", "capital_of", 10)
        assert warm.structural_query(["paris"], ["capital_of"], "object") == []


def test_analogy_ranks_stored_vectors(tmp_path):
    with hm.Warm(4096, str(tmp_path / "analogy"), meaning_enabled=True) as warm:
        assert warm.find_analogy("walking", "walked", "talking") == []
        for i, (head, tail) in enumerate([("walking", "walked"), ("talking", "talked"), ("running", "ran")]):
            warm.memorize_triplet(f"fact-{i}", head, "past_tense", tail)
        results = warm.find_analogy("walking", "walked", "talking", k=2)
        assert 0 < len(results) <= 2
        assert {id for id, _ in results} <= {"fact-0", "fact-1", "fact-2"}
        assert [score for _, score in results] == sorted((score for _, score in results), reverse=True)
        assert warm.find_analogy("walking", "walked", "talking", k=2) == results


def test_relations_follow_validity_types_and_removal(tmp_path):
    path = str(tmp_path / "relations")
    with hm.Warm(4096, path) as warm:
        warm.add_relation("alice", "works_at", "acme", valid_from=1000, valid_to=2000)
        warm.add_relation("alice", "works_at", "globex", properties='{"role": "lead"}', valid_from=2001)
        warm.add_relation("bob", "works_at", "globex")
        assert warm.relation_count() == 3
        assert [r["targetId"] for r in warm.outgoing_relations("alice", "works_at", 1500)] == ["acme"]
        [current] = warm.outgoing_relations("alice", "works_at", 3000)
        assert current == {
            "sourceId": "alice", "relationType": "works_at", "targetId": "globex",
            "properties": '{"role": "lead"}', "validFrom": 2001.0, "validTo": 0.0,
        }
        assert sorted(r["sourceId"] for r in warm.incoming_relations("globex", "works_at", 3000)) == ["alice", "bob"]
        # As in the Node binding, an edge without properties has no "properties" key, not None.
        [bob] = [r for r in warm.incoming_relations("globex", "works_at", 3000) if r["sourceId"] == "bob"]
        assert bob == {
            "sourceId": "bob", "relationType": "works_at", "targetId": "globex", "validFrom": 0.0, "validTo": 0.0,
        }
        # Without a time, only edges without an end time.
        assert sorted(r["targetId"] for r in warm.outgoing_relations("alice")) == ["globex"]

        warm.add_relation("wheel", "part_of", "car")
        warm.add_relation("car", "part_of", "fleet")
        warm.add_relation("ann", "friend_of", "ben")

        def direct(start, relation):
            return {path["hops"][0]["nodeId"] for path in warm.traverse(start, relation) if len(path["hops"]) == 1}

        assert direct("wheel", "part_of") == {"car"}
        assert direct("ben", "friend_of") == set()
        warm.declare_relation_type("part_of", transitive=True)
        warm.declare_relation_type("friend_of", symmetric=True)
        assert direct("wheel", "part_of") == {"car", "fleet"}
        assert direct("ben", "friend_of") == {"ann"}

        assert warm.remove_relation("bob", "works_at", "globex") is True
        assert warm.remove_relation("bob", "works_at", "globex") is False
        assert warm.incoming_relations("globex", "works_at", 3000)[0]["sourceId"] == "alice"
    with hm.Warm.open_read_only(4096, path) as reader:
        assert reader.relation_count() == 5
        assert [r["targetId"] for r in reader.outgoing_relations("alice", "works_at", 1500)] == ["acme"]
        with pytest.raises(hm.ReadOnlyError):
            reader.add_relation("carol", "works_at", "acme")
