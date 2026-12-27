# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""`strands.memory.MemoryStore` backed by WARM, for Strands Agents."""

from __future__ import annotations

import asyncio
import hashlib
import json
import os
import uuid
from typing import Any, Dict, Iterator, List, Optional, Union

from strands.memory import AddMessagesContext, ExtractionConfig, MemoryEntry, MemoryStore, SearchOptions
from strands.types.content import Message

from writerslogic_warm_integrations.core import Record, WarmBackend, WarmConfig

_SCOPE = "strands_scope"
_ROLE = "strands_role"
_META = "strands_metadata"
# Under the backend's limits of 4096 words and 64 KiB per record.
_MAX_WORDS = 4000
_MAX_CHARS = 16_000


def _pieces(text: str) -> Iterator[str]:
    """`text`, or consecutive parts of it when it is too long for one record."""
    if len(text) <= _MAX_CHARS and len(text.split()) <= _MAX_WORDS:
        yield text
        return
    part: List[str] = []
    size = 0
    for word in text.split():
        for start in range(0, len(word), _MAX_CHARS):
            chunk = word[start : start + _MAX_CHARS]
            if part and (len(part) == _MAX_WORDS or size + len(chunk) + 1 > _MAX_CHARS):
                yield " ".join(part)
                part, size = [], 0
            part.append(chunk)
            size += len(chunk) + 1
    if part:
        yield " ".join(part)


def _id(*key: Any) -> str:
    return hashlib.sha256(json.dumps(key).encode()).hexdigest()[:32]


class WarmMemoryStore(MemoryStore):
    """Long-term memory for a Strands `MemoryManager`.

    `scope` keeps one user's memories from another's: a store reads and writes only its own scope,
    so build one store per user. Adding the same content to a scope again updates it in place.

    `extraction` is Strands' setting. `True` saves conversation messages as they are, without a
    model call; an `ExtractionConfig` with an `extractor` saves the facts that extractor distils.
    """

    def __init__(
        self,
        name: str = "warm",
        *,
        scope: str = "",
        description: Optional[str] = None,
        max_search_results: int = 5,
        writable: bool = True,
        extraction: Union[ExtractionConfig, bool, None] = None,
        warm: Optional[WarmConfig] = None,
    ) -> None:
        if max_search_results < 1:
            raise ValueError("max_search_results must be >= 1")
        if warm is None:
            warm = WarmConfig(api_key=os.environ.get("WARM_API_KEY"))
        if warm.collection is None:
            warm.collection = "strands"
        self.name = name
        self.description = description
        self.max_search_results = max_search_results
        self.writable = writable
        self.extraction = extraction
        self.scope = scope
        self._session = uuid.uuid4().hex
        # Each synchronous agent call runs its own event loop, which a pooled async client cannot
        # outlive, so the calls go through the sync backend in a thread.
        self._backend = WarmBackend(warm)

    async def search(self, query: str, options: Optional[SearchOptions] = None) -> List[MemoryEntry]:
        """The scope's memories nearest to `query`, best first, with `id` and `score` metadata."""
        if not query.strip():
            return []
        k = (options or {}).get("max_search_results") or self.max_search_results
        k = min(k, self._backend.config.max_fetch)
        hits = await asyncio.to_thread(self._backend.recall, query, k=k, filter={_SCOPE: self.scope})
        entries = []
        for hit in hits:
            metadata: Dict[str, Any] = {**hit.metadata.get(_META, {}), "id": hit.id, "score": hit.score}
            if hit.metadata.get(_ROLE):
                metadata["role"] = hit.metadata[_ROLE]
            entries.append(MemoryEntry(content=hit.text, metadata=metadata))
        return entries

    async def add(self, content: str, metadata: Optional[Dict[str, Any]] = None) -> List[str]:
        """Store `content`; returns its record ids, more than one when it had to be split."""
        self._require_writable()
        if not content.strip():
            raise ValueError("memory content must not be blank")
        return await self._write(self._records(content, metadata or {}, "", "add", content))

    async def add_messages(self, messages: List[Message], context: Optional[AddMessagesContext] = None) -> List[str]:
        """Store the text of each message as its own memory. Tool calls and results are skipped."""
        self._require_writable()
        numbers = context.sequence_numbers if context is not None else None
        if numbers is not None and len(numbers) != len(messages):
            raise ValueError("sequence_numbers must align with messages")
        records: List[Record] = []
        for i, message in enumerate(messages):
            text = "\n".join(t for t in (block.get("text", "").strip() for block in message["content"]) if t)
            if text:
                # A retried batch repeats its numbers, so it rewrites the same records.
                key = ("message", message["role"], text) + ((self._session, numbers[i]) if numbers is not None else ())
                records.extend(self._records(text, {}, message["role"], *key))
        return await self._write(records)

    async def forget(self, ids: List[str]) -> int:
        """Delete memories of this scope by the `id` that `search` returned. Returns how many existed."""
        self._require_writable()

        def run() -> int:
            found = self._backend.get(ids)
            return self._backend.forget([r.id for r in found if r is not None and r.metadata.get(_SCOPE) == self.scope])

        return await asyncio.to_thread(run)

    async def clear(self) -> int:
        """Delete every memory of this scope. Returns how many records were removed."""
        self._require_writable()
        return await asyncio.to_thread(self._backend.forget_where, {_SCOPE: self.scope})

    def close(self) -> None:
        self._backend.close()

    def _require_writable(self) -> None:
        if not self.writable:
            raise PermissionError(f"memory store {self.name!r} is read-only")

    def _records(self, text: str, metadata: Dict[str, Any], role: str, *key: Any) -> List[Record]:
        meta = {_SCOPE: self.scope, _ROLE: role, _META: metadata}
        return [Record(_id(self.scope, *key, i), piece, meta) for i, piece in enumerate(_pieces(text))]

    async def _write(self, records: List[Record]) -> List[str]:
        return await asyncio.to_thread(self._backend.remember, records)
