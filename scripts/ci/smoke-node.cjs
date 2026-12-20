// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0
'use strict'

const assert = require('node:assert/strict')
const { execFile, execFileSync } = require('node:child_process')
const { once } = require('node:events')
const fs = require('node:fs')
const { createServer } = require('node:http')
const os = require('node:os')
const path = require('node:path')
const { promisify } = require('node:util')

async function smoke(tarballs, expected, allowPartial = false) {
  const rootName = 'warm-memory'
  const binding = rootName + '-' + expected
  const packages = new Map()
  const archives = new Map()
  for (const file of fs.readdirSync(tarballs).filter(name => name.endsWith('.tgz'))) {
    const manifest = JSON.parse(execFileSync('tar', ['-xOzf', file, 'package/package.json'], {
      cwd: tarballs, encoding: 'utf8',
    }))
    assert.equal(file, `${manifest.name}-${manifest.version}.tgz`)
    assert.ok(!packages.has(manifest.name), `duplicate tarball for ${manifest.name}`)
    packages.set(manifest.name, { manifest, file })
    archives.set(file, manifest.name)
  }
  const root = packages.get(rootName)
  assert.ok(root, `no ${rootName} tarball in ${tarballs}`)
  const { version, optionalDependencies } = root.manifest
  assert.equal(optionalDependencies[binding], version, `missing dependency for ${expected}`)
  assert.ok(packages.has(binding), `no tarball for ${binding}`)
  if (!allowPartial) assert.equal(packages.size, Object.keys(optionalDependencies).length + 1)
  for (const [name, { manifest }] of packages) {
    if (name !== rootName) assert.equal(manifest.version, optionalDependencies[name])
  }

  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'warm-smoke-'))
  const downloads = []
  const server = createServer((req, res) => {
    const name = req.url.slice(1)
    const entry = packages.get(name)
    if (entry) {
      const origin = `http://127.0.0.1:${server.address().port}`
      res.setHeader('Content-Type', 'application/json')
      res.end(JSON.stringify({
        name, 'dist-tags': { latest: version },
        versions: { [version]: { ...entry.manifest, dist: { tarball: `${origin}/${entry.file}` } } },
      }))
    } else if (archives.has(name)) {
      downloads.push(archives.get(name))
      fs.createReadStream(path.join(tarballs, name)).on('error', error => res.destroy(error)).pipe(res)
    } else {
      res.writeHead(404).end()
    }
  })
  try {
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    fs.writeFileSync(path.join(work, 'package.json'), JSON.stringify({ name: 'smoke', private: true }))
    const config = path.join(work, 'npmrc')
    fs.writeFileSync(config, '')
    const env = Object.fromEntries(['PATH', 'SystemRoot', 'WINDIR', 'TEMP', 'TMP', 'TMPDIR']
      .filter(name => process.env[name] !== undefined).map(name => [name, process.env[name]]))
    Object.assign(env, {
      npm_config_cache: path.join(work, 'npm-cache'),
      npm_config_userconfig: config,
      npm_config_globalconfig: path.join(work, 'global-npmrc'),
      npm_config_registry: `http://127.0.0.1:${server.address().port}`,
    })
    const args = ['install', '--no-audit', '--no-fund', '--ignore-scripts', `${rootName}@${version}`]
    const cli = process.env.npm_execpath
    const windows = process.platform === 'win32'
    await promisify(execFile)(cli ? process.execPath : windows ? 'npm.cmd' : 'npm',
      cli ? [cli, ...args] : args, { cwd: work, env, shell: windows && !cli, timeout: 120000 })
    assert.deepEqual(downloads.sort(), [rootName, binding], 'npm must download only the matching binding')
    const modules = path.join(work, 'node_modules')
    const installed = fs.readdirSync(modules).filter(name => name.startsWith(rootName + '-'))
    assert.deepEqual(installed, [binding])
    assert.ok(!fs.readdirSync(path.join(modules, rootName)).some(name => name.endsWith('.node')))

    execFileSync(process.execPath, ['-e', `
      const assert = require('node:assert/strict');
      (async () => {
        const cjs = require('warm-memory');
        const esm = await import('warm-memory');
        assert.equal(cjs.WarmMemorySystem, esm.WarmMemorySystem);
        const { DocumentMemory } = await import('warm-memory/semantic');
        const warm = new cjs.WarmMemorySystem(4096, './store');
        const memory = new DocumentMemory(warm);
        await memory.memorize({ id: 'manual', text: 'Backups protect stored documents.', sourceUri: 'manual.md' });
        assert.equal((await memory.search('backups'))[0].sourceUri, 'manual.md');
        warm.close();

        const { VectraMigrationIndex } = require('warm-memory/vectra');
        assert.equal(VectraMigrationIndex, (await import('warm-memory/vectra')).VectraMigrationIndex);
        const vectors = await VectraMigrationIndex.create({
          path: './vector-store',
          embeddingSpace: { model: 'package-fixture', revision: '1', dimensions: 3 },
          indexedMetadata: ['group'],
        });
        const vector = [1 + 2 ** -40, -0, Number.MIN_VALUE];
        const metadata = { group: 'visible', extra: 'preserved' };
        await vectors.insertItem({ id: 'original', vector, metadata });
        const hit = (await vectors.queryItems([1, 0, 0], { k: 1, filter: { group: 'visible' } })).results[0];
        assert.deepEqual(hit.item, { id: 'original', vector, metadata });
        assert.deepEqual((await vectors.queryItems([1, 0, 0], { filter: { extra: 'preserved' } })).results, []);
        await vectors.flush();
      })().catch(error => { console.error(error); process.exitCode = 1; });
    `], { cwd: work, env, stdio: 'inherit', timeout: 60000 })
    console.log(`smoke passed: ${expected} (${rootName} and ${binding} downloaded)`)
  } finally {
    server.close()
    fs.rmSync(work, { recursive: true, force: true })
  }
}

module.exports = smoke
if (require.main === module) {
  const [tarballs, option, expected] = process.argv.slice(2)
  assert.ok(tarballs && option === '--expect' && expected, 'usage: smoke-node.cjs <tarballs-dir> --expect <suffix>')
  smoke(path.resolve(tarballs), expected).catch(error => {
    console.error(error)
    process.exitCode = 1
  })
}
