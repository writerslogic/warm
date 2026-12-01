# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""AML Add/Search adapter over the in-process WARM engine (warm-python).

Contract: https://agentmemoryleaderboard.ai/api-guide. One WARM store per
user_id gives hard isolation; Add persists synchronously and is searchable on
return. Search returns memory evidence only (stored text), never an answer.
"""
from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import threading
from collections import OrderedDict
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

MAX_BODY = 64 * 1024 * 1024
MAX_TOP_K = 1000
MAX_OPEN_STORES = 64


class ContractError(ValueError):
    pass


def _iso(ts_ms: int) -> str:
    return datetime.fromtimestamp(ts_ms / 1000, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def render_messages(messages: list[dict]) -> tuple[str, str | None]:
    """One memory text per Add chunk: `[date] role: content` per message."""
    lines, first = [], None
    for m in messages:
        content = m["content"]
        if not isinstance(content, str):
            content = "\n".join(p.get("text", "") for p in content if isinstance(p, dict) and p.get("type") == "text")
        ts = m.get("timestamp")
        if isinstance(ts, (int, float)) and not isinstance(ts, bool):
            stamp = _iso(int(ts))
            first = first or stamp
            lines.append(f"[{stamp}] {m['role']}: {content}")
        else:
            lines.append(f"{m['role']}: {content}")
    return "\n".join(lines), first


class Memory:
    """user_id -> WARM store. All access is serialised per store."""

    def __init__(self, root: Path, dim: int = 16384, embedder_factory=None):
        self.root, self.dim, self.embedder_factory = root, dim, embedder_factory
        self._stores: OrderedDict[str, tuple] = OrderedDict()
        self._lock = threading.Lock()
        root.mkdir(parents=True, exist_ok=True)

    def _open(self, user_id: str):
        from writerslogic_warm import Warm

        path = self.root / hashlib.sha256(user_id.encode()).hexdigest()[:32]
        kw = {"embedder": self.embedder_factory()} if self.embedder_factory else {}
        return Warm(self.dim, str(path), **kw)

    def _get(self, user_id: str):
        with self._lock:
            entry = self._stores.get(user_id)
            if entry is None:
                # Evict only stores nobody holds; one process may write a store at a time.
                while len(self._stores) >= MAX_OPEN_STORES:
                    old = next((k for k, (_, l) in self._stores.items() if l.acquire(blocking=False)), None)
                    if old is None:
                        break
                    _, l = self._stores.pop(old)
                    l.release()
                entry = (self._open(user_id), threading.Lock())
                self._stores[user_id] = entry
            self._stores.move_to_end(user_id)
            return entry

    def close(self) -> None:
        """Release every store so another engine may open the directory."""
        with self._lock:
            self._stores.clear()

    def add(self, user_id: str, request_id: str, messages: list[dict]) -> None:
        text, created = render_messages(messages)
        store, lock = self._get(user_id)
        doc = {"id": request_id, "text": text}
        if created:
            doc["metadata"] = {"created_at": created}
        with lock:  # same request_id on retry replaces, so Add is idempotent
            store.memorize_document(doc)

    def search(self, user_id: str, query: str, top_k: int) -> list[dict]:
        store, lock = self._get(user_id)
        with lock:
            hits = store.search_documents(query, {"k": top_k})
            out, seen = [], set()
            for h in hits:
                if h["id"] in seen or not h["text"].strip():
                    continue
                seen.add(h["id"])
                item = {"id": h["id"], "content": h["text"], "score": float(h["score"])}
                created = (h.get("metadata") or {}).get("created_at")
                if created:
                    item["created_at"] = created
                out.append(item)
        return out[:top_k]


def _str(body: dict, key: str) -> str:
    v = body.get(key)
    if not isinstance(v, str) or not v:
        raise ContractError(f"{key} must be a non-empty string")
    return v


def handle_add(mem: Memory, body: dict) -> dict:
    rid, uid, sid = _str(body, "request_id"), _str(body, "user_id"), _str(body, "session_id")
    msgs = body.get("messages")
    if not isinstance(msgs, list) or not msgs:
        raise ContractError("messages must be a non-empty array")
    for m in msgs:
        if not isinstance(m, dict) or not isinstance(m.get("role"), str) or not m.get("content"):
            raise ContractError("each message needs role and non-empty content")
    mem.add(uid, rid, msgs)
    return {"success": True, "request_id": rid, "user_id": uid, "session_id": sid}


def handle_search(mem: Memory, body: dict) -> dict:
    uid = _str(body, "user_id")
    query = body.get("query")
    if not isinstance(query, str) or not query.strip():
        raise ContractError("query must be a non-empty string")
    k = body.get("top_k")
    if not isinstance(k, int) or isinstance(k, bool) or not 1 <= k <= MAX_TOP_K:
        raise ContractError(f"top_k must be an integer in 1..{MAX_TOP_K}")
    return {"data": mem.search(uid, query, k)}


class Handler(BaseHTTPRequestHandler):
    mem: Memory
    api_key: str | None = None
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):  # request bodies are evaluation data; keep logs quiet
        pass

    def _send(self, code: int, obj: dict | None = None):
        data = json.dumps(obj if obj is not None else {}).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _authed(self) -> bool:
        if not self.api_key:
            return True
        h = self.headers
        got = h.get("X-Api-Key") or ""
        auth = h.get("Authorization") or ""
        if auth.split(" ", 1)[0] in ("Bearer", "Token") and " " in auth:
            got = got or auth.split(" ", 1)[1]
        return hmac.compare_digest(got.encode(), self.api_key.encode())

    def do_GET(self):
        if self.path == "/health":
            self._send(200, {"status": "ok"})
        else:
            self._send(404, {"error": "not found"})

    def do_POST(self):
        routes = {"/add": handle_add, "/search": handle_search}
        fn = routes.get(self.path)
        if fn is None:
            self._send(404, {"error": "not found"})
            return
        if not self._authed():
            self._send(401, {"error": "unauthorized"})
            return
        try:
            n = int(self.headers.get("Content-Length") or 0)
            if not 0 < n <= MAX_BODY:
                raise ContractError("body missing or too large")
            body = json.loads(self.rfile.read(n))
            if not isinstance(body, dict):
                raise ContractError("body must be an object")
            self._send(200, fn(self.mem, body))
        except (ContractError, json.JSONDecodeError) as e:
            self._send(422, {"error": str(e)})
        except Exception:
            self._send(500, {"error": "internal error"})


def make_server(root: Path, host: str, port: int, api_key: str | None, dim: int = 16384, embedder_factory=None):
    mem = Memory(root, dim, embedder_factory)
    srv = ThreadingHTTPServer((host, port), type("H", (Handler,), {"mem": mem, "api_key": api_key}))
    srv.mem = mem
    return srv


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--data", default="./aml-data")
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--port", type=int, default=8080)
    p.add_argument("--api-key-env", default="AML_MEMORY_KEY")
    p.add_argument("--local-embed", action="store_true", help="hybrid BM25 + local pure-Rust embedder (not text-embedding-v4)")
    a = p.parse_args()
    import os

    factory = None
    if a.local_embed:
        from writerslogic_warm import Embedder

        factory = Embedder
    srv = make_server(Path(a.data), a.host, a.port, os.environ.get(a.api_key_env), embedder_factory=factory)
    srv.serve_forever()


if __name__ == "__main__":
    main()
