const assert = require('node:assert/strict')
const { test } = require('node:test')
const { mkdtempSync, rmSync } = require('node:fs')
const { tmpdir } = require('node:os')
const { join } = require('node:path')
const { WarmMemorySystem } = require('../../index.js')

test('historical documents and intervals are independent of the live revision', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'warm-history-'))
  try {
    const warm = new WarmMemorySystem(256, directory)
    await warm.memorizeDocument({ id: 'scene', version: 'v1', text: 'café🙂 evidence' })
    const { bounds: { latest: from } } = await warm.queryHistory({ kind: 'bounds' })
    await warm.memorizeDocument({ id: 'scene', version: 'v2', text: 'correction' })
    const current = await warm.readDocumentChunk('scene')
    assert.equal(current.document.version, 'v2')
    assert.equal(current.revision, warm.revision())
    assert.equal(current.text, 'correction')
    assert.equal(current.endByte - current.startByte, Buffer.byteLength(current.text))
    for (const index of [-1, 1.5, 2 ** 32]) {
      await assert.rejects(warm.readDocumentChunk('scene', index), /chunk index/)
    }
    assert.equal(await warm.readDocumentChunk('scene', 1), null)
    const { bounds: { latest: to } } = await warm.queryHistory({ kind: 'bounds' })
    const at = { position: from }
    const { document } = await warm.queryHistory({ kind: 'document', id: 'scene', at })
    assert.equal(document.version, 'v1')
    assert.equal(document.text, 'café🙂 evidence')
    assert.deepEqual(
      (await warm.queryHistory({ kind: 'revisions', from, to })).revisions.map(r => r.version),
      ['v1', 'v2'],
    )
    await assert.rejects(warm.queryHistory({ kind: 'bounds' }, 1.5), /\[invalid_request\]/)
    await assert.rejects(warm.queryHistory({ kind: 'document', id: 'scene', at: { position: {
      ...from, generation: 'invalid-generation',
    } } }), /\[history_unavailable\]/)
    await warm.deleteDocument('scene')
    assert.equal(await warm.readDocumentChunk('scene', 0), null)
    warm.close()
  } finally {
    rmSync(directory, { recursive: true, force: true })
  }
})
