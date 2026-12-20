# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import pytest

pytest.importorskip("agno")

from agno.filters import AND, CONTAINS, EQ, GT, IN, NEQ, NOT, OR, STARTSWITH, FilterExpr  # noqa: E402
from agno.knowledge.document import Document  # noqa: E402
from agno.vectordb.base import VectorDb  # noqa: E402

from writerslogic_warm_integrations.agno import WarmVectorDb  # noqa: E402
from writerslogic_warm_integrations.core import HashingEmbedder, WarmConfig  # noqa: E402

DIM = 64
CORPUS = [
    ("cats", "cats purr and sleep on warm windowsills all afternoon", {"topic": "pets", "year": 2020}),
    ("dogs", "dogs bark and fetch sticks in the park every morning", {"topic": "pets", "year": 2022}),
    ("rust", "rust ownership rules prevent data races at compile time", {"topic": "code", "year": 2024}),
    ("bread", "sourdough bread needs a long slow fermentation overnight", {"topic": "food", "year": 2021}),
]


def make(server, **kw):
    warm = WarmConfig(url=server.url, tenant_id=server.tenant(), input_dim=DIM, embedder=HashingEmbedder(DIM))
    return WarmVectorDb(warm, **kw)


def docs(content_id="c1"):
    return [Document(id=i, name=i, content=text, meta_data=dict(meta), content_id=content_id) for i, text, meta in CORPUS]


def names(results):
    return [d.name for d in results]


class Unit:
    """An Agno embedder that places each known text on its own axis, so ranking comes from this table alone."""

    def __init__(self, axes):
        self.axes = axes

    def _vec(self, text):
        vec = [0.0] * DIM
        vec[self.axes.get(text, DIM - 1)] = 1.0
        return vec

    def get_embedding(self, text):
        return self._vec(text)

    def get_embedding_and_usage(self, text):
        return self._vec(text), None

    async def async_get_embedding(self, text):
        return self._vec(text)

    async def async_get_embedding_and_usage(self, text):
        return self._vec(text), None


def test_is_a_vectordb(server):
    db = make(server)
    assert isinstance(db, VectorDb)
    assert db.upsert_available()
    assert db.get_supported_search_types() == ["vector"]
    assert db.name == "WarmVectorDb" and db.id


def test_insert_search_roundtrip_limit_and_result_fields(server):
    db = make(server)
    db.create()
    db.insert("h1", docs())
    found = db.search("cats purr on warm windowsills", limit=2)
    assert names(found)[0] == "cats" and len(found) == 2
    top = found[0]
    assert top.content.startswith("cats purr") and top.content_id == "c1"
    assert top.meta_data["topic"] == "pets" and top.meta_data["year"] == 2020
    assert not any(k.startswith("_agno_") for k in top.meta_data)
    assert 0.0 < top.meta_data["similarity_score"] <= 1.0001
    assert len(db.search("anything at all", limit=10)) == 4


def test_dict_filters_are_equality_on_every_key(server):
    db = make(server)
    db.insert("h1", docs())
    assert sorted(names(db.search("animals", limit=10, filters={"topic": "pets"}))) == ["cats", "dogs"]
    assert names(db.search("animals", limit=10, filters={"topic": "pets", "year": 2022})) == ["dogs"]
    assert db.search("animals", limit=10, filters={"topic": "nope"}) == []


@pytest.mark.parametrize(
    "expr,expected",
    [
        (EQ("topic", "code"), ["rust"]),
        (IN("topic", ["food", "code"]), ["bread", "rust"]),
        (GT("year", 2021), ["dogs", "rust"]),
        (NEQ("topic", "pets"), ["bread", "rust"]),
        (CONTAINS("topic", "od"), ["bread", "rust"]),
        (STARTSWITH("topic", "pe"), ["cats", "dogs"]),
        (OR(EQ("topic", "food"), AND(EQ("topic", "pets"), GT("year", 2021))), ["bread", "dogs"]),
        (NOT(EQ("topic", "pets")), ["bread", "rust"]),
        ([EQ("topic", "pets"), GT("year", 2021)], ["dogs"]),
    ],
)
def test_filter_expressions(server, expr, expected):
    db = make(server)
    db.insert("h1", docs())
    assert sorted(names(db.search("anything", limit=10, filters=expr))) == expected


def test_unsupported_filters_raise(server):
    db = make(server)
    db.insert("h1", docs())

    class Custom(FilterExpr):
        pass

    with pytest.raises(ValueError, match="Custom"):
        db.search("x", filters=Custom())
    with pytest.raises(ValueError, match="unsupported filters"):
        db.search("x", filters="topic=pets")
    with pytest.raises(ValueError, match="unsupported filters"):
        db.search("x", filters=[{"topic": "pets"}])


def test_reserved_metadata_prefix_is_rejected(server):
    db = make(server)
    with pytest.raises(ValueError, match="reserved"):
        db.insert("h1", [Document(content="x", meta_data={"_agno_owner": "evil"})])
    with pytest.raises(ValueError, match="reserved"):
        db.insert("h1", [Document(content="x")], filters={"_agno_name": "evil"})


def test_insert_filters_are_stamped_without_mutating_the_document(server):
    db = make(server)
    d = Document(id="a", name="a", content="stamped chunk of text", meta_data={"k": 1})
    db.insert("h1", [d], filters={"tenant": "acme"})
    assert d.meta_data == {"k": 1}
    assert names(db.search("stamped", filters={"tenant": "acme"})) == ["a"]
    assert db.search("stamped", filters={"tenant": "other"}) == []


def test_upsert_replaces_every_chunk_of_the_content_hash(server):
    db = make(server)
    db.insert("h1", docs())
    db.upsert("h1", [Document(id="cats", name="cats", content="cats now purr loudly", meta_data={"topic": "pets"}, content_id="c1")])
    found = db.search("anything", limit=10)
    assert names(found) == ["cats"] and found[0].content == "cats now purr loudly"
    db.upsert("h1", [Document(id="cats", name="cats", content="cats purr a third time", content_id="c1")])
    assert [d.content for d in db.search("anything", limit=10)] == ["cats purr a third time"]


def test_upsert_leaves_other_hashes_and_other_owners_alone(server):
    db = make(server)
    db.insert("h1", [Document(id="a", name="a", content="shared chunk about apples")])
    db.insert("h1", [Document(id="a", name="a", content="ann chunk about apples")], user_id="ann")
    db.insert("h2", [Document(id="b", name="b", content="other hash about pears")])
    db.upsert("h1", [Document(id="a", name="a", content="shared chunk replaced")], user_id=None)
    contents = sorted(d.content for d in db.search("apples pears", limit=10))
    assert contents == ["ann chunk about apples", "other hash about pears", "shared chunk replaced"]


def test_same_document_id_in_one_batch_does_not_collapse(server):
    db = make(server)
    db.insert("h1", [Document(content="blank page one"), Document(content="blank page one")])
    assert len(db.search("blank", limit=10)) == 2


def test_content_hash_exists_scopes_to_the_owner(server):
    db = make(server)
    db.insert("shared-hash", [Document(id="a", content="shared text")])
    db.insert("ann-hash", [Document(id="b", content="ann text")], user_id="ann")
    assert db.content_hash_exists("shared-hash")
    assert db.content_hash_exists("shared-hash", user_id=None)
    assert not db.content_hash_exists("shared-hash", user_id="ann")
    assert db.content_hash_exists("ann-hash", user_id="ann")
    assert not db.content_hash_exists("ann-hash")
    assert not db.content_hash_exists("ann-hash", user_id="bob")
    assert not db.content_hash_exists("missing")


def test_search_user_scope_is_owner_plus_shared(server):
    db = make(server)
    db.insert("h", [Document(id="s", name="shared", content="common notes shared")])
    db.insert("h", [Document(id="a", name="ann", content="common notes ann")], user_id="ann")
    db.insert("h", [Document(id="b", name="bob", content="common notes bob")], user_id="bob")
    assert sorted(names(db.search("common notes", limit=10, user_id="ann"))) == ["ann", "shared"]
    assert sorted(names(db.search("common notes", limit=10, user_id="bob"))) == ["bob", "shared"]
    assert sorted(names(db.search("common notes", limit=10))) == ["ann", "bob", "shared"]
    assert names(db.search("common notes", limit=10, user_id="ann", filters={"x": None})) == []


def test_delete_by_content_id_scoping(server):
    db = make(server)
    db.insert("h", [Document(id="s", content="shared body", content_id="c")])
    db.insert("h", [Document(id="a", content="ann body", content_id="c")], user_id="ann")
    db.insert("h", [Document(id="b", content="bob body", content_id="c")], user_id="bob")
    assert db.delete_by_content_id("c", user_id="ann") is True
    assert sorted(d.content for d in db.search("body", limit=10)) == ["bob body", "shared body"]
    assert db.delete_by_content_id("c", user_id="ann") is False
    assert db.content_hash_exists("h") and not db.content_hash_exists("h", user_id="ann")
    assert db.delete_by_content_id("c") is True
    assert db.search("body", limit=10) == []
    assert db.delete_by_content_id("c") is False


def test_delete_by_id_name_and_metadata(server):
    db = make(server)
    db.insert("h", docs())
    stored = {d.name: d.id for d in db.search("anything", limit=10)}
    assert db.id_exists(stored["rust"]) and not db.id_exists("nope")
    assert db.delete_by_id(stored["rust"]) is True
    assert not db.id_exists(stored["rust"]) and db.delete_by_id(stored["rust"]) is False

    assert db.name_exists("bread") and not db.name_exists("rust")
    assert db.delete_by_name("bread") is True
    assert not db.name_exists("bread") and db.delete_by_name("bread") is False

    assert db.delete_by_metadata({"topic": "pets", "year": 2020}) is True
    assert names(db.search("anything", limit=10)) == ["dogs"]
    assert db.delete_by_metadata({"topic": "nothing"}) is False
    assert db.delete_by_metadata({}) is False
    assert names(db.search("anything", limit=10)) == ["dogs"]


def test_similarity_threshold(server):
    db = make(server, similarity_threshold=0.5)
    db.insert("h", docs())
    found = db.search("cats purr and sleep on warm windowsills all afternoon", limit=10)
    assert names(found) == ["cats"] and found[0].meta_data["similarity_score"] >= 0.5
    assert db.search("quantum chromodynamics lattice", limit=10) == []
    with pytest.raises(ValueError):
        make(server, similarity_threshold=1.5)


def test_similarity_threshold_needs_vector_queries(server):
    warm = WarmConfig(url=server.url, tenant_id=server.tenant(), input_dim=DIM, text_queries=True)
    with pytest.raises(ValueError, match="vector queries"):
        WarmVectorDb(warm, similarity_threshold=0.2)
    WarmVectorDb(warm, similarity_threshold=0.2, embedder=Unit({}))


def test_supplied_embeddings_and_embedders_are_stored(server):
    axes = {"zebra text": 0, "yak text": 1, "q-zebra": 0}
    db = make(server, embedder=Unit(axes))
    db.insert("h", [Document(id="z", name="z", content="zebra text"), Document(id="y", name="y", content="yak text")])
    assert names(db.search("q-zebra", limit=1)) == ["z"]

    plain = make(server)
    own = [0.0] * DIM
    own[5] = 1.0
    plain.insert("h", [Document(id="e", name="e", content="no lexical overlap", embedding=own),
                       Document(id="f", name="f", content="alpha beta", embedding=[1.0] + [0.0] * (DIM - 1))])
    plain.warm.embedder.embed_query = lambda text: own
    assert names(plain.search("whatever", limit=1)) == ["e"]

    with pytest.raises(ValueError, match="dimensions"):
        plain.insert("h", [Document(id="bad", content="x", embedding=[1.0, 2.0])])


def test_document_embedder_is_used_when_no_embedding(server):
    db = make(server)
    own = Unit({"carried": 3})
    db.insert("h", [Document(id="c", name="c", content="carried", embedder=own)])
    probe = [0.0] * DIM
    probe[3] = 1.0
    hit = db.backend.recall(vector=probe, k=1)[0]
    assert hit.score > 0.99


def test_drop_exists_and_create(server):
    db = make(server)
    assert not db.exists()
    db.create()
    assert db.exists()
    db.insert("h", docs())
    assert db.exists()
    db.drop()
    assert not db.exists()
    assert db.search("anything", limit=10) == []
    db.insert("h", docs())
    assert db.exists()
    deleted = db.delete()
    assert deleted is True and not db.exists()


def test_collections_are_isolated_and_drop_is_scoped(server):
    warm = WarmConfig(url=server.url, tenant_id=server.tenant(), input_dim=DIM, embedder=HashingEmbedder(DIM))
    a = WarmVectorDb(warm, name="alpha")
    b = WarmVectorDb(warm, name="beta")
    a.insert("h", [Document(id="x", name="x", content="alpha only")])
    b.insert("h", [Document(id="y", name="y", content="beta only")])
    a.drop()
    assert a.search("only", limit=10) == [] and names(b.search("only", limit=10)) == ["y"]


def test_optimize_and_empty_insert(server):
    db = make(server)
    db.insert("h", [])
    assert not db.exists()
    db.insert("h", docs())
    db.optimize()
    assert len(db.search("anything", limit=10)) == 4


async def test_async_parity(server):
    sync_db, db = make(server), make(server)
    sync_db.insert("h", docs())
    await db.async_create()
    assert await db.async_exists()
    await db.async_insert("h", docs())
    for kwargs in ({}, {"filters": {"topic": "pets"}}, {"filters": GT("year", 2021)}, {"user_id": "ann"}):
        a = await db.async_search("cats purr on windowsills", limit=3, **kwargs)
        s = sync_db.search("cats purr on windowsills", limit=3, **kwargs)
        assert [(d.name, d.content, d.meta_data) for d in a] == [(d.name, d.content, d.meta_data) for d in s]
    assert await db.async_name_exists("cats") and not await db.async_name_exists("zzz")
    await db.async_upsert("h", [Document(id="cats", name="cats", content="async replaced")], user_id=None)
    assert [d.content for d in await db.async_search("anything", limit=10)] == ["async replaced"]
    await db.async_drop()
    assert not await db.async_exists()
    await db.aclose()


async def test_async_embedder_and_embedding(server):
    db = make(server, embedder=Unit({"zebra text": 0, "q-zebra": 0, "yak text": 1}))
    await db.async_insert("h", [Document(id="z", name="z", content="zebra text"), Document(id="y", name="y", content="yak text")])
    assert names(await db.async_search("q-zebra", limit=1)) == ["z"]
    await db.aclose()


def test_backend_reopens_after_close(server):
    db = make(server)
    db.insert("h", docs())
    db.close()
    assert len(db.search("anything", limit=10)) == 4
