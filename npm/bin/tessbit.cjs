#!/usr/bin/env node
'use strict';

const { spawnSync } = require('node:child_process');
const { dirname, join } = require('node:path');
const packages = {
  'darwin-arm64': 'tessbit-darwin-arm64',
  'linux-x64': 'tessbit-linux-x64',
};
const platform = `${process.platform}-${process.arch}`;
const packageName = packages[platform];

function fail(reason) {
  console.error(`tessbit: ${reason}\nSupported environments: macOS arm64 and Linux x64.\nReinstall on a supported machine with: npm install --include=optional tessbit@${require('../package.json').version}\nAllow optional dependencies and do not copy node_modules between OS/CPU combinations.`);
  process.exit(1);
}

if (!packageName) fail(`unsupported platform ${platform}.`);

let binary;
try {
  binary = join(dirname(require.resolve(`${packageName}/package.json`)), 'bin', 'tessbit');
} catch {
  fail(`missing platform package ${packageName}.`);
}

const child = spawnSync(binary, process.argv.slice(2), { stdio: 'inherit' });
if (child.error) fail(`cannot execute ${packageName}/bin/tessbit (${child.error.code}).`);
if (child.signal) process.kill(process.pid, child.signal);
else process.exit(child.status);
