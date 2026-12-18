import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const version = JSON.parse(readFileSync(join(root, 'package.json'))).version;
const platform = `${process.platform}-${process.arch}`;
const name = `tessbit-${platform}`;
const binary = resolve(process.env.TESSBIT_TEST_BINARY ?? join(root, '../target/release/tessbit'));
const npmCli = realpathSync(process.env.PATH.split(':').map((dir) => join(dir, 'npm')).find(existsSync));
const temp = mkdtempSync(join(tmpdir(), 'tessbit-recovery-'));
const archives = join(temp, 'archives');
let registry;
const server = createServer((req, res) => {
  const requested = decodeURIComponent(req.url.slice(1));
  if (![name, 'tessbit'].includes(requested) && ![name, 'tessbit'].some((p) => requested === `${p}.tgz`)) {
    res.writeHead(404).end();
    return;
  }
  const pkg = requested.replace(/\.tgz$/, '');
  const bytes = readFileSync(join(archives, `${pkg}-${version}.tgz`));
  if (requested.endsWith('.tgz')) res.end(bytes);
  else {
    const source = pkg === 'tessbit' ? root : join(root, 'platforms', platform);
    const manifest = JSON.parse(readFileSync(join(source, 'package.json')));
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify({ name: pkg, 'dist-tags': { latest: version }, versions: {
      [version]: { ...manifest, dist: { tarball: `${registry}/${pkg}.tgz`,
        integrity: `sha512-${createHash('sha512').update(bytes).digest('base64')}` } },
    } }));
  }
});

function project(label) {
  const path = join(temp, label);
  mkdirSync(path);
  writeFileSync(join(path, 'package.json'), JSON.stringify({ private: true }));
  writeFileSync(join(path, 'npmrc'), '');
  writeFileSync(join(path, 'global-npmrc'), '');
  return path;
}
function env(path, cache = join(path, 'cache')) {
  return { PATH: process.env.PATH,
    ...Object.fromEntries(['HOME', 'USERPROFILE', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME',
      'XDG_STATE_HOME', 'XDG_CACHE_HOME', 'APPDATA', 'LOCALAPPDATA'].map((key) => [key, path])),
    npm_config_userconfig: join(path, 'npmrc'), npm_config_globalconfig: join(path, 'global-npmrc'),
    npm_config_cache: cache, npm_config_registry: registry ?? 'http://127.0.0.1:9', npm_config_audit: 'false', npm_config_fund: 'false' };
}
async function npm(path, args, { cache, ok = true } = {}) {
  const child = spawn(process.execPath, [npmCli, ...args, '--ignore-scripts', '--no-audit', '--no-fund'], {
    cwd: path, env: env(path, cache), timeout: 60_000, stdio: ['ignore', 'pipe', 'pipe'],
  });
  const chunks = [];
  child.stdout.on('data', (data) => chunks.push(data));
  child.stderr.on('data', (data) => chunks.push(data));
  const [status] = await once(child, 'close');
  const output = Buffer.concat(chunks).toString();
  if (ok) assert.equal(status, 0, output);
  return { status, output };
}
function versionResult(path) {
  return spawnSync(join(path, 'node_modules/.bin/tessbit'), ['--version'], { cwd: path, env: env(path), encoding: 'utf8' });
}
function works(path) {
  const result = versionResult(path);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, `tessbit ${version}\n`);
  assert.equal(result.stderr, '');
}
before(async () => {
  const packHome = project('pack-home');
  const packed = spawnSync(process.execPath, [join(root, 'tools/pack.mjs'), platform, binary, archives], {
    env: { ...env(packHome), npm_config_offline: 'true' },
  });
  assert.equal(packed.status, 0, packed.stderr?.toString());
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  registry = `http://127.0.0.1:${server.address().port}`;
});
after(async () => {
  server.closeAllConnections();
  await new Promise((done) => server.close(done));
  rmSync(temp, { recursive: true, force: true });
});

test('registry install repairs an omitted package; an empty offline cache cannot recover it', async () => {
  const path = project('omitted');
  await npm(path, ['install', '--omit=optional', `tessbit@${version}`]);
  assert.equal(existsSync(join(path, 'node_modules', name)), false);
  const missing = versionResult(path);
  assert.equal(missing.status, 1);
  assert.match(missing.stderr, /missing platform package/);
  const offline = await npm(path, ['install', '--offline', '--include=optional', `tessbit@${version}`], {
    cache: join(path, 'empty-cache'), ok: false,
  });
  assert.notEqual(offline.status, 0);
  assert.match(offline.output, /ENOTCACHED/);
  assert.equal(versionResult(path).status, 1);
  assert.match(missing.stderr, /npm install --include=optional tessbit@0\.1\.0/);
  await npm(path, ['install', '--include=optional', `tessbit@${version}`]);
  works(path);
});

test('a damaged installed package survives npm install; the documented locked reinstall repairs it', async () => {
  const path = project('damaged');
  await npm(path, ['install', '--include=optional', `tessbit@${version}`]);
  const executable = join(path, 'node_modules', name, 'bin/tessbit');
  rmSync(executable);
  assert.ok(existsSync(join(path, 'node_modules', name, 'package.json')));
  const unchanged = await npm(path, ['install', '--include=optional', `tessbit@${version}`]);
  assert.match(unchanged.output, /up to date/);
  const damaged = versionResult(path);
  assert.equal(damaged.status, 1);
  assert.match(damaged.stderr, /ENOENT/);
  assert.match(damaged.stderr, /damaged platform package/);
  assert.match(damaged.stderr, /npm ci --ignore-scripts --include=optional/);
  assert.match(damaged.stderr, /all of node_modules/);
  await npm(path, ['ci', '--ignore-scripts', '--include=optional']);
  works(path);
});

test('local archives and a matching lock recover offline with an empty npm cache', async () => {
  const path = project('archive-consumer');
  await npm(path, ['install', '--offline', join(archives, `tessbit-${version}.tgz`), join(archives, `${name}-${version}.tgz`)]);
  rmSync(join(path, 'node_modules', name, 'bin/tessbit'));
  const broken = versionResult(path);
  assert.equal(broken.status, 1);
  assert.match(broken.stderr, /npm ci --ignore-scripts --include=optional/);
  const marker = join(path, 'node_modules', 'untracked-marker');
  writeFileSync(marker, 'npm ci replaces this tree');
  await npm(path, ['ci', '--offline', '--ignore-scripts', '--include=optional'], { cache: join(path, 'empty-cache') });
  assert.equal(existsSync(marker), false);
  works(path);
});

test('an empty or zeroed installed executable fails both commands and the same local archives repair it offline', async () => {
  const path = project('empty-executable');
  await npm(path, ['install', '--offline', '--include=optional', join(archives, `tessbit-${version}.tgz`), join(archives, `${name}-${version}.tgz`)]);
  const executable = join(path, 'node_modules', name, 'bin/tessbit');
  const command = join(path, 'node_modules/.bin/tessbit');
  const lock = readFileSync(join(path, 'package-lock.json'));
  const mode = statSync(executable).mode;
  assert.ok(mode & 0o111, 'the original binary must be executable');
  // A zeroed executable is the Linux case that exited 0 through the /bin/sh fallback.
  for (const corrupt of [Buffer.alloc(0), Buffer.alloc(4096)]) {
    writeFileSync(executable, corrupt);
    assert.equal(statSync(executable).size, corrupt.length);
    assert.equal(statSync(executable).mode, mode, 'corruption must preserve permissions');
    for (const args of [['filter', '--mode', 'pass'], ['--version']]) {
      const broken = spawnSync(command, args, { cwd: path, env: env(path), input: Buffer.from('abc') });
      assert.ifError(broken.error);
      assert.equal(broken.status, 1);
      assert.equal(broken.signal, null);
      assert.equal(broken.stdout.length, 0);
      const diagnostic = broken.stderr.toString();
      assert.match(diagnostic, /damaged platform package/);
      assert.match(diagnostic, /not a \S+ executable/);
      assert.match(diagnostic, /macOS arm64 and Linux x64/);
      assert.match(diagnostic, /npm ci --ignore-scripts --include=optional/);
      assert.match(diagnostic, /all of node_modules/);
      assert.match(diagnostic, /--offline/);
      assert.doesNotMatch(diagnostic, /\n\s+at |node:internal|Error: spawn/);
    }
    await npm(path, ['ci', '--offline', '--ignore-scripts', '--include=optional'], { cache: join(path, 'empty-cache') });
    assert.deepEqual(readFileSync(join(path, 'package-lock.json')), lock);
    assert.deepEqual(readFileSync(executable), readFileSync(binary));
    works(path);
    const passed = spawnSync(command, ['filter', '--mode', 'pass'], { cwd: path, env: env(path), input: Buffer.from('abc') });
    assert.ifError(passed.error);
    assert.equal(passed.status, 0);
    assert.equal(passed.signal, null);
    assert.deepEqual(passed.stdout, Buffer.from('abc'));
    assert.equal(passed.stderr.length, 0);
  }
});
