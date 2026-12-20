# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""`agno.vectordb.base.VectorDb` backed by WARM, for Agno 3.x.

Chunk ids are the first 32 hex digits of `sha256(<document id or content digest>_<content hash>
[_<owner>])`, shaped like Agno's own stores (which use MD5). `Document.id` on a search result is
that stored id, which is what `id_exists` and `delete_by_id` take.
Ownership (`user_id`) is the metadata key `_agno_owner`: the empty string is
the shared bucket and `u:<user_id>` an owner. Caller metadata stays at the top level of the WARM
metadata, so equality filters run on the service; keys starting `_agno_` are reserved.
"""

from __future__ import annotations

import asyncio
import dataclasses
import uuid
from hashlib import sha256
from typing import Any, Dict, List, Mapping, Optional, Sequence, Union

from agno.filters import (
    AND, CONTAINS, EQ, GT, GTE, IN, LT, LTE, NEQ, NOT, OR, STARTSWITH, FilterExpr,
)
from agno.knowledge.document import Document
from agno.knowledge.embedder import Embedder
from agno.vectordb.base import VectorDb
from agno.vectordb.search import SearchType

from writerslogic_warm_integrations.core import AsyncWarmBackend, WarmBackend, WarmConfig
from writerslogic_warm_integrations.core.filters import And, Cmp, Eq, Filter, Not, Or, all_of
from writerslogic_warm_integrations.core.models import Hit, Record

_PREFIX = "_agno_"
_NAME = _PREFIX + "name"
_CONTENT_HASH = _PREFIX + "content_hash"
_CONTENT_ID = _PREFIX + "content_id"
_OWNER = _PREFIX + "owner"
_ORIGIN = _PREFIX + "content_origin"
_SIZE = _PREFIX + "size"
_GENERATION = _PREFIX + "generation"
_SCORE = "similarity_score"

FilterInput = Union[Mapping[str, Any], FilterExpr, Sequence[FilterExpr], None]


class _StartsWith(Filter):
    def __init__(self, key: str, prefix: str):
        self.key, self.prefix = key, prefix

    def matches(self, metadata: Mapping[str, Any]) -> bool:
        found = metadata.get(self.key)
        return isinstance(found, str) and found.startswith(self.prefix)


def _digest(text: str) -> str:
    return sha256(text.encode()).hexdigest()[:32]


def _owner(user_id: Optional[str]) -> str:
    return "" if user_id is None else f"u:{user_id}"


def _expression(expr: FilterExpr) -> Filter:
    if isinstance(expr, EQ):
        return Eq(expr.key, expr.value)
    if isinstance(expr, IN):
        return Cmp(expr.key, "in", list(expr.values))
    ops = ((NEQ, "ne"), (GT, "gt"), (GTE, "gte"), (LT, "lt"), (LTE, "lte"), (CONTAINS, "contains"))
    for kind, op in ops:
        if isinstance(expr, kind):
            return Cmp(expr.key, op, expr.value)
    if isinstance(expr, STARTSWITH):
        return _StartsWith(expr.key, expr.value)
    if isinstance(expr, AND):
        return And(tuple(_expression(e) for e in expr.expressions))
    if isinstance(expr, OR):
        return Or(tuple(_expression(e) for e in expr.expressions))
    if isinstance(expr, NOT):
        return Not(_expression(expr.expression))
    raise ValueError(f"unsupported Agno filter expression {type(expr).__name__}")


def to_filter(filters: FilterInput) -> Optional[Filter]:
    """A metadata dict is equality on every key; a filter expression or a list of them is ANDed."""
    if filters is None:
        return None
    if isinstance(filters, Mapping):
        return all_of([Eq(key, value) for key, value in filters.items()])
    if isinstance(filters, FilterExpr):
        return _expression(filters)
    if isinstance(filters, (list, tuple)) and all(isinstance(f, FilterExpr) for f in filters):
        return all_of([_expression(f) for f in filters])
    raise ValueError(f"unsupported filters of type {type(filters).__name__}: use a dict or Agno filter expressions")


class WarmVectorDb(VectorDb):
    """Agno vector database whose chunks live in a WARM collection.

    `warm.collection` scopes the store; it defaults to `name`, so `drop()` never touches other
    records in the tenant. Embedding order for a chunk: its own `embedding`, its own `embedder`,
    this store's `embedder`, then WARM's configured embedder. Queries use this store's `embedder`
    when set, otherwise WARM's, so documents embedded by a different model than the queries
    will not rank meaningfully.

    `similarity_threshold` drops results scoring below it. The score is cosine similarity, so
    it requires vector queries: it is refused with `WarmConfig(text_queries=True)` unless an
    Agno `embedder` is given.
    """

    def __init__(
        self,
        warm: Optional[WarmConfig] = None,
        *,
        embedder: Optional[Embedder] = None,
        id: Optional[str] = None,
        name: Optional[str] = None,
        description: Optional[str] = None,
        similarity_threshold: Optional[float] = None,
    ):
        super().__init__(id=id, name=name, description=description, similarity_threshold=similarity_threshold)
        config = warm or WarmConfig()
        self.warm = dataclasses.replace(config, collection=config.collection or self.name)
        self.embedder = embedder
        if similarity_threshold is not None and self.warm.text_queries and embedder is None:
            raise ValueError("similarity_threshold needs vector queries: pass an embedder or disable text_queries")
        self._sync: Optional[WarmBackend] = None
        self._async: Optional[AsyncWarmBackend] = None
        self._async_loop: Optional[asyncio.AbstractEventLoop] = None
        self._created = False

    @property
    def backend(self) -> WarmBackend:
        if self._sync is None:
            self._sync = WarmBackend(self.warm)
        return self._sync

    @property
    def abackend(self) -> AsyncWarmBackend:
        loop = asyncio.get_running_loop()
        if self._async is None or self._async_loop is not loop:
            self._async, self._async_loop = AsyncWarmBackend(self.warm), loop
        return self._async

    def close(self) -> None:
        if self._sync is not None:
            self._sync.close()
            self._sync = None

    async def aclose(self) -> None:
        if self._async is not None and self._async_loop is asyncio.get_running_loop():
            await self._async.aclose()
        self._async = self._async_loop = None

    def _ids(self, documents: List[Document], content_hash: str, owner: str) -> List[str]:
        seen: Dict[str, int] = {}
        ids = []
        for document in documents:
            base = document.id or _digest(document.content)
            key = f"{base}_{content_hash}" + (f"_{owner}" if owner else "")
            rid = _digest(key)
            if rid in seen:
                seen[rid] += 1
                rid = _digest(f"{rid}_{seen[rid]}")
            else:
                seen[rid] = 0
            ids.append(rid)
        return ids

    def _records(
        self,
        content_hash: str,
        documents: List[Document],
        filters: Optional[Dict[str, Any]],
        user_id: Optional[str],
        generation: Optional[str] = None,
    ) -> List[Record]:
        owner = _owner(user_id)
        records = []
        for rid, document in zip(self._ids(documents, content_hash, owner), documents):
            meta = {**(document.meta_data or {}), **(filters or {})}
            reserved = [key for key in meta if key.startswith(_PREFIX)]
            if reserved:
                raise ValueError(f"metadata keys {reserved} use the reserved prefix {_PREFIX!r}")
            meta[_CONTENT_HASH] = content_hash
            meta[_OWNER] = owner
            for key, value in ((_NAME, document.name), (_CONTENT_ID, document.content_id),
                               (_ORIGIN, document.content_origin), (_SIZE, document.size),
                               (_GENERATION, generation)):
                if value is not None:
                    meta[key] = value
            vector = document.embedding or None
            if vector is not None and len(vector) != self.warm.input_dim:
                raise ValueError(f"embedding has {len(vector)} dimensions, WARM expects {self.warm.input_dim}")
            records.append(Record(id=rid, text=document.content.replace("\x00", "\ufffd"), metadata=meta, vector=vector))
        return records

    def _embedder_for(self, document: Document) -> Optional[Embedder]:
        if document.embedding:
            return None
        return document.embedder or self.embedder

    def _embed(self, documents: List[Document]) -> None:
        for document in documents:
            embedder = self._embedder_for(document)
            if embedder is not None:
                document.embed(embedder=embedder)

    async def _aembed(self, documents: List[Document]) -> None:
        pending = [(d, e) for d in documents if (e := self._embedder_for(d)) is not None]
        await asyncio.gather(*(d.async_embed(embedder=e) for d, e in pending))

    def _stale(self, content_hash: str, user_id: Optional[str], generation: str) -> Filter:
        return And((Eq(_CONTENT_HASH, content_hash), Eq(_OWNER, _owner(user_id)), Cmp(_GENERATION, "ne", generation)))

    def _scope(self, filters: FilterInput, user_id: Optional[str]) -> Optional[Filter]:
        terms = [to_filter(filters)]
        if user_id is not None:
            terms.append(Cmp(_OWNER, "in", ["", _owner(user_id)]))
        return all_of([t for t in terms if t is not None])

    def _documents(self, hits: List[Hit]) -> List[Document]:
        documents = []
        for hit in hits:
            if self.similarity_threshold is not None and hit.score < self.similarity_threshold:
                continue
            meta = {k: v for k, v in hit.metadata.items() if not k.startswith(_PREFIX)}
            meta[_SCORE] = hit.score
            documents.append(
                Document(
                    id=hit.id,
                    name=hit.metadata.get(_NAME),
                    content=hit.text,
                    meta_data=meta,
                    embedder=self.embedder,
                    content_id=hit.metadata.get(_CONTENT_ID),
                    content_origin=hit.metadata.get(_ORIGIN),
                    size=hit.metadata.get(_SIZE),
                )
            )
        return documents

    def _rerank(self, query: str, documents: List[Document]) -> List[Document]:
        reranker = self.reranker
        return reranker.rerank(query=query, documents=documents) if reranker and documents else documents

    def create(self) -> None:
        self._created = True

    async def async_create(self) -> None:
        self._created = True

    def exists(self) -> bool:
        return self._created or bool(self.backend.list(limit=1).records)

    async def async_exists(self) -> bool:
        return self._created or bool((await self.abackend.list(limit=1)).records)

    def drop(self) -> None:
        self.backend.forget_where(None)
        self._created = False

    async def async_drop(self) -> None:
        await self.abackend.forget_where(None)
        self._created = False

    def optimize(self) -> None:
        self.backend.maintain()

    def name_exists(self, name: str) -> bool:
        return bool(self.backend.list(Eq(_NAME, name), limit=1).records)

    async def async_name_exists(self, name: str) -> bool:
        return bool((await self.abackend.list(Eq(_NAME, name), limit=1)).records)

    def id_exists(self, id: str) -> bool:
        return self.backend.get([id])[0] is not None

    def content_hash_exists(self, content_hash: str, user_id: Optional[str] = None) -> bool:
        return bool(self.backend.list(And((Eq(_CONTENT_HASH, content_hash), Eq(_OWNER, _owner(user_id)))), limit=1).records)

    def upsert_available(self) -> bool:
        return True

    def insert(
        self, content_hash: str, documents: List[Document], filters: Optional[Dict[str, Any]] = None,
        user_id: Optional[str] = None,
    ) -> None:
        if not documents:
            return
        self._embed(documents)
        self.backend.remember(self._records(content_hash, documents, filters, user_id))
        self._created = True

    async def async_insert(
        self, content_hash: str, documents: List[Document], filters: Optional[Dict[str, Any]] = None,
        user_id: Optional[str] = None,
    ) -> None:
        if not documents:
            return
        await self._aembed(documents)
        await self.abackend.remember(self._records(content_hash, documents, filters, user_id))
        self._created = True

    def upsert(
        self, content_hash: str, documents: List[Document], filters: Optional[Dict[str, Any]] = None,
        user_id: Optional[str] = None,
    ) -> None:
        """Replace the owner's chunks of `content_hash`: new chunks are written before the old are removed."""
        self._embed(documents)
        generation = uuid.uuid4().hex
        self.backend.remember(self._records(content_hash, documents, filters, user_id, generation))
        self.backend.forget_where(self._stale(content_hash, user_id, generation))
        self._created = True

    async def async_upsert(
        self, content_hash: str, documents: List[Document], filters: Optional[Dict[str, Any]] = None,
        user_id: Optional[str] = None,
    ) -> None:
        await self._aembed(documents)
        generation = uuid.uuid4().hex
        backend = self.abackend
        await backend.remember(self._records(content_hash, documents, filters, user_id, generation))
        await backend.forget_where(self._stale(content_hash, user_id, generation))
        self._created = True

    def search(
        self, query: str, limit: int = 5, filters: FilterInput = None, user_id: Optional[str] = None
    ) -> List[Document]:
        flt = self._scope(filters, user_id)
        vector = self.embedder.get_embedding(query) if self.embedder is not None else None
        hits = self.backend.recall(None if vector else query, vector=vector or None, k=limit, filter=flt)
        return self._rerank(query, self._documents(hits))

    async def async_search(
        self, query: str, limit: int = 5, filters: FilterInput = None, user_id: Optional[str] = None
    ) -> List[Document]:
        flt = self._scope(filters, user_id)
        vector = await self.embedder.async_get_embedding(query) if self.embedder is not None else None
        hits = await self.abackend.recall(None if vector else query, vector=vector or None, k=limit, filter=flt)
        documents = self._documents(hits)
        return await asyncio.to_thread(self._rerank, query, documents)

    def delete(self) -> bool:
        self.drop()
        return True

    def delete_by_id(self, id: str) -> bool:
        return self.backend.forget([id]) > 0

    def delete_by_name(self, name: str) -> bool:
        return self.backend.forget_where(Eq(_NAME, name)) > 0

    def delete_by_metadata(self, metadata: Dict[str, Any]) -> bool:
        """An empty mapping deletes nothing."""
        if not metadata:
            return False
        return self.backend.forget_where(to_filter(metadata)) > 0

    def delete_by_content_id(self, content_id: str, user_id: Optional[str] = None) -> bool:
        terms: List[Filter] = [Eq(_CONTENT_ID, content_id)]
        if user_id is not None:
            terms.append(Eq(_OWNER, _owner(user_id)))
        return self.backend.forget_where(all_of(terms)) > 0

    def get_supported_search_types(self) -> List[str]:
        return [SearchType.vector, SearchType.hybrid] if self.warm.text_queries else [SearchType.vector]
