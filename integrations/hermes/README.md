# WARM memory for Hermes Agent

A memory provider for [Hermes Agent](https://github.com/NousResearch/hermes-agent), built and maintained by the authors of [WARM](https://github.com/writerslogic/warm). It recalls relevant memories before a turn and stores the exchange afterwards.

- **Local.** The WARM engine and its embedding model install as Python packages and run inside Hermes. There is no server, account or API key, and the plugin makes no network calls.
- **Encrypted.** Each store is AES-256-GCM encrypted. Its key is kept in a separate directory.
- **Forgetting erases.** `warm_forget` removes a memory, the versions it replaced and the rest of its exchange, then rewrites the store files before it returns.
- **Safe to share.** Several agents, terminals and the gateway can use one profile at the same time.

## Install

Needs Hermes Agent 1.1.0 or later, on Linux, macOS or Windows (x86-64). The download is about 37 MB, most of it the embedding model.

```bash
hermes plugins install writerslogic/warm/integrations/hermes
hermes plugins enable warm-memory
hermes config set memory.provider warm-memory
```

`hermes memory setup` changes the settings below.

## Tools

| Tool | What it does |
|---|---|
| `warm_remember` | Saves a statement. `replaces` takes the ids of memories it makes out of date |
| `warm_recall` | Searches notes and past conversations by meaning and by keyword, and returns ids |
| `warm_forget` | Permanently erases memories by id |

## Settings

Stored in `$HERMES_HOME/warm-memory/config.json`.

| Setting | Default | Meaning |
|---|---|---|
| `auto_recall` | `true` | Add relevant memories to each turn |
| `auto_capture` | `true` | Store each exchange |
| `max_recall_results` | `5` | Memories added per turn, 1 to 20 |
| `min_similarity` | `0.6` | Cosine similarity a memory needs to be added to a turn. `warm_recall` ignores it |
| `gateway_scope` | `person` | On messaging platforms, each person's direct chat and each group chat has its own store. `shared` uses one store for everyone |

## What is stored, and where

Everything is under `$HERMES_HOME/warm-memory`: encrypted stores in `stores/`, their keys in `keys/`. Back up both; a store cannot be opened without its key. Encryption protects a copy of `stores/` on its own. It does not protect against someone who can read your whole Hermes home.

Exchanges are stored after Hermes has redacted the secrets it recognizes. Up to 40,000 characters of each side are kept. Greetings and one-word replies are skipped, and subagents and scheduled runs can recall but do not write. Entries in Hermes's own `MEMORY.md` and `USER.md` are not copied, because Hermes already puts them in every prompt.

Forgetting erases the memory from the current store files. It cannot reach backups, file system snapshots, or the transcript Hermes keeps in its own session database.

## Limits

- A write opens the store, commits and closes it. That takes about 0.1 seconds with 1,000 memories and 0.6 seconds with 20,000, on the worker thread Hermes uses for memory. Erasing took 0.3 and 1.7 seconds.
- The bundled embedding model is English.

## Test

```bash
python -m pytest integrations/hermes/tests   # in an environment with Hermes Agent and this plugin's dependencies
```
