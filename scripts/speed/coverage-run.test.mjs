import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { recordedRun, runIds, runTimings, savedSuite } from './coverage-run.mjs';

test('individual cases must match even when runner totals stay the same', () => {
  const summary = { tests: 2, setups: 1, testOutcomes: { passed: 1, skipped: 1 } };
  const one = { id: 'one::reads', name: 'reads', outcome: 'passed', provenance: { runner: 'unity', kind: 'unit' } };
  const two = { ...one, id: 'two::reads', outcome: 'skipped' };
  const setup = { ...one, id: 'one::setup', name: 'setup' };
  const saved = (a, b) => savedSuite([a, b, setup], summary);
  const expected = saved(one, two);
  assert.deepEqual(saved(two, one), expected);
  assert.notDeepEqual(saved({ ...one, id: 'other::reads' }, two), expected);
  assert.notDeepEqual(saved({ ...one, name: 'writes' }, two), expected);
  assert.notDeepEqual(saved({ ...one, outcome: 'skipped' }, { ...two, outcome: 'passed' }), expected);
  assert.throws(() => saved(one, { ...two, id: one.id }), /duplicate/);
  assert.throws(() => saved({ ...one, id: '' }, two), /missing/);
  assert.throws(() => saved(one, { ...two, outcome: 'failed' }), /outcome/);
  assert.throws(() => savedSuite([one, two], summary), /incomplete/);
  assert.throws(() => saved(one, { ...two, outcome: 'passed' }));
});

test('Python and Ruby background work is separate from tests regardless of the name', () => {
  const summary = { tests: 1, setups: 0, testOutcomes: { passed: 1, skipped: 0 } };
  for (const runner of ['pytest', 'minitest']) {
    const real = { id: 'real', name: 'background', outcome: 'passed', provenance: { runner, kind: 'unit' } };
    const other = { id: 'other', name: real.name, outcome: 'unknown', provenance: { runner, kind: 'background' } };
    assert.deepEqual(savedSuite([other, real], summary), savedSuite([real], summary));
    assert.throws(() => savedSuite([other], summary));
    assert.throws(() => savedSuite([{ ...real, outcome: 'unknown' }], summary), /outcome/);
  }
});

const timings = {
  initializationMs: 0.1, workspacePreparationMs: 11, adapterSetupMs: 11.599999999999998,
  instrumentedBuildMs: 0, testCommandMs: 79, evidencePublicationMs: 7.9,
};
const metadata = { timings, durationMs: 115.4 };
const report = '[supercov] timings initialization=0.1ms workspace=11ms setup=11.6ms build=-0ms tests=79ms evidence=7.9ms publication=2ms total=117.4ms';
const first = 'run_10a0000000000000';
const second = 'run_20b0000000000000';
const announcement = (id) => `[coverage] evidence: /project path/.supercov/runs/${id}/evidence.raw.gz`;

function checkout(t) {
  const dir = mkdtempSync(join(tmpdir(), 'supercov-speed-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const publish = (name, id = name) => {
    const path = join(dir, '.supercov', 'runs', name);
    mkdirSync(path, { recursive: true });
    writeFileSync(join(path, 'run.json'), JSON.stringify({ ...metadata, id }));
    return path;
  };
  return { dir, publish };
}

test('a command must publish its own run even when an older run still validates', (t) => {
  const { dir, publish } = checkout(t);
  const empty = runIds(dir);
  const old = publish(first);
  assert.equal(recordedRun(dir, empty, announcement(first)).run, first);
  const earlier = runIds(dir);
  assert.throws(() => recordedRun(dir, earlier, announcement(first)), /found 0/);
  const fresh = publish(second);
  utimesSync(fresh, 1, 1);
  utimesSync(old, 2, 2);
  assert.equal(recordedRun(dir, earlier, announcement(second)).run, second);
  utimesSync(old, 1, 1);
  assert.equal(recordedRun(dir, earlier, '').run, second);
  assert.throws(() => recordedRun(dir, empty, announcement(second)), /found 2/);
});

test('the run directory, saved ID and reported path must agree', (t) => {
  const { dir, publish } = checkout(t);
  const earlier = runIds(dir);
  publish(first, second);
  assert.throws(() => recordedRun(dir, earlier, announcement(first)), /different ID/);
  publish(first);
  assert.throws(() => recordedRun(dir, earlier, announcement(second)), /different coverage evidence/);
  assert.throws(() => recordedRun(dir, earlier, announcement(first) + '\n' + announcement(second)), /different coverage evidence/);
  const windows = announcement(second).replaceAll('/', '\\');
  assert.throws(() => recordedRun(dir, earlier, windows + '\r\n'), /different coverage evidence/);
});

test('publication time is separate from writing the evidence and from the external timer', (t) => {
  const { dir, publish } = checkout(t);
  const earlier = runIds(dir);
  publish(first);
  const text = `${announcement(first)}\r\n${report}\r\n`;
  assert.deepEqual(recordedRun(dir, earlier, text), {
    run: first, timings: { ...timings, publicationMs: 2, commandMs: 117.4 },
  });
  assert.equal(runTimings({ ...metadata, durationMs: 115.3 }, report).publicationMs, 2);
});

test('ambiguous or incompatible timing lines leave the saved phases alone', () => {
  assert.equal(runTimings({}, report), undefined);
  for (const text of [
    '', report + '\n' + report, report.replace('setup=11.6', 'setup=11.7'),
    report.replace('tests=', 'build='), report.replace('total=117.4', 'total=117.8'),
    report.replace('publication=2', 'publication=-2'), report.replace('2ms total', '2s total'),
    report.replace('publication=2ms ', ''), report + ' extra=10ms',
  ]) assert.deepEqual(runTimings(metadata, text), timings, text);
  assert.deepEqual(runTimings({ timings }, report), timings);
});
