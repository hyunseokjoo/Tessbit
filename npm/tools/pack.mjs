import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const [platform, binaryArg, outputArg] = process.argv.slice(2);
if (!['darwin-arm64', 'linux-x64'].includes(platform) || !binaryArg || !outputArg) {
  throw new Error('Usage: node npm/tools/pack.mjs <darwin-arm64|linux-x64> <Rust binary> <archive directory>');
}
const binary = resolve(binaryArg);
const out = resolve(outputArg);
const bytes = readFileSync(binary);
const matches = platform === 'darwin-arm64'
  ? bytes.length >= 8 && bytes.readUInt32LE(0) === 0xfeedfacf && bytes.readUInt32LE(4) === 0x0100000c
  : bytes.length >= 20 && bytes.subarray(0, 4).equals(Buffer.from([0x7f, 0x45, 0x4c, 0x46]))
    && bytes[4] === 2 && bytes[5] === 1 && bytes.readUInt16LE(18) === 62;
if (!matches) throw new Error(`The supplied executable does not match ${platform}`);
const main = JSON.parse(readFileSync(join(root, 'package.json')));
const manifest = JSON.parse(readFileSync(join(root, 'platforms', platform, 'package.json')));
const cargo = readFileSync(join(root, '..', 'Cargo.toml'), 'utf8').match(/^version = "([^"]+)"/m)?.[1];
if (main.version !== cargo || manifest.version !== cargo || main.optionalDependencies[manifest.name] !== cargo) {
  throw new Error('Cargo, npm, and optional dependency versions must match');
}
const stage = mkdtempSync(join(tmpdir(), 'tessbit-pack-'));
try {
  mkdirSync(out, { recursive: true });
  mkdirSync(join(stage, 'bin'));
  writeFileSync(join(stage, 'package.json'), `${JSON.stringify(manifest, null, 2)}\n`);
  copyFileSync(binary, join(stage, 'bin', 'tessbit'));
  chmodSync(join(stage, 'bin', 'tessbit'), 0o755);
  for (const cwd of [stage, root]) {
    const result = spawnSync(process.env.npm_execpath ? process.execPath : 'npm', [
      ...(process.env.npm_execpath ? [process.env.npm_execpath] : []),
      'pack', '--offline', '--ignore-scripts', '--pack-destination', out,
    ], { cwd, stdio: 'inherit' });
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(`npm pack failed (${result.status})`);
  }
} finally {
  rmSync(stage, { recursive: true, force: true });
}
