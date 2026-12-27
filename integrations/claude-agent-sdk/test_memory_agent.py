# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Starts the example's agent and checks its memory tools. Sends no prompt, so it needs no API key."""

import asyncio

from claude_agent_sdk import ClaudeSDKClient
from memory_agent import options


def test_the_agent_gets_only_the_memory_tools(tmp_path, monkeypatch):
    monkeypatch.setenv("CLAUDE_CONFIG_DIR", str(tmp_path / "claude"))

    async def connect():
        async with ClaudeSDKClient(options("ann", tmp_path / "data")) as client:
            for _ in range(120):
                servers = (await client.get_mcp_status())["mcpServers"]
                if servers and servers[0]["status"] != "pending":
                    break
                await asyncio.sleep(0.5)
            return servers

    (server,) = asyncio.run(connect())
    assert server["status"] == "connected", server
    assert {tool["name"] for tool in server["tools"]} == {"remember", "recall", "forget"}
