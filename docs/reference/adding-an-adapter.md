# Add an adapter

An adapter puts WARM behind an interface that an agent framework already defines: a vector store, a
checkpointer, a memory service. This page lists the files one needs and the checks it must pass.
[Integrations](../integrations.md) lists the adapters that exist.

## Before you write code

1. Open an issue that names the framework, its version and the exact class or protocol you will
   implement. Link its source. That is where scope gets agreed.
2. Check that the framework has a public extension point. An adapter that patches private code
   breaks on the next release and is not accepted.
3. Look for a conformance suite. LangChain, LangGraph and Mastra publish tests for their storage
   interfaces; an adapter for such a framework must run them.

Python adapters are extras of `warm-integrations`. JavaScript adapters are subpaths of
`warm-memory`. Neither needs a new package, and you never bump a version or publish: a
maintainer does both.

## Python

Copy the adapter closest to yours. `strands` is a small memory store, `agno` a vector database and
`langgraph` a checkpointer.

| File, under `integrations/python/` | What to add |
|---|---|
| `src/writerslogic_warm_integrations/<name>/` | The adapter; `__init__.py` exports its public classes |
| `tests/<name>/` | Its tests. Add a suffix such as `<name>_adapter` if the directory would shadow the framework's module |
| `examples/<name>_memory.py` | A program that runs without an API key |
| `pyproject.toml` | An extra with the lowest version you tested, and its name in `conflicts` |
| `run-matrix.sh` | A row: name, extra, dependency groups, test path |
| `README.md` | A row in the adapter table |

Build on `writerslogic_warm_integrations.core`, not on HTTP calls. `WarmBackend` and
`AsyncWarmBackend` have `remember`, `recall`, `get`, `list`, `forget` and `forget_where`, and work the
same against `warm-server` and a store in this process:

```python
from writerslogic_warm_integrations.core import HashingEmbedder, Record, WarmBackend

with WarmBackend(url="file:./warm-data", input_dim=64, embedder=HashingEmbedder(64)) as warm:
    warm.remember([Record(id="a", text="Ada wrote the first program", metadata={"user": "ada"})])
    print(warm.recall("first program", k=3, filter={"user": "ada"}))
```

Take a `WarmConfig` or its keyword arguments, so that every adapter is configured the same way.
Pass the framework's filters to `filter`; the backend applies the parts that the engine cannot.

Tests take the `server` fixture from `tests/conftest.py`, which runs each test against both backends.
Run one adapter in process, which needs no Rust toolchain:

```sh
WARM_ENGINE_WHEEL="warm-python>=0.9.0" integrations/python/run-matrix.sh <name>
```

To run it against a server as well, build one and add
`WARM_SERVER_BIN=$PWD/target/release/warm-server`:

```sh
cargo build --release --features server --bin warm-server
```

## JavaScript and TypeScript

Copy `integrations/js/packages/langgraph` for storage or `integrations/js/packages/vercel-ai` for tools.

| File | What to add |
|---|---|
| `integrations/js/packages/<name>/` | `package.json` (`private`), `tsup.config.ts`, `tsconfig.json`, `src/`, `test/`, `examples/`, `README.md`, `LICENSE` |
| `package.json` | A `./<name>` entry in `exports`, and the framework in `peerDependencies` and, as optional, in `peerDependenciesMeta` |
| `.github/workflows/npm-packages.yml` | The name in both adapter loops, and the tested framework version in the install line |
| `npm/README.md` | A row in the adapter table |
| `package-lock.json`, `integrations/js/package-lock.json` | Regenerate both with `npm install --package-lock-only --ignore-scripts` |

Two layers to build on:

- `warm-memory/core` has `WarmStore`: text records with search, filters and embedders. Use it for
  vector stores and memory tools.
- `integrations/js/shared/rows.ts` has `Rows`: records addressed by key, scans by prefix, and values of any size, in
  atomic batches. Use it for checkpointers, threads and other storage that is looked up by key.

List the framework and `warm-memory` as `external` in `tsup.config.ts`, so that the package does not
bundle them. Then, from the repository root:

```sh
npm ci --omit=optional && npm run build        # the native engine, once
npm ci --ignore-scripts --prefix integrations/js
npm run build --prefix integrations/js
npm test --prefix integrations/js -w packages/<name>
```

## Both languages

Also add a row to [integrations](../integrations.md) with the version you tested, and an entry under
`## [Unreleased]` in `CHANGELOG.md`.

A maintainer adds the new extra to the release and server test matrices if you leave them out:
`.github/workflows/adapters-py-release.yml` and the `run-matrix.sh` line in `.github/workflows/ci.yml`.

### What the tests must show

- **Two users stay apart.** Whatever the framework calls a user, thread or namespace, one never reads
  or deletes another's data, including when one name is a prefix of the other.
- **Data survives a restart.** Close the store, open it again and read everything back.
- **Deleting deletes.** A deleted record is gone from get, list and search.
- **Writing the same id twice** leaves one record, with the newer content.
- **Large values work or fail clearly.** One record holds at most 4,096 words, 64 KiB of text and
  64 KiB of metadata. Split larger values, or raise an error. Never cut them silently.
- **A model runs offline.** Use the framework's fake model or a scripted one. Tests make no network or
  paid calls.

### Unsupported features

Raise the framework's own "not implemented" error and name the gap in the README. Do not return
an empty result for something the adapter cannot do.

## Review

Fill in the pull request template and [sign off](https://github.com/writerslogic/warm/blob/main/CONTRIBUTING.md#sign-off-your-commits-dco)
each commit. CI runs every adapter, so a green run is the acceptance check. If you want early
feedback, open a draft with one working test.
