# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import pytest

pytest.importorskip("google.adk")

from google.adk.events import Event, EventActions  # noqa: E402
from google.adk.memory import BaseMemoryService  # noqa: E402
from google.adk.memory.memory_entry import MemoryEntry  # noqa: E402
from google.adk.sessions import Session  # noqa: E402
from google.genai import types  # noqa: E402

from writerslogic_warm_integrations.core import HashingEmbedder, WarmConfig  # noqa: E402
from writerslogic_warm_integrations.google_adk import WarmMemoryService  # noqa: E402

DIM = 64


def make(server, tenant=None, **kw):
    warm = WarmConfig(url=server.url, tenant_id=tenant or server.tenant(), input_dim=DIM, embedder=HashingEmbedder(DIM))
    return WarmMemoryService(warm=warm, **kw)


def event(invocation, author, text, ts, *, thought=False, rewind=None):
    content = None
    if text is not None:
        role = "user" if author == "user" else "model"
        content = types.Content(role=role, parts=[types.Part(text=text, thought=thought or None)])
    actions = EventActions(rewind_before_invocation_id=rewind) if rewind else EventActions()
    return Event(invocation_id=invocation, author=author, content=content, timestamp=ts, actions=actions)


def session(sid, events, app="app", user="ann"):
    return Session(id=sid, app_name=app, user_id=user, events=events)


def texts(response):
    return [m.content.parts[0].text for m in response.memories]


async def test_session_roundtrip_scoped_by_app_and_user(server):
    mem = make(server)
    assert isinstance(mem, BaseMemoryService)
    s = session("s1", [
        event("i1", "user", "My cat is named Biscuit", 1_700_000_000.0),
        event("i1", "agent", "Biscuit is a lovely name", 1_700_000_001.0),
    ])
    await mem.add_session_to_memory(s)
    await mem.add_session_to_memory(session("s2", [event("i1", "user", "Bob owns a parrot", 1.0)], user="bob"))

    found = await mem.search_memory(app_name="app", user_id="ann", query="cat named Biscuit")
    assert texts(found)[0] == "My cat is named Biscuit"
    top = found.memories[0]
    assert top.author == "user" and top.content.role == "user"
    assert top.custom_metadata["session_id"] == "s1" and top.custom_metadata["event_id"] == s.events[0].id
    assert top.timestamp and top.timestamp.startswith("2023-11-1")
    assert "Bob owns a parrot" not in texts(await mem.search_memory(app_name="app", user_id="ann", query="parrot"))
    assert texts(await mem.search_memory(app_name="other", user_id="ann", query="Biscuit")) == []
    assert (await mem.search_memory(app_name="app", user_id="ann", query="  ")).memories == []
    await mem.close()


async def test_adding_a_session_again_updates_in_place(server):
    mem = make(server)
    events = [event("i1", "user", "The deploy window is Friday noon", 10.0)]
    await mem.add_session_to_memory(session("s1", events))
    events.append(event("i2", "user", "Rollbacks need two approvals", 11.0))
    await mem.add_session_to_memory(session("s1", events))
    found = texts(await mem.search_memory(app_name="app", user_id="ann", query="deploy window Friday noon"))
    assert found.count("The deploy window is Friday noon") == 1
    assert "Rollbacks need two approvals" in found
    assert await mem.clear(app_name="app", user_id="ann") == 2


async def test_rewound_events_are_removed_and_thoughts_skipped(server):
    mem = make(server)
    events = [
        event("i1", "user", "Keep the blue theme", 1.0),
        event("i2", "user", "Switch to the orange theme", 2.0),
        event("i2", "agent", "private reasoning about orange", 2.5, thought=True),
        event("i2", "agent", None, 2.6),
    ]
    await mem.add_session_to_memory(session("s1", events))
    assert "Switch to the orange theme" in texts(await mem.search_memory(app_name="app", user_id="ann", query="orange theme"))

    events.append(event("i3", "user", None, 3.0, rewind="i2"))
    await mem.add_session_to_memory(session("s1", events))
    found = texts(await mem.search_memory(app_name="app", user_id="ann", query="orange theme"))
    assert found == ["Keep the blue theme"]


async def test_event_deltas_without_a_session(server):
    mem = make(server)
    await mem.add_events_to_memory(
        app_name="app", user_id="ann", events=[event("i1", "user", "Invoices go out on the first", 5.0)]
    )
    (entry,) = (await mem.search_memory(app_name="app", user_id="ann", query="invoices first")).memories
    assert entry.custom_metadata["session_id"] is None


async def test_explicit_memories_and_scoped_delete(server):
    mem = make(server)
    entry = MemoryEntry(
        id="pref-1",
        content=types.Content(role="user", parts=[types.Part(text="Prefers aisle seats on flights")]),
        author="user",
        timestamp="2026-01-02T03:04:05",
        custom_metadata={"source": "profile"},
    )
    await mem.add_memory(app_name="app", user_id="ann", memories=[entry])
    (hit,) = (await mem.search_memory(app_name="app", user_id="ann", query="aisle seats flights")).memories
    assert hit.timestamp == "2026-01-02T03:04:05" and hit.custom_metadata["source"] == "profile"

    await mem.delete_memory(app_name="app", user_id="bob", memory_id=hit.id)
    assert len((await mem.search_memory(app_name="app", user_id="ann", query="aisle seats")).memories) == 1
    await mem.delete_memory(app_name="app", user_id="ann", memory_id=hit.id)
    assert (await mem.search_memory(app_name="app", user_id="ann", query="aisle seats")).memories == []

    with pytest.raises(ValueError):
        await mem.add_memory(app_name="app", user_id="ann", memories=[MemoryEntry(content=types.Content(parts=[]))])
