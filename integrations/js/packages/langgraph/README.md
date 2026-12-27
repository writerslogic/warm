# warm-memory/langgraph

A LangGraph.js checkpointer on the WARM native engine, in process: graphs keep their state between runs, resume after an interrupt, and can go back to an earlier step.

## Install

```sh
npm install warm-memory @langchain/langgraph @langchain/core
```

This adapter ships inside `warm-memory` (after 0.8.2) as the subpath `warm-memory/langgraph`; the framework is an optional peer you install yourself. From source: [JS core](../core/README.md#install).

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
- For long-term memory that a graph searches, use [`warm-memory/langchain`](../langchain/README.md).

## Compatibility

`@langchain/langgraph-checkpoint` >=1.2.3 <2 (tested 1.2.3 with `@langchain/langgraph` 1.8.2), Node 20+. Passes `@langchain/langgraph-checkpoint-validation` 1.2.1.

## Reference

[Integrations](https://github.com/writerslogic/warm/blob/main/docs/integrations.md)
