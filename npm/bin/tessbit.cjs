#!/usr/bin/env node
'use strict';

const { spawn } = require('node:child_process');
const { statSync } = require('node:fs');
const { dirname, join } = require('node:path');
const packages = {
  'darwin-arm64': 'tessbit-darwin-arm64',
  'linux-x64': 'tessbit-linux-x64',
};
const platform = `${process.platform}-${process.arch}`;
const packageName = packages[platform];

function fail(reason, recovery = '') {
  console.error(`tessbit: ${reason}\nSupported environments: macOS arm64 and Linux x64.${recovery ? `\n${recovery}` : ''}\nDo not copy node_modules between OS/CPU combinations.`);
  process.exit(1);
}

if (!packageName) fail(`unsupported platform ${platform}.`);

let binary;
try {
  binary = join(dirname(require.resolve(`${packageName}/package.json`)), 'bin', 'tessbit');
} catch {
  fail(`missing platform package ${packageName}.`,
    `Allow optional dependencies and run: npm install --include=optional tessbit@${require('../package.json').version}\nThis needs the matching package in the configured registry or npm cache. See the tessbit README for local archives and offline recovery.`);
}

function damaged(error) {
  fail(`damaged platform package: cannot execute ${packageName}/bin/tessbit (${error.code ?? error.message}).`,
    'A normal npm install may leave this damaged package unchanged.\nFrom the project with package.json and a matching package-lock.json, run: npm ci --ignore-scripts --include=optional\nThis replaces all of node_modules, not just tessbit. Every dependency needed for this locked install must be available from its registry, cache, or local archive.\nAdd --offline only when every needed dependency is cached or its local archive is accessible; otherwise npm may report ENOTCACHED.\nWithout a matching lockfile, restore the project lockfile or reinstall the project dependencies from their original sources.');
}

let child;
try {
  if (statSync(binary).size === 0) throw new Error('empty executable');
  child = spawn(binary, process.argv.slice(2), { stdio: 'inherit' });
} catch (error) {
  damaged(error);
}
const handlers = new Map(['SIGINT', 'SIGTERM', 'SIGHUP'].map((signal) => {
  const forward = () => child.kill(signal);
  process.on(signal, forward);
  return [signal, forward];
}));
child.once('error', damaged);
child.once('close', (status, signal) => {
  for (const [name, handler] of handlers) process.removeListener(name, handler);
  if (signal) process.kill(process.pid, signal);
  else process.exit(status ?? 1);
});
