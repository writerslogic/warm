# WARM memory for OpenClaw

A memory plugin for [OpenClaw](https://github.com/openclaw/openclaw), built and maintained by the authors of [WARM](https://github.com/writerslogic/warm). It gives an agent tools to store, recall and forget, and adds relevant memories to each turn.

- **Local.** The WARM engine is a native Node.js module that runs inside OpenClaw. There is no server, account or API key.
- **Encrypted.** Each agent has its own AES-256-GCM encrypted store. Its key is kept in a separate directory.
- **Forgetting erases.** `memory_forget` removes a memory and the versions it replaced, then rewrites the store files before it returns.

## Install

Needs OpenClaw 2026.12.21 or later.

```bash
openclaw plugins install npm:warm-memory
```

The plugin is part of the `warm-memory` package. In OpenClaw its id is `memory-warm`.

OpenClaw asks you to approve the plugin's tools and its read access to conversations. Automatic recall needs that access to see the prompt. Installing selects the plugin for the memory slot, so it replaces the memory plugin you use now. It does not import or delete that plugin's data.

## Tools

| Tool | What it does |
|---|---|
| `memory_store` | Saves a statement of up to 8,000 characters |
| `memory_recall` | Searches memories and returns their ids |
| `memory_forget` | Permanently erases one memory by id |

## Settings

Under `plugins.entries.memory-warm.config`. Restart the Gateway after a change.

| Setting | Default | Meaning |
|---|---|---|
| `path` | `memory/warm` in the state directory | Where stores and keys are kept |
| `autoRecall` | `true` | Add relevant memories to each turn |
| `maxRecallResults` | `5` | Memories added per turn, 1 to 20 |
| `embedding` | none | Also search by meaning, with an embedding provider you have set up in OpenClaw |

Without `embedding`, search is by keyword and nothing leaves the machine. With it, memory text and prompts go to the provider you name:

```json5
{
  plugins: { entries: { "memory-warm": { config: {
    embedding: { provider: "openai", model: "text-embedding-3-small", dimensions: 1536, minSimilarity: 0.4 },
  } } } },
}
```

A store keeps the embedding settings it was created with. To change them, set a new `path`.

## Limits

- The plugin does not capture conversations by itself. The agent decides what to save, or you ask it to.
- Memories are separate for each agent, not for each person who talks to it.
- Encryption protects a copy of `stores/` on its own, not a machine where someone can also read `keys/`. Back up both.
- Forgetting cannot reach backups, file system snapshots or OpenClaw's own session transcripts.

## Develop

`npm run build` in `integrations/js` builds the plugin into `warm-memory`. The tests need OpenClaw and TypeScript installed next to a built copy of this folder; `.github/workflows/agent-plugins.yml` shows the steps.

ClawHub lists the plugin as `openclaw-warm`, a small package that installs `warm-memory` from npm. After a `warm-memory` release, a maintainer builds `integrations/js`, runs `node scripts/pack-clawhub.mjs <new directory>` and publishes that directory with `clawhub package publish`.
