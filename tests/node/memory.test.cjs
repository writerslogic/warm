// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
const assert = require('node:assert/strict')
const { test } = require('node:test')
const { mkdtempSync, rmSync } = require('node:fs')
const { tmpdir } = require('node:os')
const { join } = require('node:path')
const { spawnSync } = require('node:child_process')

function run(source, directory) {
  const result = spawnSync(process.execPath, ['-e', source, directory], { cwd: process.cwd(), encoding: 'utf8', timeout: 120000 })
  assert.equal(result.status, 0, result.stderr || result.stdout)
}

test('frozen native lifecycle matches the Rust and HTTP contract after each restart', () => {
  const directory = mkdtempSync(join(tmpdir(), 'warm-node-lifecycle-'))
  try {
    for (let phase = 0; phase < 3; phase++) {
      run(`
        const assert = require('node:assert/strict');
        const { WarmMemorySystem } = require('./index.js');
        const fixture = require('./tests/fixtures/native_memory_lifecycle_v1.json');
        (async () => {
          const warm = new WarmMemorySystem(4096, process.argv[1]);
          for (const [index, step] of fixture.phases[${phase}].entries()) {
            if (step.error) {
              await assert.rejects(warm.memoryCall(step.op, step.request), error => error.message.includes('[' + step.error + ']'));
              continue;
            }
            const result = await warm.memoryCall(step.op, step.request);
            for (const [pointer, expected] of Object.entries(step.expect)) {
              const actual = pointer.slice(1).split('/').reduce((value, key) => value?.[key.replace(/~1/g, '/').replace(/~0/g, '~')], result);
              assert.deepEqual(actual, expected, 'phase ${phase} step ' + index + ': ' + pointer);
            }
          }
          await warm.flush();
        })().catch(error => { console.error(error); process.exit(1); });
      `, directory)
    }
  } finally {
    rmSync(directory, { recursive: true, force: true })
  }
})

test('memory API keeps history, answers as-of queries, explains, forgets and survives a restart', () => {
  const directory = mkdtempSync(join(tmpdir(), 'warm-node-memory-'))
  try {
    run(`
      const assert = require('node:assert/strict');
      const { WarmMemorySystem } = require('./index.js');
      const { Memory, MemoryError } = require('./memory.js');
      (async () => {
        const warm = new WarmMemorySystem(4096, process.argv[1]);
        const memory = new Memory(warm, { supersession: 'latest-by-subject' });
        const day = n => new Date(Date.UTC(2025, 0, n));

        const paris = await memory.remember('Alice lives in Paris', { id: 'c1', subject: 'alice/city', validFrom: day(1), entities: ['Alice'] });
        assert.equal(paris.created, true);
        const berlin = await memory.remember({ id: 'c2', text: 'Alice lives in Berlin', subject: 'alice/city', validFrom: day(10) });
        assert.deepEqual(berlin.supersedes, ['c1']);
        assert.equal((await memory.remember('Alice lives in Paris', { id: 'c1', subject: 'alice/city', validFrom: day(1), entities: ['Alice'] })).created, false);

        assert.deepEqual((await memory.recall('where does Alice live')).map(r => r.id), ['c2']);
        assert.deepEqual((await memory.recall('where does Alice live', { asOf: day(5) })).map(r => r.id), ['c1']);
        const all = await memory.recall('Alice', { history: 'all' });
        assert.equal(all.length, 2);
        assert.equal(all.find(r => r.id === 'c1').status, 'superseded');
        assert.equal(all.find(r => r.id === 'c1').validFrom, day(1).getTime());

        const [top] = await memory.recall('Alice Berlin', { explain: true });
        assert.deepEqual(top.explanation.matchedTerms, ['alice', 'berlin']);
        assert.equal(top.explanation.chain[0].id, 'c1');
        assert.equal((await memory.explain('Alice Paris', 'c1', { asOf: day(5) })).status, 'current');

        assert.deepEqual((await memory.history('c2')).map(f => f.id), ['c1', 'c2']);
        assert.equal((await memory.get('c1')).supersededBy[0], 'c2');
        assert.equal(await memory.get('absent'), null);

        await assert.rejects(memory.remember('different', { id: 'c1' }), error => error instanceof MemoryError && error.code === 'conflict');
        await assert.rejects(memory.history('absent'), error => error.code === 'not_found');
        await assert.rejects(memory.recall('x', { k: 0 }), error => error.code === 'invalid_request');
        await assert.rejects(memory.recall('x', { nonsense: 1 }), error => error.code === 'invalid_request');
        await assert.rejects(memory.forget({}), TypeError);
        await assert.rejects(memory.remember('t', { validFrom: 'yesterday' }), TypeError);

        // Facts are documents: the low-level surface still sees them.
        assert.equal((await warm.searchDocuments('Berlin'))[0].documentId, 'c2');

        assert.deepEqual((await memory.forget({ entity: 'Alice' }, { dryRun: true })).forgotten, ['c1']);
        await warm.flush();
      })().catch(error => { console.error(error); process.exit(1); });
    `, directory)
    run(`
      const assert = require('node:assert/strict');
      const { WarmMemorySystem } = require('./index.js');
      const { Memory } = require('./memory.js');
      (async () => {
        const warm = new WarmMemorySystem(4096, process.argv[1]);
        const memory = new Memory(warm, { supersession: 'latest-by-subject' });
        assert.deepEqual((await memory.recall('Alice lives')).map(r => r.id), ['c2']);
        assert.equal((await memory.history('c1')).length, 2);
        assert.deepEqual((await memory.forget({ ids: ['c2'] }, { includeChain: true })).forgotten, ['c1', 'c2']);
        assert.deepEqual(await memory.recall('Alice', { history: 'all' }), []);
        assert.deepEqual((await memory.applyForgetting()).forgotten, []);
        assert.deepEqual((await memory.consolidate()).created, []);
        await warm.flush();
      })().catch(error => { console.error(error); process.exit(1); });
    `, directory)
  } finally {
    rmSync(directory, { recursive: true, force: true })
  }
})

test('shared memory negotiation and malformed-input contract', () => {
  const directory = mkdtempSync(join(tmpdir(), 'warm-node-contract-'))
  try {
    run(`
      const assert = require('node:assert/strict');
      const { WarmMemorySystem } = require('./index.js');
      const { Memory } = require('./memory.js');
      const fixture = require('./tests/fixtures/memory_contract_cases_v1.json');
      (async () => {
        const warm = new WarmMemorySystem(1024, process.argv[1]);
        const memory = new Memory(warm);
        assert.equal((await memory.capabilities()).profile, 'temporal-memory-v1');
        for (const step of fixture.cases) {
          if (step.error) {
            await assert.rejects(warm.memoryCall(step.op, step.request), error => error.message.includes('[' + step.error + ']'));
          } else {
            const result = await warm.memoryCall(step.op, step.request);
            for (const [pointer, expected] of Object.entries(step.expect)) {
              const actual = pointer.slice(1).split('/').reduce((value, key) => value?.[key], result);
              assert.deepEqual(actual, expected);
            }
          }
        }
      })().catch(error => { console.error(error); process.exit(1); });
    `, directory)
  } finally {
    rmSync(directory, { recursive: true, force: true })
  }
})

test('documented temporal workflow replaces after restart and purges the chain across a final restart', () => {
  const directory = mkdtempSync(join(tmpdir(), 'warm-node-temporal-workflow-'))
  const example = join(__dirname, '../../examples/temporal-memory.cjs')
  const originalId = 'alice-city-2020-01-01'
  const replacementId = 'alice-city-2025-01-01'
  const original = { id: originalId, text: 'Alice lives in Paris', status: 'current' }
  const replacement = { id: replacementId, text: 'Alice lives in Berlin', status: 'current' }
  function phase(name) {
    const result = spawnSync(process.execPath, [example, name, directory], {
      cwd: process.cwd(), encoding: 'utf8', timeout: 120000,
    })
    assert.equal(result.status, 0, result.stderr || result.stdout)
    const report = JSON.parse(result.stdout)
    assert.equal(report.phase, name)
    return report
  }
  try {
    const first = phase('remember')
    assert.equal(first.stored.created, true)
    assert.deepEqual(first.current, [original])

    const second = phase('replace')
    assert.equal(second.stored.created, true)
    assert.deepEqual(second.stored.supersedes, [originalId])
    assert.deepEqual(second.current, [replacement])
    assert.deepEqual(second.asOf, [original])
    assert.equal(second.explanation.status, 'current')
    assert.equal(second.explanation.retrieved, true)
    assert.deepEqual(second.explanation.chain.map(({ id, relation }) => ({ id, relation })), [
      { id: originalId, relation: 'predecessor' },
    ])

    const third = phase('forget')
    assert.deepEqual(third.before, { current: [replacement], asOf: [original] })
    assert.deepEqual(third.forgotten, {
      forgotten: [originalId, replacementId], dryRun: false, purged: true,
    })
    assert.deepEqual(third.remaining, [])

    assert.deepEqual(phase('verify'), {
      phase: 'verify', current: [], asOf: [], all: [], original: null, replacement: null, documents: [],
    })
  } finally {
    rmSync(directory, { recursive: true, force: true })
  }
})

test('conversation turns are stored once, linked and recalled by role', () => {
  const dir = mkdtempSync(join(tmpdir(), 'warm-turns-'))
  try {
    const run = spawnSync(process.execPath, ['-e', `
      const assert = require('node:assert/strict');
      const { WarmMemorySystem } = require('./index.js');
      const { Memory, MemoryError } = require('./memory.js');
      (async () => {
        const memory = new Memory(new WarmMemorySystem(4096, ${JSON.stringify(dir)}));
        const batch = { sessionId: 's', startPosition: 2, turns: [
          { role: 'user', text: 'tulips in April', eventTime: new Date(5000) },
          { role: 'assistant', text: 'tulips like drainage', eventTime: undefined },
        ] };
        const [first, second] = await memory.rememberConversation(batch);
        assert.equal((await memory.rememberConversation(batch))[0].created, false);
        assert.deepEqual((await memory.get(first.id)).turn,
          { sessionId: 's', position: 2, role: 'user', nextId: second.id });
        assert.equal((await memory.get(first.id)).eventTime, 5000);
        const hits = await memory.recall('tulips', { roles: ['assistant'], roleWeights: { assistant: 2 }, explain: true });
        assert.deepEqual(hits.map(h => h.id), [second.id]);
        assert.equal(hits[0].turn.previousId, first.id);
        assert.equal(hits[0].explanation.roleFactor, 2);
        await assert.rejects(memory.rememberConversation({ sessionId: 's', turns: [] }),
          e => e instanceof MemoryError && e.code === 'invalid_request');
        await assert.rejects(memory.rememberConversation({ sessionId: 's', startPosition: 2,
          turns: [{ role: 'user', text: 'changed' }] }), e => e.code === 'conflict');
        const plain = await memory.remember('plain tulips');
        assert.ok(!('turn' in await memory.get(plain.id)));
        const one = await memory.remember('noted', { turn: { sessionId: 's', position: 9, role: 'tool' } });
        assert.equal((await memory.get(one.id)).turn.previousId, second.id);
      })().catch(e => { console.error(e); process.exit(1) });
    `], { cwd: join(__dirname, '../..'), encoding: 'utf8' })
    assert.equal(run.status, 0, run.stderr)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('packed recall matches the Rust and HTTP contract, and offsets slice the stored text', async () => {
  const { WarmMemorySystem } = require('../..')
  const { Memory } = require('../../memory')
  const fixture = require('../fixtures/memory_packing_v1.json')
  const directory = mkdtempSync(join(tmpdir(), 'warm-packing-'))
  const system = new WarmMemorySystem(256, directory)
  try {
    const memory = new Memory(system)
    for (const fact of fixture.facts) await memory.remember(fact)
    const { query, ...options } = fixture.request
    const reply = await memory.recallPacked(query, options)
    for (const [pointer, expected] of Object.entries(fixture.expect)) {
      const value = pointer.slice(1).split('/').reduce((at, key) => at?.[key], reply)
      assert.deepEqual(value, expected, pointer)
    }
    const [first] = reply.results
    const { startUtf16, endUtf16 } = first.packed.passage
    assert.equal(fixture.facts[0].text.slice(startUtf16, endUtf16), first.text)
    assert.deepEqual((await memory.recall(query, options)).map(r => r.id), reply.results.map(r => r.id))
    await assert.rejects(() => memory.recallPacked(query, {}), TypeError)
    await assert.rejects(() => memory.recall(query, { dedupe: false }), { code: 'invalid_request' })
  } finally {
    system.close?.()
    rmSync(directory, { recursive: true, force: true })
  }
})

test('lineage-aware forget matches the Rust and HTTP contract', async () => {
  const { WarmMemorySystem } = require('../..')
  const { Memory } = require('../../memory')
  const fixture = require('../fixtures/memory_lineage_v1.json')
  const directory = mkdtempSync(join(tmpdir(), 'warm-lineage-'))
  const system = new WarmMemorySystem(256, directory)
  try {
    const memory = new Memory(system)
    for (const fact of fixture.facts) await memory.remember(fact)
    assert.deepEqual((await memory.get('note')).derivedFrom, ['new'])
    for (const { request, report } of fixture.forgets) {
      const { scope: { kind, ...target }, ...options } = request
      assert.deepEqual(await memory.forget(target, options), report)
    }
  } finally {
    system.close?.()
    rmSync(directory, { recursive: true, force: true })
  }
})
