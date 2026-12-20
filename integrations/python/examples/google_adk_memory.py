# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Google ADK memory service backed by WARM.

    WARM_API_KEY=demo warm-server --input-dim 64 --dim 1024
    WARM_URL=http://127.0.0.1:8080 WARM_API_KEY=demo python google_adk_memory.py

Offline: no model is called, and HashingEmbedder stands in for the encoder. In an app, pass the
service to `Runner(memory_service=...)` and give the agent the `load_memory` or `preload_memory` tool.
"""

import asyncio
import os

from google.adk.events import Event
from google.adk.sessions import InMemorySessionService
from google.genai import types

from writerslogic_warm_integrations.core import HashingEmbedder, WarmConfig
from writerslogic_warm_integrations.google_adk import WarmMemoryService


async def main() -> None:
    warm = WarmConfig(
        url=os.environ.get("WARM_URL", "http://127.0.0.1:8080"),
        api_key=os.environ.get("WARM_API_KEY"),
        tenant_id="adk_demo",
        embedder=HashingEmbedder(64),
    )
    memory = WarmMemoryService(warm=warm, k=3)
    await memory.clear(app_name="travel", user_id="ann")

    sessions = InMemorySessionService()
    session = await sessions.create_session(app_name="travel", user_id="ann")
    for author, text in [("user", "I always book aisle seats"), ("agent", "Noted: aisle seats from now on")]:
        role = "user" if author == "user" else "model"
        content = types.Content(role=role, parts=[types.Part(text=text)])
        await sessions.append_event(session, Event(invocation_id="i1", author=author, content=content))

    await memory.add_session_to_memory(await sessions.get_session(app_name="travel", user_id="ann", session_id=session.id))
    found = await memory.search_memory(app_name="travel", user_id="ann", query="which seats does ann book")
    for entry in found.memories:
        print(entry.author, entry.content.parts[0].text)
    await memory.close()


asyncio.run(main())
