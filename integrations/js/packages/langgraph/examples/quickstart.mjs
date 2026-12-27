// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
//
// A graph that counts its runs. Needs no API key: node quickstart.mjs
import { Annotation, END, START, StateGraph } from '@langchain/langgraph'
import { WarmSaver, WarmStore } from 'warm-memory/langgraph'

const store = new WarmStore({ path: process.env.WARM_PATH ?? './checkpoints', collection: 'my-graph' })
const State = Annotation.Root({ count: Annotation({ reducer: (a, b) => a + b, default: () => 0 }) })
const graph = new StateGraph(State)
  .addNode('step', () => ({ count: 1 }))
  .addEdge(START, 'step')
  .addEdge('step', END)
  .compile({ checkpointer: new WarmSaver({ store }) })

const config = { configurable: { thread_id: 'ann' } }
console.log(await graph.invoke({}, config)) // one higher on each run
await store.close()
