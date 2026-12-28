# warm-memory/mastra

Mastra Memory on the WARM native engine, in process: `WarmStorage` keeps threads, messages and working memory; `WarmVector` is the `MastraVector` for semantic recall and RAG tools.

## Install

```sh
npm install warm-memory @mastra/core
```

This adapter ships inside `warm-memory` (0.8.0 and later) as the subpath `warm-memory/mastra` (`WarmStorage` from 0.9.0); the framework is an optional peer you install yourself. From source: [JS core](../core/README.md#install).

## Quickstart

```js
import { Memory } from '@mastra/memory'
import { WarmStorage } from 'warm-memory/mastra'

const storage = new WarmStorage({ id: 'warm-storage', path: './memory/storage' })
const memory = new Memory({ storage, options: { lastMessages: 20 } })
```

Pass `memory` to an `Agent`; its conversations continue after a restart. Offline example: `examples/storage.mjs`.

```js
import { WarmVector } from 'warm-memory/mastra'

const vector = new WarmVector({ id: 'warm', dimension: 4, path: './memory' })
await vector.createIndex({ indexName: 'notes', dimension: 4 })
await vector.upsert({ indexName: 'notes', vectors: [[1, 0, 0, 0], [0, 1, 0, 0]], metadata: [{ text: 'cats', topic: 'pets' }, { text: 'rockets', topic: 'space' }], ids: ['cats', 'rockets'] })
console.log(await vector.query({ indexName: 'notes', queryVector: [1, 0, 0, 0], topK: 1, filter: { topic: 'pets' } }))
```

Use as `new Memory({ storage, vector, embedder, options: { semanticRecall: true } })`. Offline example: `examples/vector.mjs`.

## Conversation storage

- `new WarmStorage({ id, path, warmConfig })`. Give it a directory of its own, not the one of a `WarmVector`. A store takes one process at a time; `close()` releases it.
- Reading the newest messages costs the same however long the thread is. Counting a thread's messages (`total`, which Mastra Studio shows) reads the thread.
- Messages and working memory of any size are kept.
- It covers Mastra's `memory` domain only. Where workflow runs (including agents that wait for tool approval), scores or traces must be kept as well, combine it with another store:

  ```js
  new MastraCompositeStore({ id: 'app', default: otherStore, domains: { memory: await storage.getStore('memory') } })
  ```

- Observational memory and run fencing are supported. `prune()` is not: threads stay until you delete them, and a run fence takes one small record.
- Deleting a thread also deletes the observations made from it.

## Vector options

`new WarmVector(options)`:

| Name | Type | Default | Meaning |
|---|---|---|---|
| `id` | string | required | Vector store id |
| `dimension` | number | 1536 | Vector length of every index; fixed for the life of the store |
| `path` | string | current directory | Storage directory; always set it |
| `hypervectorDimensions` | number | 4096 | Engine hypervector size |
| `maxFetch`, `overfetch` | number | engine defaults | Per-query ceiling; candidate pool for client-side filters |
| `warmConfig` | object | none | Native config, e.g. encryption at rest |

Cosine metric only; sparse vectors are rejected.

## Compatibility

`@mastra/core` >=1.78.0 <2 (tested 1.78.0, `@mastra/memory` 1.38.0), `warm-memory` >=0.8.0 (0.9.0 for `WarmStorage`), Node 20+ (tested 26.8). `WarmStorage` passes the memory storage and run fencing tests of Mastra's repository at 1.78.0, except the three for `prune()`.

## Reference

[Mastra](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
