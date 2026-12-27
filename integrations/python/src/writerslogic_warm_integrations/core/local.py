# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Runs the backend against an in-process store: `url="file:./warm-data"`, no server.

The transports here answer the `warm-server` calls `backend.py` makes, with the same limits and
error shape, from a `writerslogic_warm.Warm` store. A store takes one writer, so every backend
in the process that names the same directory and tenant shares one handle. Another process that
opens it gets `WarmError(code="store_locked")`; use `warm-server` to share a store.
"""

from __future__ import annotations

import json
import math
import os
import re
import threading
import unicodedata
import weakref
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple
from urllib.parse import unquote, urlsplit
from urllib.request import url2pathname

import anyio.to_thread
import httpx

from .models import WarmError

BASE_URL = "http://warm.local"

_MAX_ID_BYTES = 256
_MAX_TEXT_BYTES = 64 * 1024
_MAX_METADATA_BYTES = 64 * 1024
_MAX_TOP_K = 1000
_CHUNK_WORDS = 4096
_TENANT = re.compile(r"[A-Za-z0-9_-]{1,64}")
_DOCUMENT = "/api/v1/documents/"


def is_local(url: str) -> bool:
    return url[:5].lower() == "file:"


def store_path(url: str) -> Path:
    """The directory a `file:` URL names: `file:relative`, `file:~/home` or `file:///absolute`."""
    parts = urlsplit(url)
    if parts.netloc not in ("", "localhost"):
        raise ValueError(f"{url!r} names a host; write file:./relative or file:///absolute")
    if parts.query or parts.fragment:
        raise ValueError(f"{url!r}: percent-encode '?' and '#' in a store path")
    if not parts.path:
        raise ValueError("a file: URL needs a directory, for example file:./warm-data")
    return Path(os.path.realpath(os.path.expanduser(url2pathname(parts.path))))


def _engine() -> Any:
    try:
        import writerslogic_warm
    except ImportError as error:
        raise ImportError('file: URLs need the in-process engine: pip install warm-python') from error
    if not hasattr(writerslogic_warm.Warm, "list_documents"):
        raise ImportError('this warm-python is too old for file: URLs: pip install -U warm-python')
    return writerslogic_warm


class _Store:
    def __init__(self, warm: Any, dim: int):
        self.warm, self.dim, self.users = warm, dim, 0


_lock = threading.Lock()
_stores: Dict[str, _Store] = {}


def _acquire(path: Path, dim: int) -> Any:
    engine = _engine()
    key = str(path)
    with _lock:
        store = _stores.get(key)
        if store is None:
            path.mkdir(parents=True, exist_ok=True)
            try:
                store = _Store(engine.Warm(path=key, embedding_dimensions=dim), dim)
            except engine.StoreLockedError as error:
                raise WarmError(f"{error}; run warm-server to share a store between processes", code="store_locked") from error
            except ValueError as error:
                raise WarmError(f"cannot open {key} with input_dim={dim}: {error}", code="incompatible_store") from error
            _stores[key] = store
        elif store.dim != dim:
            raise WarmError(f"{key} is open with input_dim={store.dim}, not {dim}", code="incompatible_store")
        store.users += 1
        return store.warm


def _release(key: str) -> None:
    with _lock:
        store = _stores[key]
        store.users -= 1
        if store.users == 0:
            del _stores[key]
            store.warm.close()


class _Invalid(Exception):
    pass


def _check_id(value: Any) -> None:
    if (
        not isinstance(value, str)
        or not 1 <= len(value.encode("utf-8")) <= _MAX_ID_BYTES
        or value.startswith("hms:")
        or any(unicodedata.category(c) == "Cc" for c in value)
    ):
        raise _Invalid(f'id must be 1..={_MAX_ID_BYTES} bytes, without control characters or the reserved "hms:" prefix')


class _Service:
    """The endpoints, independent of sync or async I/O. Opens the store on the first call."""

    def __init__(self, url: str, tenant: Optional[str], dim: int):
        _engine()
        if tenant and not _TENANT.fullmatch(tenant):
            raise ValueError("tenant_id must be 1..64 ASCII letters, digits, '_' or '-'")
        # Hex keeps tenants apart on case-insensitive filesystems.
        self._path = store_path(url) / (tenant or "default").encode().hex()
        self._dim = dim
        self._warm: Any = None
        self._finalizer: Optional[Callable[[], Any]] = None
        self._opening = threading.Lock()
        self._closed = False

    def close(self) -> None:
        with self._opening:
            self._closed = True
            if self._finalizer is not None:
                self._finalizer()

    def _open(self) -> Any:
        with self._opening:
            if self._closed:
                raise RuntimeError("the backend is closed")
            if self._warm is None:
                self._warm = _acquire(self._path, self._dim)
                self._finalizer = weakref.finalize(self, _release, str(self._path))
            return self._warm

    def handle(self, request: httpx.Request, content: bytes) -> httpx.Response:
        warm = self._open()
        try:
            status, body = self._route(warm, request, content)
        except (_Invalid, ValueError) as error:
            status, body = 422, {"error": {"code": "invalid_request", "message": str(error)}}
        # Metadata may hold lone surrogates; escaped JSON carries them, UTF-8 cannot.
        return httpx.Response(status, content=json.dumps(body).encode(), headers={"content-type": "application/json"}, request=request)

    def _route(self, warm: Any, request: httpx.Request, content: bytes) -> Tuple[int, Any]:
        path = request.url.raw_path.split(b"?")[0].decode("ascii")
        call = (request.method, path)
        if call == ("POST", "/api/v1/documents/batch"):
            documents = [self._document(d) for d in json.loads(content)]
            if documents:
                warm.memorize_documents(documents)
            return 200, {"added": len(documents)}
        if call == ("GET", "/api/v1/documents"):
            return 200, self._list(warm, request.url.params)
        if call == ("POST", "/api/v1/query"):
            return 200, {"matches": self._query(warm, json.loads(content))}
        if call == ("POST", "/api/v1/index/maintain"):
            warm.train_document_index()
            return 200, {"documentIndexTrained": bool(warm.list_documents(None, 1))}
        if call == ("GET", "/openapi.json"):
            return 200, {"components": {"schemas": {"QueryIn": {"properties": {"document_ids": {}}}}}}
        if request.method == "DELETE" and path.startswith(_DOCUMENT):
            document_id = unquote(path[len(_DOCUMENT) :], errors="strict")
            _check_id(document_id)
            if warm.delete_document(document_id):
                return 200, {"deleted": True}
        return 404, {"error": {"code": "not_found", "message": "not found"}}

    def _vector(self, values: Any, what: str) -> List[float]:
        if not isinstance(values, list) or len(values) != self._dim:
            size = len(values) if isinstance(values, list) else 0
            raise _Invalid(f"{what} must have exactly {self._dim} values (got {size})")
        if not all(isinstance(v, (int, float)) and math.isfinite(v) for v in values):
            raise _Invalid(f"{what} values must be finite")
        if not any(values):
            raise _Invalid(f"{what} must not be all zeros")
        return values

    def _document(self, document: Dict[str, Any]) -> Dict[str, Any]:
        _check_id(document.get("id"))
        text = document.get("text") or ""
        if len(text.encode("utf-8")) > _MAX_TEXT_BYTES:
            raise _Invalid(f"text exceeds {_MAX_TEXT_BYTES} bytes")
        if len(text.split()) > _CHUNK_WORDS:
            raise _Invalid(f"text must be at most {_CHUNK_WORDS} words; split the document")
        metadata = document.get("metadata") or {}
        if len(json.dumps(metadata, ensure_ascii=False, separators=(",", ":")).encode("utf-8")) > _MAX_METADATA_BYTES:
            raise _Invalid(f"metadata exceeds {_MAX_METADATA_BYTES} bytes")
        has_text = bool(text.strip())
        return {
            "id": document["id"],
            # The engine indexes at least one word, so a vector-only document gets an unstored one.
            "text": text if has_text else "_",
            "storeText": has_text,
            "metadata": metadata,
            "chunkWords": _CHUNK_WORDS,
            "overlapWords": 0,
            "embeddings": [self._vector(document.get("vector"), "vector")],
        }

    @staticmethod
    def _list(warm: Any, params: httpx.QueryParams) -> Dict[str, Any]:
        limit, after = int(params.get("limit", 100)), params.get("after")
        page = warm.list_documents(None if after is None else after + "\0", limit + 1)
        more, page = len(page) > limit, page[:limit]
        return {
            "documents": [{"id": d["id"], "metadata": d["metadata"]} for d in page],
            "next_cursor": page[-1]["id"] if more else None,
        }

    def _query(self, warm: Any, query: Dict[str, Any]) -> List[Dict[str, Any]]:
        k = query["top_k"]
        if not 1 <= k <= _MAX_TOP_K:
            raise _Invalid(f"top_k must be 1..={_MAX_TOP_K}")
        options = {
            "k": k,
            "candidateLimit": max(k, 100),
            "embedding": self._vector(query.get("query_vector"), "query_vector"),
            "lexicalWeight": 0.0,
            "semanticWeight": 1.0,
            "minSemanticScore": -1.0,
        }
        if query.get("filter"):
            options["filter"] = query["filter"]
        if "document_ids" in query:
            options["documentIds"] = query["document_ids"]
        return [
            {
                "id": hit["documentId"],
                "text": hit["text"] or "",
                "metadata": hit["metadata"],
                "score": hit["semanticScore"] or 0.0,
            }
            for hit in warm.search_documents("", options)
        ]


class LocalTransport(httpx.BaseTransport):
    def __init__(self, url: str, tenant: Optional[str], dim: int):
        self._service = _Service(url, tenant, dim)

    def handle_request(self, request: httpx.Request) -> httpx.Response:
        return self._service.handle(request, request.read())

    def close(self) -> None:
        self._service.close()


class AsyncLocalTransport(httpx.AsyncBaseTransport):
    def __init__(self, url: str, tenant: Optional[str], dim: int):
        self._service = _Service(url, tenant, dim)

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        content = await request.aread()
        # Runs to completion when the caller is cancelled, so a write is never abandoned midway.
        return await anyio.to_thread.run_sync(self._service.handle, request, content)

    async def aclose(self) -> None:
        await anyio.to_thread.run_sync(self._service.close)
