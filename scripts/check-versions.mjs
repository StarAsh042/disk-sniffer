#!/usr/bin/env node
// Check that package.json, src-tauri/Cargo.toml, src-tauri/tauri.conf.json and
// CHANGELOG.md agree on the release version, optionally against a git tag.
import { readFileSync, existsSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
let tag = null;
for (let i = 0; i < args.length; i++) {
  if (args[i] === '--tag') {
    tag = args[++i] ?? '';
  } else if (args[i].startsWith('--tag=')) {
    tag = args[i].slice('--tag='.length);
  } else {
    console.error(`Unknown argument: ${args[i]}`);
    console.error('Usage: node scripts/check-versions.mjs [--tag vX.Y.Z]');
    process.exit(2);
  }
}

const errors = [];
function read(rel) {
  const path = resolve(root, rel);
  if (!existsSync(path)) {
    errors.push(`missing file: ${rel}`);
    return null;
  }
  return readFileSync(path, 'utf8');
}

let packageVersion = null;
const pkgText = read('package.json');
if (pkgText) {
  try { packageVersion = JSON.parse(pkgText).version ?? null; }
  catch (e) { errors.push(`package.json: invalid JSON (${e.message})`); }
}

let cargoVersion = null;
const cargoText = read('src-tauri/Cargo.toml');
if (cargoText) {
  let inPackage = false;
  for (const line of cargoText.split(/\r?\n/)) {
    if (/^\s*\[/.test(line)) inPackage = line.trim() === '[package]';
    else if (inPackage) {
      const match = line.match(/^\s*version\s*=\s*"([^"]+)"/);
      if (match) { cargoVersion = match[1]; break; }
    }
  }
  if (!cargoVersion) errors.push('src-tauri/Cargo.toml: [package] version not found');
}

let tauriVersion = null;
const tauriText = read('src-tauri/tauri.conf.json');
if (tauriText) {
  try { tauriVersion = JSON.parse(tauriText).version ?? null; }
  catch (e) { errors.push(`src-tauri/tauri.conf.json: invalid JSON (${e.message})`); }
}

let changelogHasVersion = false;
const changelogText = read('CHANGELOG.md');
if (changelogText && packageVersion) {
  changelogHasVersion = changelogText.split(/\r?\n/).some((line) =>
    line.startsWith(`## [${packageVersion}]`) && !line.startsWith('## [Unreleased]'));
  if (!changelogHasVersion) errors.push(`CHANGELOG.md: missing ## [${packageVersion}] section`);
}

for (const [name, value] of Object.entries({
  'package.json': packageVersion,
  'src-tauri/Cargo.toml': cargoVersion,
  'src-tauri/tauri.conf.json': tauriVersion,
})) {
  if (!value) errors.push(`${name}: version not found`);
  else if (packageVersion && value !== packageVersion) {
    errors.push(`${name}: version ${value} != package.json ${packageVersion}`);
  }
}

if (tag !== null) {
  const tagVersion = tag.replace(/^v/, '');
  if (!tagVersion) errors.push('--tag: empty tag');
  else if (tagVersion !== packageVersion) {
    errors.push(`git tag ${tag} (${tagVersion}) != package.json ${packageVersion}`);
  }
}

console.log(`package.json=${packageVersion ?? 'missing'} Cargo.toml=${cargoVersion ?? 'missing'} tauri.conf.json=${tauriVersion ?? 'missing'} CHANGELOG=${changelogHasVersion ? packageVersion : 'missing'}` + (tag !== null ? ` tag=${tag}` : ''));
if (errors.length) {
  for (const err of errors) console.error(`ERROR: ${err}`);
  process.exit(1);
}
console.log('Versions are consistent.');
