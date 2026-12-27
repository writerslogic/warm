# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import asyncio

import pytest

pytest.importorskip("strands.memory")

from strands import Agent  # noqa: E402
from strands.memory import AddMessagesContext, MemoryManager  # noqa: E402
from strands.models import Model  # noqa: E402

from writerslogic_warm_integrations.core import HashingEmbedder, WarmConfig  # noqa: E402
from writerslogic_warm_integrations.strands import WarmMemoryStore  # noqa: E402

DIM = 64


def make(server, tenant=None, **kw):
    warm = WarmConfig(url=server.url, tenant_id=tenant or server.tenant(), input_dim=DIM, embedder=HashingEmbedder(DIM))
    return WarmMemoryStore(warm=warm, **kw)


def message(role, text):
    return {"role": role, "content": [{"text": text}]}


class Scripted(Model):
    """Replies with fixed text and keeps what it was sent."""

    def __init__(self):
        self.seen = []

    def update_config(self, **_):
        pass

    def get_config(self):
        return {}

    async def structured_output(self, *_, **__):
        raise NotImplementedError
        yield

    async def stream(self, messages, *_, **__):
        self.seen.append(str(messages))
        yield {"messageStart": {"role": "assistant"}}
        yield {"contentBlockStart": {"start": {}}}
        yield {"contentBlockDelta": {"delta": {"text": "noted"}}}
        yield {"contentBlockStop": {}}
        yield {"messageStop": {"stopReason": "end_turn"}}


async def test_search_returns_metadata_and_respects_the_limit(server):
    store = make(server)
    await store.add("Ann books aisle seats", {"source": "chat"})
    await store.add("Ann has a cat called Biscuit")
    (entry,) = await store.search("aisle seats", {"max_search_results": 1})
    assert entry.content == "Ann books aisle seats"
    assert entry.metadata["source"] == "chat" and entry.metadata["score"] > 0
    assert len(await store.search("Ann")) == 2
    assert await store.search("  ") == []


async def test_scopes_share_a_store_but_not_memories(server):
    tenant = server.tenant()
    ann, bob = make(server, tenant, scope="ann"), make(server, tenant, scope="bob")
    await ann.add("likes aisle seats")
    await bob.add("likes aisle seats")
    (entry,) = await ann.search("aisle seats")
    assert await bob.forget([entry.metadata["id"]]) == 0
    assert await bob.clear() == 1
    assert len(await ann.search("aisle seats")) == 1
    assert await ann.forget([entry.metadata["id"], "absent"]) == 1
    assert await ann.search("aisle seats") == []


async def test_repeats_and_retries_do_not_duplicate(server):
    store = make(server)
    assert await store.add("same fact") == await store.add("same fact")
    batch = [message("user", "ok"), message("assistant", "ok"), message("user", "ok")]
    context = AddMessagesContext(sequence_numbers=[0, 1, 2])
    first = await store.add_messages(batch, context)
    assert first == await store.add_messages(batch, context) and len(set(first)) == 3
    assert await store.clear() == 4


async def test_messages_keep_their_role_and_skip_tool_blocks(server):
    store = make(server)
    tool = {"role": "assistant", "content": [{"toolUse": {"toolUseId": "1", "name": "t", "input": {}}}]}
    assert len(await store.add_messages([message("user", "aisle seats please"), tool])) == 1
    (entry,) = await store.search("aisle seats")
    assert entry.metadata["role"] == "user"


@pytest.mark.parametrize("words", [3999, 4000, 4001])
async def test_long_content_is_split_at_the_record_limit(server, words):
    store = make(server)
    assert len(await store.add("w " * words)) == (1 if words <= 4000 else 2)
    assert len(await store.add("é" * 16_001)) == 2


async def test_a_read_only_store_refuses_writes(server):
    store = make(server, writable=False)
    for write in (store.add("x"), store.add_messages([message("user", "x")]), store.forget(["x"]), store.clear()):
        with pytest.raises(PermissionError):
            await write


def test_an_agent_saves_a_conversation_and_recalls_it_in_the_next(server):
    """Two synchronous agents, so two event loops, over one store."""
    store = make(server, extraction=True)
    manager = MemoryManager(stores=[store])
    first = Agent(model=Scripted(), memory_manager=manager, callback_handler=None)
    first("My cat is called Biscuit")
    asyncio.run(manager.flush())
    model = Scripted()
    Agent(model=model, memory_manager=MemoryManager(stores=[store]), callback_handler=None)("What is my cat called?")
    assert "Biscuit" in model.seen[0]
