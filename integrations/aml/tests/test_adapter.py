# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
import gc
import threading

import httpx
import pytest

pytest.importorskip("writerslogic_warm")
from stub_platform import run  # noqa: E402
from warm_aml_adapter import make_server  # noqa: E402

H = {"X-Api-Key": "k3y"}


def start(path, key):
    srv = make_server(path, "127.0.0.1", 0, key)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, f"http://127.0.0.1:{srv.server_address[1]}"


@pytest.fixture()
def server(tmp_path):
    srv, url = start(tmp_path, "k3y")
    yield url
    srv.shutdown()


def add(c, uid="u", rid="r1", text="Ada prefers tea"):
    return c.post("/add", json={"request_id": rid, "user_id": uid, "session_id": "s", "messages": [{"role": "user", "content": text}]})


def test_end_to_end_flow_and_isolation(server):
    assert run(server, "k3y") == {"correct": 3, "total": 3}


def test_auth_required_but_health_open(server):
    assert httpx.get(server + "/health").status_code == 200
    assert add(httpx.Client(base_url=server)).status_code == 401
    assert add(httpx.Client(base_url=server, headers={"Authorization": "Bearer k3y"})).status_code == 200


@pytest.mark.parametrize("k,ok", [(1, True), (100, True), (1000, True), (0, False), (1001, False), (True, False)])
def test_top_k_bounds(server, k, ok):
    c = httpx.Client(base_url=server, headers=H)
    assert add(c).status_code == 200
    r = c.post("/search", json={"query": "tea", "user_id": "u", "top_k": k})
    assert (r.status_code == 200) == ok


def test_search_never_exceeds_top_k_and_empty_is_list(server):
    c = httpx.Client(base_url=server, headers=H)
    for i in range(5):
        assert add(c, rid=f"r{i}", text=f"tea note {i}").status_code == 200
    assert len(c.post("/search", json={"query": "tea", "user_id": "u", "top_k": 3}).json()["data"]) <= 3
    assert c.post("/search", json={"query": "zzzqqq", "user_id": "nobody", "top_k": 5}).json() == {"data": []}


def test_add_retry_same_request_id_is_idempotent(server):
    c = httpx.Client(base_url=server, headers=H)
    for _ in range(3):
        assert add(c, rid="same").status_code == 200
    assert len(c.post("/search", json={"query": "tea", "user_id": "u", "top_k": 100}).json()["data"]) == 1


def test_malformed_add_rejected(server):
    c = httpx.Client(base_url=server, headers=H)
    r = c.post("/add", json={"request_id": "r", "user_id": "u", "session_id": "s", "messages": []})
    assert r.status_code == 422


def test_persists_across_restart(tmp_path):
    srv, url = start(tmp_path, None)
    assert add(httpx.Client(base_url=url)).status_code == 200
    srv.shutdown()
    srv.server_close()
    srv.mem.close()
    gc.collect()
    srv2, url2 = start(tmp_path, None)
    try:
        assert httpx.post(url2 + "/search", json={"query": "tea", "user_id": "u", "top_k": 5}).json()["data"]
    finally:
        srv2.shutdown()
