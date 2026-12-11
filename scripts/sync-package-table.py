#!/usr/bin/env python3
"""Write the shared WARM package table into every published package README.

Run `python3 scripts/sync-package-table.py` to update, `--check` to fail on drift.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
START, END = "<!-- warm-packages:start -->", "<!-- warm-packages:end -->"

# (key, registry, name, link, purpose)
PACKAGES = [
    ("warm-memory", "npm", "warm-memory", "https://www.npmjs.com/package/warm-memory",
     "Native engine for Node.js: local document search and vector-symbolic memory, in process"),
    ("warm-sdk-npm", "npm", "warm-sdk", "https://www.npmjs.com/package/warm-sdk",
     "HTTP client for a running WARM service"),
    ("warm-mcp-npm", "npm", "warm-mcp", "https://www.npmjs.com/package/warm-mcp",
     "MCP server launcher: persistent local memory for MCP clients"),
    ("warm-core", "npm", "@writerslogic/warm-core", "https://www.npmjs.com/package/@writerslogic/warm-core",
     "Record API (`remember`, `recall`, `get`, `list`, `forget`) over `warm-memory`, shared by the JS adapters"),
    ("warm-langchain", "npm", "@writerslogic/warm-langchain", "https://www.npmjs.com/package/@writerslogic/warm-langchain",
     "LangChain.js adapter"),
    ("warm-llamaindex", "npm", "@writerslogic/warm-llamaindex", "https://www.npmjs.com/package/@writerslogic/warm-llamaindex",
     "LlamaIndex.TS adapter"),
    ("warm-mastra", "npm", "@writerslogic/warm-mastra", "https://www.npmjs.com/package/@writerslogic/warm-mastra",
     "Mastra adapter"),
    ("warm-openai-agents", "npm", "@writerslogic/warm-openai-agents", "https://www.npmjs.com/package/@writerslogic/warm-openai-agents",
     "OpenAI Agents SDK adapter"),
    ("warm-vercel-ai", "npm", "@writerslogic/warm-vercel-ai", "https://www.npmjs.com/package/@writerslogic/warm-vercel-ai",
     "Vercel AI SDK adapter"),
    ("warm-claude-tool-npm", "npm", "@writerslogic/warm-claude-tool", "https://www.npmjs.com/package/@writerslogic/warm-claude-tool",
     "Backend for Anthropic's client-side memory tool (`memory_20250818`)"),
    ("warm-python", "PyPI", "warm-python", "https://pypi.org/project/warm-python/",
     "Native Python bindings: vector search and vector-symbolic algebra"),
    ("warm-models", "PyPI", "warm-models", "https://pypi.org/project/warm-models/",
     "Offline embedding model pack for `warm-python`"),
    ("warm-sdk-pypi", "PyPI", "warm-sdk", "https://pypi.org/project/warm-sdk/",
     "HTTP client and agent-framework adapters for a running WARM service"),
    ("warm-integrations", "PyPI", "warm-integrations", "https://pypi.org/project/warm-integrations/",
     "Agent and RAG framework adapters for Python"),
    ("warm-mcp-pypi", "PyPI", "warm-mcp", "https://pypi.org/project/warm-mcp/",
     "MCP server launcher for Python environments"),
    ("warm-claude-tool-pypi", "PyPI", "warm-claude-tool", "https://pypi.org/project/warm-claude-tool/",
     "Backend for Anthropic's client-side memory tool (`memory_20250818`)"),
    ("warm-rust", "crates.io", "warm-rust", "https://crates.io/crates/warm-rust",
     "The Rust engine and library"),
]

NOTES = (
    "The PyPI project `warm-memory` is an unrelated third-party package. "
    "WARM's Node.js engine is the npm package `warm-memory`; its Python binding is `warm-python`.\n\n"
    "Renamed, deprecated and no longer released: `writerslogic-warm` (now `warm-memory`), and the unscoped npm "
    "`warm-core`, `warm-langchain`, `warm-llamaindex`, `warm-mastra`, `warm-openai-agents`, `warm-vercel-ai` "
    "and `warm-claude-tool` (now `@writerslogic/<name>`)."
)

# README path -> key of the package it is published as
READMES = {
    "README.md": "warm-memory",
    "bindings/js/warm-sdk/README.md": "warm-sdk-npm",
    "integrations/mcp/npm/README.md": "warm-mcp-npm",
    "integrations/js/packages/core/README.md": "warm-core",
    "integrations/js/packages/langchain/README.md": "warm-langchain",
    "integrations/js/packages/llamaindex/README.md": "warm-llamaindex",
    "integrations/js/packages/mastra/README.md": "warm-mastra",
    "integrations/js/packages/openai-agents/README.md": "warm-openai-agents",
    "integrations/js/packages/vercel-ai/README.md": "warm-vercel-ai",
    "integrations/claude-memory-tool/typescript/README.md": "warm-claude-tool-npm",
    "bindings/python/README.md": "warm-python",
    "bindings/embed-models/python/README.md": "warm-models",
    "bindings/python/warm-sdk/README.md": "warm-sdk-pypi",
    "integrations/python/README.md": "warm-integrations",
    "integrations/mcp/pypi/README.md": "warm-mcp-pypi",
    "integrations/claude-memory-tool/python/README.md": "warm-claude-tool-pypi",
}


def block(current: str) -> str:
    rows = ["| Registry | Package | Use it for |", "|---|---|---|"]
    for key, reg, name, link, purpose in PACKAGES:
        label = f"[`{name}`]({link})"
        if key == current:
            label = f"**{label}** (this package)"
        rows.append(f"| {reg} | {label} | {purpose} |")
    return f"{START}\n## WARM packages\n\n" + "\n".join(rows) + "\n\n" + NOTES + f"\n{END}\n"


def render(text: str, current: str) -> str:
    new = block(current)
    if START in text:
        return re.sub(re.escape(START) + r".*?" + re.escape(END) + r"\n", lambda _: new, text, count=1, flags=re.S)
    m = re.search(r"^## ", text, re.M)
    if not m:
        return text.rstrip("\n") + "\n\n" + new
    return text[: m.start()] + new + "\n" + text[m.start():]


def main() -> int:
    check = "--check" in sys.argv
    drift = []
    for rel, key in READMES.items():
        p = ROOT / rel
        old = p.read_text()
        new = render(old, key)
        if new != old:
            drift.append(rel)
            if not check:
                p.write_text(new)
    if drift:
        sys.stdout.write(("drift: " if check else "updated: ") + ", ".join(drift) + "\n")
    return 1 if check and drift else 0


if __name__ == "__main__":
    sys.exit(main())
