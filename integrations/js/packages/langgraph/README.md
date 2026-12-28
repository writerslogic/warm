# warm-memory/langgraph

LangGraph.js persistence on the WARM native engine, in process. `WarmSaver` is a checkpointer: graphs keep their state between runs, resume after an interrupt, and can go back to an earlier step. `WarmLangGraphStore` is long-term memory that every thread can search.

## Install

```sh
npm install warm-memory @langchain/langgraph @langchain/core
```

This adapter ships inside `warm-memory` (0.9.0 and later) as the subpath `warm-memory/langgraph`; the framework is an optional peer you install yourself. From source: [JS core](../core/README.md#install).

## Quickstart

```js
import { Annotation, END, START, StateGraph } from '@langchain/langgraph'
import { WarmSaver, WarmStore } from 'warm-memory/langgraph'

const store = new WarmStore({ path: './checkpoints', collection: 'my-graph' })
const State = Annotation.Root({ count: Annotation({ reducer: (a, b) => a + b, default: () => 0 }) })
const graph = new StateGraph(State)
  .addNode('step', () => ({ count: 1 }))
  .addEdge(START, 'step')
  .addEdge('step', END)
  .compile({ checkpointer: new WarmSaver({ store }) })

const config = { configurable: { thread_id: 'ann' } }
console.log(await graph.invoke({}, config)) // one higher on each run
await store.close()
```

The same program, runnable: `examples/quickstart.mjs`.

## Behaviour

- `collection` separates the threads of different graphs in one store.
- The newest checkpoint of a thread is found with one ordered lookup, whatever the size of the store.
- State of any size is accepted. A channel that did not change since the parent checkpoint is not stored again.
- `deleteThread` removes a thread's checkpoints, writes and data. The bytes leave the files at the next compaction.
- A store takes one process at a time.

## Long-term memory

```js
import { WarmLangGraphStore } from 'warm-memory/langgraph'

const memories = new WarmLangGraphStore({ store, fields: ['text'] })
await memories.put(['ann', 'memories'], 'seat', { text: 'Always books aisle seats' })
console.log(await memories.search(['ann'], { query: 'which seat does Ann like' }))
```

Compile a graph with `{ checkpointer, store: memories }` and its nodes find it as `config.store`. It can share a `WarmStore` with the checkpointer.

- Searches rank by words and by the embeddings of the `WarmStore`'s embedder together. The default embedder works offline and matches words, not meaning; pass a real one for semantic search. `score` orders the results and is not a cosine similarity.
- `fields` names the text to search, `['$']` (the whole value) by default. `put(namespace, key, value, false)` stores an item that searches with a query leave out.
- Filters take equality, nested values and `$eq`, `$ne`, `$gt`, `$gte`, `$lt`, `$lte`, `$in`, `$nin`.
- `offset + limit` of a search with a query is at most 1,000. A search without one lists items in a fixed order that is not the order they were added in.

## Compatibility

`@langchain/langgraph-checkpoint` >=1.2.3 <2 (tested 1.2.3 with `@langchain/langgraph` 1.8.2), Node 20+. Passes `@langchain/langgraph-checkpoint-validation` 1.2.1.

## Reference

[Integrations](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
