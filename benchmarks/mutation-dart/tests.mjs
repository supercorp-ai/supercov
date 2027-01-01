// Read the measured run before the edit replaces it. Use the same attempt
// and role checks as the Dart coverage benchmark, outside the timed command.
import assert from 'node:assert/strict';
import { readArchive } from '../../scripts/speed/archive.mjs';
import { dartSaved } from '../../scripts/speed/dart-results.mjs';

const run = process.argv[2];
assert.match(run, /^run_[0-9a-f]{16}$/);
const entries = readArchive(`.supercov/runs/${run}/evidence.raw.gz`);
const tests = dartSaved(entries, run).map(row => JSON.parse(row));
console.log(JSON.stringify({ run, tests }));
