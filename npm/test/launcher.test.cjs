'use strict';
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');

const source = readFileSync(join(__dirname, '../bin/tessbit.cjs'), 'utf8');
const manifest = require('../package.json');

function launch(platform, arch, options = {}) {
  const result = { stderr: '', spawned: false };
  const stopped = {};
  const load = (name) => {
    if (name === 'node:path') return require(name);
    if (name === '../package.json') return manifest;
    if (name === 'node:child_process') return {
      spawnSync(binary, args, opts) {
        result.spawned = true;
        result.binary = binary;
        result.args = Array.from(args);
        result.stdio = opts.stdio;
        return options.child ?? { status: 0 };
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
      console: { error: (line) => { result.stderr += `${line}\n`; } },
      process: {
        platform, arch, argv: ['node', 'tessbit', 'filter', '--mode', 'a b;$(x)', '한글'], pid: 123,
        exit: (status) => { result.status = status; throw stopped; },
        kill: (pid, signal) => { result.signal = signal; assert.equal(pid, 123); },
      },
    });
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
  assert.match(result.stderr, /npm install --include=optional tessbit@0\.1\.0/);
  assert.match(result.stderr, /do not copy node_modules/);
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
  assert.equal(result.spawned, false);
});

test('mocked missing or non-executable binary explains recovery', () => {
  for (const code of ['ENOENT', 'EACCES', 'ENOEXEC']) {
    const result = launch('darwin', 'arm64', { child: { error: { code } } });
    recovery(result);
    assert.ok(result.stderr.includes(code));
  }
});

test('mocked child termination preserves the signal', () => {
  const result = launch('linux', 'x64', { child: { signal: 'SIGTERM', status: null } });
  assert.equal(result.signal, 'SIGTERM');
  assert.equal(result.stderr, '');
});
