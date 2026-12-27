// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
// node examples/storage.mjs  (offline: no model is called; run it twice to see the thread continue)
import { WarmStorage } from '../dist/index.mjs'

const storage = new WarmStorage({ id: 'warm', path: process.env.WARM_PATH ?? './memory/storage' })
const memory = await storage.getStore('memory')
const now = new Date()
if (!(await memory.getThreadById({ threadId: 'chat' }))) {
  await memory.saveThread({ thread: { id: 'chat', resourceId: 'ann', title: 'Chat', createdAt: now, updatedAt: now } })
}
await memory.saveMessages({
  messages: [{
    id: crypto.randomUUID(), threadId: 'chat', resourceId: 'ann', role: 'user', createdAt: now,
    content: { format: 2, parts: [{ type: 'text', text: `Hello at ${now.toISOString()}` }] },
  }],
})
const { messages, total } = await memory.listMessages({ threadId: 'chat', perPage: 5, orderBy: { field: 'createdAt', direction: 'DESC' } })
console.log(total, messages.map((m) => m.content.parts[0].text))
await storage.close()
