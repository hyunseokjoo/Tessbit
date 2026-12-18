import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import {
  chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync,
  realpathSync, rmSync, symlinkSync, writeFileSync,
} from 'node:fs';
import { once } from 'node:events';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const version = JSON.parse(readFileSync(join(root, 'package.json'))).version;
const platform = `${process.platform}-${process.arch}`;
assert.ok(['darwin-arm64', 'linux-x64'].includes(platform), `Unsupported test host: ${platform}`);
const rosetta = process.env.TESSBIT_TEST_EMULATION === 'rosetta';
if (rosetta) assert.equal(platform, 'linux-x64', 'Rosetta accommodation is Linux x64 only');
const binary = resolve(process.env.TESSBIT_TEST_BINARY ?? join(root, '../target/release/tessbit'));
const npmCli = realpathSync(process.env.PATH.split(':').map((dir) => join(dir, 'npm')).find(existsSync));
const temp = mkdtempSync(join(tmpdir(), 'tessbit-npm-test-'));
const bin = join(temp, 'tools');
const install = join(temp, 'install');
const archives = join(temp, 'archives');
const optionalName = `tessbit-${platform}`;
const installedBinary = join(install, 'node_modules', optionalName, 'bin/tessbit');
const command = join(install, 'node_modules/.bin/tessbit');
const env = { PATH: bin, LANG: 'C.UTF-8', npm_config_offline: 'true',
  npm_config_registry: 'http://127.0.0.1:9', npm_config_audit: 'false', npm_config_fund: 'false',
  npm_config_cache: join(temp, 'cache'), npm_config_prefix: join(temp, 'prefix'),
  npm_config_userconfig: join(temp, 'npmrc'), npm_config_globalconfig: join(temp, 'global-npmrc'),
};

function isolatedHome(path) {
  mkdirSync(path, { recursive: true });
  // Rosetta itself creates this empty cache directory before Rust starts.
  // Preseed only under the explicit emulation flag and reject any added state.
  if (rosetta) mkdirSync(join(path, '.cache/rosetta'), { recursive: true });
  return Object.fromEntries(['HOME', 'USERPROFILE', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME',
    'XDG_STATE_HOME', 'XDG_CACHE_HOME', 'APPDATA', 'LOCALAPPDATA'].map((key) => [key, path]));
}
Object.assign(env, isolatedHome(join(temp, 'home')));

function run(executable, args, cwd, extra = {}) {
  const result = spawnSync(executable, args, { cwd, env, maxBuffer: 32 * 1024 * 1024, ...extra });
  assert.ifError(result.error);
  return result;
}

function npm(args, cwd) {
  const result = run(process.execPath, [npmCli, ...args, '--ignore-scripts', '--offline', '--no-audit', '--no-fund'], cwd);
  assert.equal(result.status, 0, Buffer.concat([result.stdout, result.stderr]).toString());
  return result;
}

before(() => {
  mkdirSync(bin);
  mkdirSync(archives);
  mkdirSync(install);
  symlinkSync(process.execPath, join(bin, 'node'));
  symlinkSync(npmCli, join(bin, 'npm'));
  writeFileSync(env.npm_config_userconfig, '');
  writeFileSync(env.npm_config_globalconfig, '');
  const pack = run(process.execPath, [join(root, 'tools/pack.mjs'), platform, binary, archives], temp);
  assert.equal(pack.status, 0, Buffer.concat([pack.stdout, pack.stderr]).toString());
  writeFileSync(join(install, 'package.json'), JSON.stringify({ private: true }));
  npm(['install', join(archives, `tessbit-${version}.tgz`), join(archives, `${optionalName}-${version}.tgz`)], install);
});
after(() => rmSync(temp, { recursive: true, force: true }));

test('local archives install the exact Rust binary with no Cargo or registry access', () => {
  assert.equal(spawnSync('cargo', ['--version'], { env }).error.code, 'ENOENT');
  assert.deepEqual(readFileSync(installedBinary), readFileSync(binary));
  const lock = JSON.parse(readFileSync(join(install, 'package-lock.json')));
  for (const [name, dep] of Object.entries(lock.packages)) {
    if (!name) continue;
    if (existsSync(join(install, name))) {
      assert.ok(dep.resolved?.startsWith('file:'), `${name} was not installed locally`);
    } else {
      assert.equal(dep.optional, true, `${name} is an unexpected missing dependency`);
    }
  }
  const packed = JSON.parse(readFileSync(join(install, 'node_modules/tessbit/package.json')));
  assert.equal(packed.optionalDependencies[optionalName], version);
  assert.deepEqual(Object.keys(packed.optionalDependencies).sort(), ['tessbit-darwin-arm64', 'tessbit-linux-x64']);
});

// Reuse tests/cli.rs's version/pass/unknown-mode inputs, src/bits/mod.rs's
// arbitrary_bytes_across_reads bytes, and src/cli.rs's "raw" mode input.
// Run those original Rust contracts separately.
const contracts = [
  { name: 'version first run', args: ['--version'], input: Buffer.alloc(0), expected: Buffer.from(`tessbit ${version}\n`), status: 0 },
  { name: 'version repeat run', args: ['--version'], input: Buffer.alloc(0), expected: Buffer.from(`tessbit ${version}\n`), status: 0 },
  ...[Buffer.alloc(0), Buffer.from('한글\r\n끝'), Buffer.from([0x00, 0xff, 0x0a]), Buffer.from([0xff, 0x00, 0x0d, 0x0a])].flatMap((input, i) =>
    [['filter'], ['filter', '--mode', 'pass']].map((args) => ({ name: `pass ${i} ${args.length}`, args, input, expected: input, status: 0 }))),
  ...['unknown', 'raw', 'a b;$(echo no)', '한글', ''].map((mode) => ({ name: `invalid mode ${JSON.stringify(mode)}`, args: ['filter', '--mode', mode], input: Buffer.alloc(0), expected: Buffer.alloc(0), status: 2 })),
  { name: 'large binary stream', args: ['filter', '--mode', 'pass'], input: Buffer.alloc(9 * 1024 * 1024, 0xff), status: 0 },
];
const homes = ['direct', 'installed'].map((name) => join(temp, name));
for (const contract of contracts) {
  test(`actual ${platform} executable: ${contract.name}`, () => {
    const results = [binary, command].map((executable, index) => {
      const home = isolatedHome(homes[index]);
      const result = run(executable, contract.args, homes[index], { env: { ...env, ...home }, input: contract.input });
      assert.equal(result.status, contract.status);
      assert.equal(result.signal, null);
      assert.deepEqual(result.stdout, contract.expected ?? contract.input);
      if (contract.status === 0) assert.equal(result.stderr.length, 0);
      else assert.ok(result.stderr.length > 0);
      if (rosetta) {
        assert.deepEqual(readdirSync(homes[index]), ['.cache']);
        assert.deepEqual(readdirSync(join(homes[index], '.cache')), ['rosetta']);
        assert.deepEqual(readdirSync(join(homes[index], '.cache/rosetta')), [], 'CLI must not create state');
      } else {
        assert.deepEqual(readdirSync(homes[index]), [], 'CLI must not create state');
      }
      return result;
    });
    for (const field of ['stdout', 'stderr', 'status', 'signal']) assert.deepEqual(results[1][field], results[0][field], field);
  });
}

test('an actually missing binary is repaired by the documented locked reinstall', () => {
  const project = join(temp, 'damaged-consumer');
  mkdirSync(project);
  writeFileSync(join(project, 'package.json'), JSON.stringify({ private: true }));
  npm(['install', join(archives, `tessbit-${version}.tgz`), join(archives, `${optionalName}-${version}.tgz`)], project);
  const executable = join(project, 'node_modules', optionalName, 'bin/tessbit');
  const launcher = join(project, 'node_modules/.bin/tessbit');
  rmSync(executable);
  const result = run(launcher, ['--version'], project);
  assert.equal(result.status, 1);
  assert.equal(result.stdout.length, 0);
  assert.match(result.stderr.toString(), /ENOENT/);
  assert.match(result.stderr.toString(), /damaged platform package/);
  assert.match(result.stderr.toString(), /npm ci --ignore-scripts --include=optional/);
  npm(['ci', '--offline', '--ignore-scripts', '--include=optional'], project);
  const repaired = run(launcher, ['--version'], project);
  assert.equal(repaired.status, 0, repaired.stderr.toString());
  assert.equal(repaired.stdout.toString(), `tessbit ${version}\n`);
  assert.equal(repaired.stderr.length, 0);
  assert.deepEqual(readFileSync(executable), readFileSync(binary));
});

test('an executable fixture preserves arbitrary stderr bytes, argument boundaries and exit code', () => {
  const original = readFileSync(installedBinary);
  // This fixture exercises launcher transport, not Rust platform compatibility.
  writeFileSync(installedBinary, `#!/usr/bin/env node
const fs = require('node:fs');
process.stdout.write(JSON.stringify(process.argv.slice(2)) + '\\n');
process.stdout.write(fs.readFileSync(0));
process.stderr.write(Buffer.from([0, 255, 13, 10]));
process.exitCode = 37;
`);
  try {
    const args = ['space here', '"quotes"', '$(touch forbidden)', '*', '한글', ''];
    const input = Buffer.from([255, 0, 10]);
    const result = run(command, args, install, { input });
    assert.equal(result.status, 37);
    assert.deepEqual(result.stdout, Buffer.concat([Buffer.from(`${JSON.stringify(args)}\n`), input]));
    assert.deepEqual(result.stderr, Buffer.from([0, 255, 13, 10]));
    assert.equal(existsSync(join(install, 'forbidden')), false);
  } finally {
    writeFileSync(installedBinary, original);
    chmodSync(installedBinary, 0o755);
  }
});

test('an executable fixture preserves child-originated SIGINT and SIGTERM', () => {
  const original = readFileSync(installedBinary);
  try {
    for (const signal of ['SIGINT', 'SIGTERM']) {
      writeFileSync(installedBinary, `#!/usr/bin/env node
process.kill(process.pid, '${signal}');
`);
      const result = run(command, [], install);
      assert.equal(result.status, null);
      assert.equal(result.signal, signal);
      assert.equal(result.stdout.length, 0);
      assert.equal(result.stderr.length, 0);
    }
  } finally {
    writeFileSync(installedBinary, original);
    chmodSync(installedBinary, 0o755);
  }
});

test('pack refuses to label the real binary as the other architecture', () => {
  const other = platform === 'darwin-arm64' ? 'linux-x64' : 'darwin-arm64';
  const result = run(process.execPath, [join(root, 'tools/pack.mjs'), other, binary, join(temp, 'wrong-archives')], temp);
  assert.notEqual(result.status, 0);
  assert.match(result.stderr.toString(), new RegExp(`does not match ${other}`));
  assert.equal(existsSync(join(temp, 'wrong-archives')), false);
});

test('an install with optional dependencies omitted explains how to recover', () => {
  const omitted = join(temp, 'omitted');
  mkdirSync(omitted);
  writeFileSync(join(omitted, 'package.json'), JSON.stringify({ private: true }));
  npm(['install', '--omit=optional', join(archives, `tessbit-${version}.tgz`)], omitted);
  const result = run(join(omitted, 'node_modules/.bin/tessbit'), ['--version'], omitted);
  assert.equal(result.status, 1);
  assert.equal(result.stdout.length, 0);
  assert.match(result.stderr.toString(), /missing platform package/);
  assert.match(result.stderr.toString(), /npm install --include=optional/);
});

test('npm excludes the incompatible optional platform by os/cpu', () => {
  const other = platform === 'darwin-arm64' ? 'linux-x64' : 'darwin-arm64';
  const fixture = join(temp, 'other');
  const project = join(temp, 'selection');
  mkdirSync(fixture);
  mkdirSync(project);
  const manifest = JSON.parse(readFileSync(join(root, 'platforms', other, 'package.json')));
  // Metadata fixture only: no claim that this executes the other architecture.
  writeFileSync(join(fixture, 'package.json'), JSON.stringify(manifest));
  npm(['pack', '--pack-destination', archives], fixture);
  writeFileSync(join(project, 'package.json'), JSON.stringify({ private: true, dependencies: {
    tessbit: `file:${join(archives, `tessbit-${version}.tgz`)}`,
  }, optionalDependencies: {
    [optionalName]: `file:${join(archives, `${optionalName}-${version}.tgz`)}`,
    [manifest.name]: `file:${join(archives, `${manifest.name}-${version}.tgz`)}`,
  } }));
  npm(['install'], project);
  assert.ok(existsSync(join(project, 'node_modules', optionalName)));
  assert.equal(existsSync(join(project, 'node_modules', manifest.name)), false);
  const result = run(join(project, 'node_modules/.bin/tessbit'), ['--version'], project);
  assert.equal(result.status, 0);
  assert.equal(result.stdout.toString(), `tessbit ${version}\n`);
  assert.equal(result.stderr.length, 0);
});

// Older TB-23 Rust revisions have no gateway. The isolated develop integration
// must run these tests against its freshly built binary, without this skip.
const help = run(binary, ['--help'], temp);
const hasGateway = Buffer.concat([help.stdout, help.stderr]).includes(Buffer.from('gateway'));
if (process.env.TESSBIT_REQUIRE_GATEWAY === '1') assert.ok(hasGateway, 'integration binary must support gateway');
function deadline(promise, message) {
  let timer;
  return Promise.race([promise, new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), 4000);
  })]).finally(() => clearTimeout(timer));
}

function bindPort(port, host) {
  const server = createServer();
  return new Promise((resolveBind, reject) => {
    server.once('error', reject);
    server.listen(port, host, () => server.close(resolveBind));
  });
}
for (const signal of ['SIGINT', 'SIGTERM']) {
  for (const host of ['127.0.0.1', '::1']) {
    for (const executable of [binary, command]) {
      test(`${executable === command ? 'installed launcher' : 'direct Rust'} gateway releases its child and ${host} port on PID-only ${signal}`, {
        skip: !hasGateway && 'gateway requires the latest develop Rust binary',
      }, async () => {
        const project = isolatedHome(join(temp, `gateway-${signal}-${host.replaceAll(':', '_')}-${executable === command}`));
        const child = spawn(executable, ['gateway', '--listen', host === '::1' ? '[::1]:0' : `${host}:0`], {
          cwd: project.HOME, env: { ...env, ...project }, detached: true,
          stdio: ['ignore', 'pipe', 'pipe'],
        });
        const closed = once(child, 'close');
        let port;
        let stdout = '';
        let stderr = '';
        child.stderr.on('data', (bytes) => { stderr += bytes; });
        try {
          port = await deadline(new Promise((resolvePort, reject) => {
            child.on('error', reject);
            child.stdout.on('data', (bytes) => {
              stdout += bytes;
              const match = stdout.match(/Gateway listening on (?:127\.0\.0\.1|\[::1\]):(\d+)/);
              if (match) resolvePort(Number(match[1]));
            });
            child.once('exit', () => reject(new Error(`gateway exited before readiness: ${stderr}`)));
          }), 'gateway did not become ready');
          // A positive PID targets only the installed Node launcher, never its group.
          assert.equal(child.kill(signal), true);
          let result;
          try {
            result = await deadline(closed, `gateway did not close after ${signal}`);
          } catch (error) {
            // On a broken launcher, inherited pipes stay open in the orphaned Rust
            // child. Verify the occupied port after four seconds before cleanup.
            await bindPort(port, host);
            throw error;
          }
          assert.equal(result[0], null);
          assert.equal(result[1], signal);
          assert.equal(stderr, '');
          await bindPort(port, host);
          // The detached group includes the Rust child. No process may survive.
          assert.throws(() => process.kill(-child.pid, 0), { code: 'ESRCH' });
        } finally {
          // Cleanup also reaches an orphaned Rust child when the launcher is broken.
          try { if (child.pid) process.kill(-child.pid, 'SIGKILL'); } catch (error) {
            if (error.code !== 'ESRCH') throw error;
          }
          await deadline(closed, 'cleanup did not reap gateway');
          if (port) await bindPort(port, host);
        }
      });
    }
  }
}
