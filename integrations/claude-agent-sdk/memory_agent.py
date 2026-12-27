# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""A Claude agent that remembers its user between runs, with WARM as the memory.

    pip install claude-agent-sdk uv
    python memory_agent.py "I always book aisle seats"
    python memory_agent.py "Which seat should you book for me?"

Each run is a paid Claude call. Memories stay on this machine, in ~/.warm-agent.
"""

import asyncio
import sys
from pathlib import Path

from claude_agent_sdk import AssistantMessage, ClaudeAgentOptions, TextBlock, query


def options(user: str, data_dir: Path) -> ClaudeAgentOptions:
    """Agent options whose only tools are the memory of `user`: 1 to 64 characters of a-z, 0-9, _ and -."""
    return ClaudeAgentOptions(
        system_prompt=(
            "Before answering, call recall for what you know about the user. "
            "When they state a lasting fact or preference, store it with remember."
        ),
        tools=[],
        mcp_servers={
            "warm": {
                "command": "uvx",
                "args": ["warm-mcp", "--data-dir", str(data_dir), "--namespace", user, "--tools", "remember,recall,forget"],
            }
        },
        allowed_tools=["mcp__warm__*"],
        strict_mcp_config=True,
        setting_sources=[],
        env={"CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1"},
    )


async def main(prompt: str) -> None:
    async for message in query(prompt=prompt, options=options("ann", Path.home() / ".warm-agent")):
        if isinstance(message, AssistantMessage):
            for block in message.content:
                if isinstance(block, TextBlock):
                    print(block.text)


if __name__ == "__main__":
    asyncio.run(main(sys.argv[1]))
