"""Runs the SDK against a real warm-server process.

Set WARM_SERVER_BIN to the path of a binary built with
`cargo build --features server --bin warm-server`; the module is skipped otherwise.
"""

import asyncio
import json
import math
import os
import random
import subprocess
from pathlib import Path

import httpx
import pytest

from writerslogic_warm_sdk import AsyncWarmClient, WarmClient, WarmError

BIN = os.environ.get("WARM_SERVER_BIN")
pytestmark = pytest.mark.skipif(not BIN, reason="WARM_SERVER_BIN not set")

DIM = 24
API_KEY = "live-test-key"
SALT = b"0123456789abcdef"


def embedding(seed: int):
    rng = random.Random(seed)
    return [rng.uniform(-1, 1) for _ in range(DIM)]


def noisy(vec, seed: int, amount=0.02):
    rng = random.Random(seed)
    return [v + rng.uniform(-amount, amount) for v in vec]


@pytest.fixture(scope="module")
def server(tmp_path_factory):
    data = tmp_path_factory.mktemp("hms-data")
    env = {**os.environ, "WARM_API_KEY": API_KEY}
    proc = subprocess.Popen(
        [BIN, "--bind", "127.0.0.1:0", "--input-dim", str(DIM), "--dim", "4096", "--data-dir", str(data)],
        stdout=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        line = proc.stdout.readline().strip()
        assert line.startswith("warm-server listening on "), line
        yield f"http://{line.rsplit(' ', 1)[1]}"
    finally:
        proc.terminate()
        proc.wait(timeout=30)


def docs(prefix: str):
    return [
        {"id": f"{prefix}{i}", "text": f"document {i}", "vector": embedding(i), "metadata": {"n": i, "even": i % 2 == 0}}
        for i in range(6)
    ]


def test_document_history_keeps_revisions_until_verified_purge(server):
    with WarmClient(url=server, api_key=API_KEY, tenant_id="document_history") as client:
        def latest():
            return client.query_history({"kind": "bounds"})["bounds"]["latest"]

        old = latest()
        client.add_documents([{"id": "source", "text": "café🙂 original", "vector": embedding(0)}])
        v1 = latest()
        # A fact's ingestion time anchors the preceding ordinary document write.
        anchor = client.memory.remember("first history anchor", id="anchor_one")
        anchor_time = anchor.ingest_time
        client.add_documents([{"id": "source", "text": "updated passage", "vector": embedding(1)}])
        v2 = latest()
        source_at = lambda position: {"kind": "document", "id": "source", "at": {"position": position}}
        assert client.query_history(source_at(old))["document"] is None
        first = client.query_history(source_at(v1))["document"]
        second = client.query_history(source_at(v2))["document"]
        assert first["text"] == "café🙂 original"
        assert second["text"] == "updated passage" and first["version"] != second["version"]
        by_time = client.query_history({"kind": "document", "id": "source", "at": {"timeMs": anchor_time}})
        assert by_time["document"] == first

        historical = client.query_history({
            "kind": "search", "at": {"position": v1}, "query": "original",
            "options": {"documentIds": ["source"], "embedding": embedding(0)},
        })["results"]
        assert len(historical) == 1
        assert historical[0]["version"] == first["version"]
        assert historical[0]["endByte"] == len(first["text"].encode())

        revisions = client.query_history({"kind": "revisions", "from": v1, "to": v2})["revisions"]
        versions = [(r["version"], r["ended"]) for r in revisions if r["id"] == "source"]
        assert versions == [(first["version"], v2), (second["version"], None)]

        async def read_async():
            async with AsyncWarmClient(url=server, api_key=API_KEY, tenant_id="document_history") as scoped:
                return await scoped.query_history(source_at(v1))

        assert asyncio.run(read_async())["document"] == first
        client.delete_document("source", synchronous=True)
        with pytest.raises(WarmError) as invalidated:
            client.query_history(source_at(v1))
        assert invalidated.value.code == "history_unavailable"


HISTORY_FIXTURE = Path(__file__).resolve().parents[4] / "tests" / "fixtures" / "history_views_v1.json"


def unit(axis: int):
    return [1.0 if i == axis else 0.0 for i in range(DIM)]


def history_reads(fixture, position):
    at = {"position": position}
    reads = [{"kind": "document", "id": id, "at": at} for id in fixture["documents"]]
    for search in fixture["searches"]:
        options = dict(search["options"])
        if "axis" in search:
            options["embedding"] = unit(search["axis"])
        reads.append({"kind": "search", "at": at, "query": search["query"], "options": options})
    reads += [{"kind": "vector", "id": id, "at": at} for id in fixture["vectors"]]
    return reads


def test_history_views_match_raw_http_at_every_position(server):
    """The fixture that tests/integration_tests/server_history.rs checks against the Rust API:
    each read at each recorded position is the same through both clients as over raw HTTP."""
    fixture = json.loads(HISTORY_FIXTURE.read_text(encoding="utf-8"))
    tenant = fixture["tenant"]
    headers = {"Authorization": f"Bearer {API_KEY}", "X-Tenant-ID": tenant}
    with WarmClient(url=server, api_key=API_KEY, tenant_id=tenant) as client, httpx.Client(
        base_url=server, headers=headers
    ) as raw:
        def latest():
            return client.query_history({"kind": "bounds"})["bounds"]["latest"]

        positions = [latest()]
        anchor_time = None
        for step in fixture["steps"]:
            if step["op"] == "add":
                client.add_documents([
                    {"id": d["id"], "text": d["text"], "vector": unit(d["axis"]), "metadata": d.get("metadata", {})}
                    for d in step["documents"]
                ])
            elif step["op"] == "remember":
                anchor_time = client.memory.remember(step["fact"]["text"], id=step["fact"]["id"]).ingest_time
            else:
                assert step["op"] == "delete"
                client.delete_document(step["id"])
            positions.append(latest())

        requests = []
        for position in positions:
            requests += history_reads(fixture, position)
            requests.append({"kind": "revisions", "from": positions[0], "to": position})
        requests.append({"kind": "document", "id": fixture["anchor"]["id"], "at": {"timeMs": anchor_time}})
        expected = []
        for request in requests:
            response = raw.post("/api/v1/history", json=request)
            assert response.status_code == 200, (request, response.text)
            expected.append(response.json())
        assert [client.query_history(request) for request in requests] == expected

        async def read_async():
            async with AsyncWarmClient(url=server, api_key=API_KEY, tenant_id=tenant) as scoped:
                return [await scoped.query_history(request) for request in requests]

        assert asyncio.run(read_async()) == expected
        anchored = expected[-1]
        assert anchored["position"] == positions[fixture["anchor"]["step"] + 1]
        assert anchored["document"]["text"].startswith("Holographic")

        purge = fixture["purge"]
        client.delete_document(purge["id"], synchronous=True)
        for position in positions:
            with pytest.raises(WarmError) as refused:
                client.query_history({"kind": "document", "id": purge["deleted"], "at": {"position": position}})
            assert refused.value.code == "history_unavailable"
        for request in history_reads(fixture, latest()):
            assert purge["marker"] not in json.dumps(client.query_history(request))


def test_sync_client_end_to_end(server):
    with WarmClient(url=server, api_key=API_KEY, tenant_id="sync") as client:
        client.add_documents(docs("s")[:1])
        client.add_documents(docs("s")[1:])

        for i in range(6):
            res = client.query(noisy(embedding(i), 100 + i), top_k=3)
            assert res["matches"][0]["id"] == f"s{i}"
            assert res["matches"][0]["text"] == f"document {i}"
            assert res["matches"][0]["metadata"]["n"] == i
            scores = [m["score"] for m in res["matches"]]
            assert scores == sorted(scores, reverse=True) and len(scores) == 3

        res = client.query(embedding(1), top_k=6, filter={"even": True})
        assert {m["id"] for m in res["matches"]} == {"s0", "s2", "s4"}

        client.delete_document("s2")
        res = client.query(embedding(2), top_k=6)
        assert "s2" not in {m["id"] for m in res["matches"]}
        with pytest.raises(httpx.HTTPStatusError) as err:
            client.delete_document("s2")
        assert err.value.response.status_code == 404
        # the server's error body is read into a WarmError, which is still an HTTPStatusError
        assert isinstance(err.value, WarmError)
        assert (err.value.status_code, err.value.code) == (404, "not_found")


def test_ids_needing_escaping_can_be_deleted(server):
    with WarmClient(url=server, api_key=API_KEY, tenant_id="escape") as client:
        doc_id = "folder/doc #1?x=y%20z"
        client.add_documents([{"id": doc_id, "vector": embedding(7)}])
        client.delete_document(doc_id)
        assert client.query(embedding(7))["matches"] == []


def test_async_client_end_to_end(server):
    async def run():
        async with AsyncWarmClient(url=server, api_key=API_KEY, tenant_id="async") as client:
            await client.add_documents(docs("a"))
            for i in range(6):
                res = await client.query(noisy(embedding(i), 200 + i), top_k=2)
                assert res["matches"][0]["id"] == f"a{i}"
            await client.delete_document("a3")
            res = await client.query(embedding(3), top_k=6)
            assert "a3" not in {m["id"] for m in res["matches"]}

    asyncio.run(run())


def test_sync_and_async_document_maintenance_preserves_query_results(server):
    indexed = [
        {"id": f"indexed{i}", "text": f"document {i}", "vector": embedding(i), "metadata": {"even": i % 2 == 0}}
        for i in range(128)
    ]
    with WarmClient(url=server, api_key=API_KEY, tenant_id="indexed") as client:
        client.add_documents(indexed)
        before = [client.query(embedding(i), top_k=10) for i in (0, 11, 127)]
        filtered = client.query(embedding(11), top_k=10, filter={"even": True})
        maintained = client.maintain_document_index()
        assert maintained["documentIndexTrained"] is True
        assert isinstance(maintained["vectorIndex"], dict)
        assert [client.query(embedding(i), top_k=10) for i in (0, 11, 127)] == before
        assert client.query(embedding(11), top_k=10, filter={"even": True}) == filtered
        client.delete_document("indexed0")
        after_delete = client.query(embedding(0), top_k=10)
        assert all(hit["id"] != "indexed0" for hit in after_delete["matches"])

    async def run():
        async with AsyncWarmClient(url=server, api_key=API_KEY, tenant_id="indexed") as client:
            assert (await client.maintain_document_index())["documentIndexTrained"] is False
            assert await client.query(embedding(0), top_k=10) == after_delete
        async with AsyncWarmClient(url=server, api_key=API_KEY, tenant_id="async-indexed") as client:
            await client.add_documents(indexed)
            expected = await client.query(embedding(11), top_k=10)
            assert (await client.maintain_document_index())["documentIndexTrained"] is True
            assert await client.query(embedding(11), top_k=10) == expected

    asyncio.run(run())


def test_masked_vectors_still_rank_nearest_first(server):
    kwargs = dict(url=server, api_key=API_KEY, tenant_id="masked", zero_trust_key="pass", mask_salt=SALT)
    with WarmClient(**kwargs) as client:
        client.add_documents(docs("m"))
        for i in range(6):
            res = client.query(noisy(embedding(i), 300 + i), top_k=3)
            assert res["matches"][0]["id"] == f"m{i}"


def test_tenants_are_isolated_and_auth_required(server):
    with WarmClient(url=server, api_key=API_KEY, tenant_id="one") as one:
        one.add_documents(docs("t"))
    with WarmClient(url=server, api_key=API_KEY, tenant_id="two") as two:
        assert two.query(embedding(0))["matches"] == []
    with WarmClient(url=server, tenant_id="one") as anonymous:
        with pytest.raises(httpx.HTTPStatusError) as err:
            anonymous.query(embedding(0))
        assert err.value.response.status_code == 401
    with WarmClient(url=server, api_key=API_KEY, tenant_id="one") as client:
        with pytest.raises(httpx.HTTPStatusError) as err:
            client.add_documents([{"id": "bad", "vector": [1.0, 2.0]}])
        assert err.value.response.status_code == 422
        assert not math.isnan(client.query(embedding(0))["matches"][0]["score"])
