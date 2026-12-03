const assert = require('node:assert/strict')
const { execFileSync } = require('node:child_process')
const { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync } = require('node:fs')
const { tmpdir } = require('node:os')
const { join } = require('node:path')
const smoke = require('./ci/smoke-node.cjs')

async function testPackage() {
  const cli = process.env.npm_execpath
  assert.ok(cli, 'Run this check with npm run test:package')
  const { platform, arch } = process
  const abi = {
    linux: () => process.report.getReport().header.glibcVersionRuntime ? '-gnu' : '-musl',
    win32: () => '-msvc',
    darwin: () => '',
  }[platform]
  const suffix = `${platform}-${arch}${abi()}`
  const filename = `writerslogic-warm.${suffix}.node`
  const development = 'writerslogic-warm.node'
  const built = existsSync(development) ? development : filename
  assert.ok(existsSync(built), 'build the native binding before testing the tarballs')

  const work = mkdtempSync(join(tmpdir(), 'warm-package-'))
  try {
    const artifacts = join(work, 'artifacts')
    const staging = join(work, 'staging')
    const tarballs = join(work, 'tarballs')
    mkdirSync(artifacts)
    mkdirSync(tarballs)
    copyFileSync(built, join(artifacts, filename))
    execFileSync(process.execPath, [join(__dirname, 'ci', 'npm-platform-packages.cjs'), artifacts, staging, '--allow-partial'])
    for (const cwd of [process.cwd(), join(staging, suffix)]) {
      execFileSync(process.execPath, [cli, 'pack', '--ignore-scripts', '--pack-destination', tarballs], {
        cwd, stdio: 'pipe',
      })
    }
    await smoke(tarballs, suffix, true)
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}

testPackage().catch(error => {
  console.error(error)
  process.exitCode = 1
})
