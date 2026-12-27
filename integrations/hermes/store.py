"""One WARM store, shared safely by every agent and process that uses a Hermes profile."""

from __future__ import annotations

import importlib
import os
import sys
import threading
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any


def _import_engine() -> None:
    """Import WARM from a thread that stays alive.

    warm-python 0.8.2 ties its allocator to the importing thread and crashes in every other thread
    once that one exits. Hermes loads plugins on short-lived threads.
    """
    if "writerslogic_warm" in sys.modules:
        return
    imported = threading.Event()

    def hold() -> None:
        try:
            importlib.import_module("writerslogic_warm")
        except Exception:
            return  # the import below raises the same error where the caller sees it
        finally:
            imported.set()
        threading.Event().wait()

    threading.Thread(target=hold, name="warm-import", daemon=True).start()
    imported.wait()


_import_engine()

from writerslogic_warm import Embedder, StoreLockedError, Warm  # noqa: E402

DIMENSIONS = 16384
WRITER_WAIT_SECONDS = 10.0


class Store:
    """Reads through a lock-free reader and writes through short writer sessions.

    WARM allows one writer at a time. Holding it for the life of an agent would lock out the
    gateway, a second terminal or a cron run on the same profile, so each write opens the store,
    commits and closes it.
    """

    def __init__(self, path: Path, key: Path) -> None:
        self._path = path
        self._key = key
        self._lock = threading.RLock()
        self._embedder: Embedder | None = None
        self._reader: Warm | None = None

    def _options(self) -> dict[str, Any]:
        if self._embedder is None:
            self._embedder = Embedder(offline=True)
        return {"embedder": self._embedder, "master_key_path": str(self._key)}

    @contextmanager
    def _writer(self) -> Iterator[Warm]:
        with self._lock:
            options = self._options()
            self._path.parent.mkdir(parents=True, exist_ok=True)
            os.chmod(self._path.parent, 0o700)
            deadline = time.monotonic() + WRITER_WAIT_SECONDS
            while True:
                try:
                    store = Warm(DIMENSIONS, str(self._path), **options)
                    break
                except StoreLockedError:
                    if time.monotonic() >= deadline:
                        raise
                    time.sleep(0.05)
            try:
                yield store
            finally:
                store.close()

    def remember(self, facts: list[dict[str, Any]]) -> list[dict[str, Any]]:
        with self._writer() as store:
            return store.remember({"facts": facts})["remembered"]

    def forget(self, ids: list[str]) -> list[str]:
        """Erase facts, the versions they replaced, and the whole exchange a turn belongs to."""
        if not (self._path / "store.json").exists():
            return []
        forgotten: set[str] = set()
        with self._writer() as store:
            scopes: list[dict[str, Any]] = [{"kind": "ids", "ids": ids}]
            for fact_id in ids:
                fact = store.memory_call("get", {"id": fact_id})["fact"]
                turn = ((fact or {}).get("metadata") or {}).get("turn")
                if turn:
                    scopes.append({"kind": "matching", "filter": {"turn": turn}})
            for scope in scopes:
                report = store.forget({"scope": scope, "includeChain": True, "synchronous": True})
                forgotten.update(report["forgotten"])
        return sorted(forgotten)

    def recall(self, query: str, limit: int) -> list[dict[str, Any]]:
        with self._lock:
            if self._reader is None:
                if not (self._path / "store.json").exists():
                    return []
                self._reader = Warm.open_read_only(DIMENSIONS, str(self._path), **self._options())
            else:
                self._reader.refresh()
            return self._reader.recall(query, {"k": limit, "explain": True})["results"]

    def close(self) -> None:
        with self._lock:
            if self._reader is not None:
                self._reader.close()
                self._reader = None
