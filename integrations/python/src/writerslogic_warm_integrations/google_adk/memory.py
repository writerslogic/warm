# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""`google.adk.memory.BaseMemoryService` backed by WARM, for Google ADK 2.x."""

from __future__ import annotations

import hashlib
import json
import os
import uuid
from collections.abc import Mapping, Sequence
from datetime import datetime
from typing import Any, Dict, List, Optional

from google.adk.events import Event, get_active_events
from google.adk.memory import BaseMemoryService
from google.adk.memory.base_memory_service import SearchMemoryResponse
from google.adk.memory.memory_entry import MemoryEntry
from google.adk.sessions import Session
from google.genai import types
from typing_extensions import override

from writerslogic_warm_integrations.core import AsyncWarmBackend, Record, WarmConfig
from writerslogic_warm_integrations.core.models import Hit

_APP = "adk_app"
_USER = "adk_user"
_SESSION = "adk_session"
_EVENT = "adk_event"
_AUTHOR = "adk_author"
_ROLE = "adk_role"
_TS = "adk_ts"
_TIME = "adk_time"
_META = "adk_m_"


def _event_text(content: Optional[types.Content]) -> str:
    """The visible text of a content: text parts that are not model thoughts, joined by spaces."""
    if not content or not content.parts:
        return ""
    texts = [p.text.strip() for p in content.parts if p.text and not p.thought]
    return " ".join(t for t in texts if t)


def _record_id(app_name: str, user_id: str, session_id: str, item_id: str) -> str:
    key = json.dumps([app_name, user_id, session_id, item_id], ensure_ascii=False)
    return hashlib.sha256(key.encode("utf-8")).hexdigest()[:32]


def _event_id(event: Event, text: str) -> str:
    if event.id:
        return event.id
    payload = f"{event.author or ''}:{event.timestamp}:{text}".encode("utf-8")
    return hashlib.sha256(payload).hexdigest()[:32]


class WarmMemoryService(BaseMemoryService):
    """ADK memory service that stores conversation events in WARM and searches them semantically.

    Pass it to `Runner(memory_service=...)`; the `load_memory` and `preload_memory` tools then
    search it. Each event with visible text becomes one record, scoped by app name and user id and
    tagged with its session. Record ids are derived from (app, user, session, event id), so adding
    the same session again updates records in place instead of duplicating them.
    `add_session_to_memory` also deletes the records of events a rewind took back.

    `add_events_to_memory` stores a delta. A rewind inside the delta is applied, but a rewind of
    an invocation stored by an earlier call is only applied by `add_session_to_memory`. Its
    `custom_metadata` is ignored, as in ADK's built-in services. `add_memory` stores explicit
    entries with their `custom_metadata`; `delete_memory` removes one memory by the id that
    `search_memory` returned.
    """

    def __init__(self, *, warm: Optional[WarmConfig] = None, collection: str = "adk", k: int = 10) -> None:
        if k < 1:
            raise ValueError("k must be >= 1")
        if warm is None:
            warm = WarmConfig(api_key=os.environ.get("WARM_API_KEY"))
        if warm.collection is None:
            warm.collection = collection
        self._k = k
        self._backend = AsyncWarmBackend(warm)

    def _event_records(
        self, app_name: str, user_id: str, session_id: str, events: Sequence[Event]
    ) -> List[Record]:
        records = []
        for event in events:
            text = _event_text(event.content)
            if not text:
                continue
            event_id = _event_id(event, text)
            meta: Dict[str, Any] = {
                _APP: app_name, _USER: user_id, _SESSION: session_id, _EVENT: event_id,
                _AUTHOR: event.author or "", _ROLE: event.content.role or "", _TS: float(event.timestamp),
            }
            records.append(Record(_record_id(app_name, user_id, session_id, event_id), text, meta))
        return records

    async def _write(
        self, app_name: str, user_id: str, session_id: str, events: Sequence[Event], all_events: Sequence[Event]
    ) -> None:
        live_ids = {id(e) for e in events}
        await self._backend.remember(self._event_records(app_name, user_id, session_id, events))
        rewound = [
            _record_id(app_name, user_id, session_id, _event_id(e, _event_text(e.content)))
            for e in all_events
            if id(e) not in live_ids and _event_text(e.content)
        ]
        if rewound:
            await self._backend.forget(rewound)

    @override
    async def add_session_to_memory(self, session: Session) -> None:
        await self._write(
            session.app_name, session.user_id, session.id, get_active_events(session.events), session.events
        )

    @override
    async def add_events_to_memory(
        self,
        *,
        app_name: str,
        user_id: str,
        events: Sequence[Event],
        session_id: Optional[str] = None,
        custom_metadata: Optional[Mapping[str, object]] = None,
    ) -> None:
        events = list(events)
        await self._write(app_name, user_id, session_id or "", get_active_events(events), events)

    @override
    async def add_memory(
        self,
        *,
        app_name: str,
        user_id: str,
        memories: Sequence[MemoryEntry],
        custom_metadata: Optional[Mapping[str, object]] = None,
    ) -> None:
        records = []
        for entry in memories:
            text = _event_text(entry.content)
            if not text:
                raise ValueError("a memory entry needs visible text content")
            item_id = entry.id or uuid.uuid4().hex
            meta: Dict[str, Any] = {_META + k: v for k, v in entry.custom_metadata.items()}
            meta.update({
                _APP: app_name, _USER: user_id, _SESSION: "", _EVENT: item_id,
                _AUTHOR: entry.author or "", _ROLE: entry.content.role or "", _TIME: entry.timestamp or "",
            })
            records.append(Record(_record_id(app_name, user_id, "", item_id), text, meta))
        await self._backend.remember(records)

    @staticmethod
    def _to_entry(hit: Hit) -> MemoryEntry:
        meta = hit.metadata
        if meta.get(_TIME):
            timestamp: Optional[str] = meta[_TIME]
        elif meta.get(_TS) is not None:
            timestamp = datetime.fromtimestamp(meta[_TS]).isoformat()
        else:
            timestamp = None
        custom = {k[len(_META):]: v for k, v in meta.items() if k.startswith(_META)}
        custom.update({"session_id": meta.get(_SESSION) or None, "event_id": meta.get(_EVENT), "score": hit.score})
        return MemoryEntry(
            id=hit.id,
            content=types.Content(role=meta.get(_ROLE) or None, parts=[types.Part(text=hit.text)]),
            author=meta.get(_AUTHOR) or None,
            timestamp=timestamp,
            custom_metadata=custom,
        )

    @override
    async def search_memory(self, *, app_name: str, user_id: str, query: str) -> SearchMemoryResponse:
        if not query or not query.strip():
            return SearchMemoryResponse()
        hits = await self._backend.recall(query, k=self._k, filter={_APP: app_name, _USER: user_id})
        return SearchMemoryResponse(memories=[self._to_entry(h) for h in hits])

    @override
    async def delete_memory(self, *, app_name: str, user_id: str, memory_id: Optional[str] = None) -> None:
        if not memory_id:
            raise ValueError("memory_id is required")
        (record,) = await self._backend.get([memory_id])
        if record is None or record.metadata.get(_APP) != app_name or record.metadata.get(_USER) != user_id:
            return
        await self._backend.forget([memory_id])

    async def clear(self, *, app_name: str, user_id: str) -> int:
        """Delete every memory of one user of one app. Returns how many records were removed."""
        return await self._backend.forget_where({_APP: app_name, _USER: user_id})

    async def close(self) -> None:
        await self._backend.aclose()
