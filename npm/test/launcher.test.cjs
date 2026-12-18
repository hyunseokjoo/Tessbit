'use strict';
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');

const source = readFileSync(join(__dirname, '../bin/tessbit.cjs'), 'utf8');
const manifest = require('../package.json');

function launch(platform, arch, options = {}) {
  const result = { stderr: '', spawned: false };
  const stopped = {};
  const child = new EventEmitter();
  child.kill = (signal) => { result.forwarded = signal; };
  const proc = new EventEmitter();
  const load = (name) => {
    if (name === 'node:path') return require(name);
    if (name === 'node:fs') return {
      openSync: () => 3,
      closeSync: () => {},
      readSync: (fd, bytes) => Buffer.from(options.header ?? (platform === 'linux' ? '7f454c46' : 'cffaedfe'), 'hex').copy(bytes),
    };
    if (name === '../package.json') return manifest;
    if (name === 'node:child_process') return {
      spawn(binary, args, opts) {
        result.spawned = true;
        result.binary = binary;
        result.args = Array.from(args);
        result.stdio = opts.stdio;
        if (options.spawnError) throw options.spawnError;
        return child;
      },
    };
    throw new Error(`Unexpected import: ${name}`);
  };
  load.resolve = (name) => {
    result.resolved = name;
    if (options.missing) throw new Error('MODULE_NOT_FOUND');
    return `/installed/node_modules/${name}`;
  };
  try {
    runInNewContext(source, {
      require: load,
      Buffer,
      console: { error: (line) => { result.stderr += `${line}\n`; } },
      process: Object.assign(proc, {
        platform, arch, argv: ['node', 'tessbit', 'filter', '--mode', 'a b;$(x)', '한글'], pid: 123,
        exit: (status) => { result.status = status; throw stopped; },
        kill: (pid, signal) => {
          result.signal = signal;
          assert.equal(pid, 123);
          for (const name of ['SIGINT', 'SIGTERM', 'SIGHUP']) assert.equal(proc.listenerCount(name), 0);
        },
      }),
    });
    if (options.received) {
      proc.emit(options.received);
      assert.equal(result.status, undefined, 'launcher must wait for child termination');
    }
    if (options.child?.error) child.emit('error', options.child.error);
    else child.emit('close', options.child?.status ?? 0, options.child?.signal ?? null);
  } catch (error) {
    if (error !== stopped) throw error;
  }
  return result;
}

for (const [platform, arch] of [['darwin', 'arm64'], ['linux', 'x64']]) {
  test(`mocked selection: ${platform}-${arch} forwards arguments and exit status`, () => {
    const result = launch(platform, arch, { child: { status: 27 } });
    assert.equal(result.resolved, `tessbit-${platform}-${arch}/package.json`);
    assert.equal(result.binary, `/installed/node_modules/tessbit-${platform}-${arch}/bin/tessbit`);
    assert.deepEqual(result.args, ['filter', '--mode', 'a b;$(x)', '한글']);
    assert.equal(result.stdio, 'inherit');
    assert.equal(result.status, 27);
    assert.equal(result.stderr, '');
    const dep = require(`../platforms/${platform}-${arch}/package.json`);
    assert.deepEqual(dep.os, [platform]);
    assert.deepEqual(dep.cpu, [arch]);
    assert.equal(dep.version, manifest.optionalDependencies[dep.name]);
  });
}

function recovery(result) {
  assert.equal(result.status, 1);
  assert.match(result.stderr, /macOS arm64 and Linux x64/);
  assert.match(result.stderr, /do not copy node_modules/i);
}

test('mocked unsupported OS/CPU combinations explain support and recovery', () => {
  for (const [os, cpu] of [['win32', 'x64'], ['linux', 'arm64'], ['darwin', 'x64'], ['freebsd', 'x64']]) {
    const result = launch(os, cpu);
    recovery(result);
    assert.match(result.stderr, new RegExp(`unsupported platform ${os}-${cpu}`));
    assert.equal(result.spawned, false);
  }
});

test('mocked missing optional package explains recovery', () => {
  const result = launch('linux', 'x64', { missing: true });
  recovery(result);
  assert.match(result.stderr, /missing platform package tessbit-linux-x64/);
  assert.match(result.stderr, /npm install --include=optional tessbit@0\.1\.0/);
  assert.equal(result.spawned, false);
});

test('mocked missing or non-executable binary explains recovery', () => {
  for (const code of ['ENOENT', 'EACCES', 'ENOEXEC']) {
    const result = launch('darwin', 'arm64', { child: { error: { code } } });
    recovery(result);
    assert.ok(result.stderr.includes(code));
    assert.match(result.stderr, /damaged platform package/);
    assert.match(result.stderr, /npm ci --ignore-scripts --include=optional/);
    assert.match(result.stderr, /all of node_modules/);
    assert.match(result.stderr, /ENOTCACHED/);
  }
});

test('mocked child termination preserves the signal', () => {
  const result = launch('linux', 'x64', { child: { signal: 'SIGTERM', status: null } });
  assert.equal(result.signal, 'SIGTERM');
  assert.equal(result.stderr, '');
});

for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  test(`launcher forwards PID-only ${signal} and waits for the child`, () => {
    const result = launch('linux', 'x64', { received: signal, child: { status: 37 } });
    assert.equal(result.forwarded, signal);
    assert.equal(result.status, 37);
  });
}

test('mocked empty, zeroed or foreign executable fails before spawn with damaged-package recovery', () => {
  for (const [platform, arch, header] of [
    ['darwin', 'arm64', ''], ['linux', 'x64', ''],
    ['darwin', 'arm64', '00000000'], ['linux', 'x64', '00000000'],
    ['darwin', 'arm64', '7f454c46'], ['linux', 'x64', 'cffaedfe'],
  ]) {
    const result = launch(platform, arch, { header });
    recovery(result);
    assert.equal(result.spawned, false);
    assert.match(result.stderr, /damaged platform package/);
    assert.match(result.stderr, new RegExp(`not a ${platform}-${arch} executable`));
    assert.match(result.stderr, /npm ci --ignore-scripts --include=optional/);
  }
});
test('mocked synchronous ENOEXEC on a nonempty executable uses asynchronous error recovery', () => {
  const error = Object.assign(new Error('spawn ENOEXEC'), { code: 'ENOEXEC' });
  const synchronous = launch('darwin', 'arm64', { spawnError: error });
  const asynchronous = launch('darwin', 'arm64', { child: { error } });
  recovery(synchronous);
  assert.equal(synchronous.spawned, true);
  assert.equal(synchronous.stderr, asynchronous.stderr);
  assert.match(synchronous.stderr, /damaged platform package/);
  assert.match(synchronous.stderr, /ENOEXEC/);
  assert.doesNotMatch(synchronous.stderr, /\n\s+at |node:internal/);
});
