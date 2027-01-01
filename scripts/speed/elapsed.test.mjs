import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { join } from 'node:path';
import test from 'node:test';

const elapsed = join(import.meta.dirname, 'elapsed.mjs');
const run = (...args) => spawnSync(process.execPath, [elapsed, ...args], { encoding: 'utf8' });

test('diagnostic timestamps keep both streams, argument boundaries and the last partial line', () => {
  const result = run('bash', '-c', 'echo "$1"; echo next >&2; printf last', 'test', 'two words');
  assert.equal(result.status, 0, result.stderr);
  const rows = result.stdout.trimEnd().split('\n');
  const stamp = /^\d+\.\d{6} /;
  assert.deepEqual(rows.map((line) => line.replace(stamp, '')), ['two words', 'next', 'last']);
  const times = rows.map((line) => Number.parseFloat(line));
  assert.ok(times[0] <= times[1] && times[1] <= times[2]);
});

test('a failed diagnostic command fails the trace', () => {
  assert.equal(run('bash', '-c', 'exit 7').status, 7);
  assert.equal(run('missing-supercov-diagnostic-command').status, 127);
});
