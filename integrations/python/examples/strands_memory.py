# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Strands Agents long-term memory backed by WARM.

    WARM_URL=file:./warm-data python strands_memory.py        # in process, needs warm-python
    WARM_URL=http://127.0.0.1:8080 python strands_memory.py   # a warm-server --input-dim 64

Offline: no model is called, and HashingEmbedder stands in for the encoder. In an app, pass the
manager to `Agent(memory_manager=...)`; the agent then recalls memories and gets a search tool.
"""

import asyncio
import os

from strands.memory import MemoryManager

from writerslogic_warm_integrations.core import HashingEmbedder, WarmConfig
from writerslogic_warm_integrations.strands import WarmMemoryStore


async def main() -> None:
    warm = WarmConfig(
        url=os.environ.get("WARM_URL", "http://127.0.0.1:8080"),
        api_key=os.environ.get("WARM_API_KEY"),
        tenant_id="strands_demo",
        embedder=HashingEmbedder(64),
    )
    store = WarmMemoryStore(scope="ann", warm=warm, extraction=True)
    await store.clear()
    manager = MemoryManager(stores=[store], add_tool_config=True)
    await manager.add("Ann always books aisle seats", {"metadata": {"topic": "travel"}})
    await manager.add("Ann has a cat called Biscuit")
    for entry in await manager.search("which seats does ann book", {"max_search_results": 1}):
        print(entry.store_name, entry.content, entry.metadata["topic"])
    store.close()


asyncio.run(main())
