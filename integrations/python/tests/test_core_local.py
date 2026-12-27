# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""What only the in-process store has: files, a writer lock and handles shared in the process."""

import gc
import subprocess
import sys

import pytest

if not hasattr(pytest.importorskip("writerslogic_warm").Warm, "list_documents"):
    pytest.skip("this warm-python has no list_documents", allow_module_level=True)

from writerslogic_warm_integrations.core import AsyncWarmBackend, Record, WarmBackend, WarmConfig, WarmError
from writerslogic_warm_integrations.core.local import store_path


def config(root, **kw):
    return WarmConfig(**{"url": f"file://{root}", "input_dim": 16, **kw})


async def test_backends_on_one_path_share_a_store_until_the_last_closes(tmp_path):
    first, second = WarmBackend(config(tmp_path)), AsyncWarmBackend(config(tmp_path))
    first.remember([Record("a", "alpha")])
    assert [h.id for h in await second.recall("alpha")] == ["a"]
    first.close()
    first.close()
    await second.remember([Record("b", "beta")])
    await second.aclose()
    with WarmBackend(config(tmp_path)) as reopened:
        assert [r.id for r in reopened.list().records] == ["a", "b"]


def test_a_dropped_backend_releases_the_store(tmp_path):
    backend = WarmBackend(config(tmp_path))
    backend.remember([Record("a", "alpha")])
    del backend
    gc.collect()
    assert open_elsewhere(tmp_path) == "opened"


def test_another_process_is_refused_while_the_store_is_open(tmp_path):
    with WarmBackend(config(tmp_path)) as backend:
        backend.remember([Record("a", "alpha")])
        assert open_elsewhere(tmp_path) == "store_locked"
    assert open_elsewhere(tmp_path) == "opened"


def open_elsewhere(root):
    code = (
        "import sys\n"
        "from writerslogic_warm_integrations.core import WarmBackend, WarmError\n"
        "try:\n"
        "    WarmBackend(url='file://' + sys.argv[1], input_dim=16).list()\n"
        "    print('opened')\n"
        "except WarmError as error:\n"
        "    print(error.code)\n"
    )
    out = subprocess.run([sys.executable, "-c", code, str(root)], capture_output=True, text=True, timeout=60, check=True)
    return out.stdout.strip()


def test_the_embedding_size_is_fixed_open_or_reopened(tmp_path):
    with WarmBackend(config(tmp_path)) as backend:
        backend.remember([Record("a", "alpha")])
        with WarmBackend(config(tmp_path, input_dim=8)) as other, pytest.raises(WarmError) as error:
            other.list()
        assert error.value.code == "incompatible_store"
    with WarmBackend(config(tmp_path, input_dim=8)) as other, pytest.raises(WarmError) as error:
        other.list()
    assert error.value.code == "incompatible_store"


def test_tenants_are_separate_stores(tmp_path):
    with WarmBackend(config(tmp_path, tenant_id="a")) as a, WarmBackend(config(tmp_path, tenant_id="A")) as b:
        a.remember([Record("x", "alpha")])
        assert b.list().records == []
    with pytest.raises(ValueError):
        WarmBackend(config(tmp_path, tenant_id="../a"))


def test_ids_survive_url_quoting(tmp_path):
    ids = ["a/b", "50%", "%2F", "q?x=1#y", "héé", "sp ace", ".."]
    with WarmBackend(config(tmp_path, collection="c")) as backend:
        backend.remember([Record(i, "alpha") for i in ids])
        assert backend.forget(ids[:-1]) == len(ids) - 1
        assert backend.forget(ids) == 1


@pytest.mark.parametrize("delta", [-1, 0, 1])
def test_enumeration_at_the_page_size(tmp_path, delta):
    with WarmBackend(config(tmp_path)) as backend:
        backend.remember([Record(f"{i:05}", "alpha", {"n": i}) for i in range(1000 + delta)])
        assert backend.forget_where({"n": {"$gte": 1}}) == 999 + delta
        assert [r.id for r in backend.list().records] == ["00000"]


def test_a_rejected_batch_stores_nothing(tmp_path):
    with WarmBackend(config(tmp_path)) as backend:
        with pytest.raises(WarmError) as error:
            backend.remember([Record("ok", "alpha"), Record("bad", "alpha", vector=[0.0] * 16)])
        assert (error.value.status, error.value.code) == (422, "invalid_request")
        assert backend.list().records == []


def test_file_urls(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    root = tmp_path.resolve()
    assert store_path("file:./data") == store_path("file:data") == root / "data"
    assert store_path(f"file://{root}/a%20b") == root / "a b"
    assert store_path("file:~/data") == root / "home" / "data"
    for url in ("file:", "file://host/data", "file:data?x=1", "file:data#x"):
        with pytest.raises(ValueError):
            store_path(url)
    with pytest.raises(ValueError):
        WarmConfig(url="file:data", input_dim=8, text_queries=True)
