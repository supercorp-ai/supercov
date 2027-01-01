import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { answerPaths, evidenceName, fixtureScope } from './answer-paths.mjs';
import { answerOrder } from './answer-order.mjs';
import { readAnswers } from './canonical.mjs';
import { answerChunks } from './write-answers.mjs';

test('large answers keep every byte of the single-string representation', () => {
  const events = Array.from({ length: 3000 }, (_, i) => ({ id: i, scope: { phase: 'test\n"🧪"', empty: [], absent: undefined } }));
  const answers = { empty: {}, evidence: { 'file"1': events, 'file\n2': [undefined, null, false, 0] }, absent: undefined };
  const chunks = [...answerChunks(answers)];
  assert.ok(chunks.length > 2);
  assert.equal(chunks.join(''), JSON.stringify(answers, null, 1) + '\n');
});

test('the reader preserves nested records, escape sequences and numeric keys at chunk boundaries', () => {
  const record = {
    text: 'a newline\n"🧪"\u2028brackets [ } { ] and an escaped quote \\"',
    id: 'python-phase:0123456789abcdef',
    sub: { 'file"1': ['\\', 1, null, false, 0] },
    hit: 'x'.repeat(70000),
  };
  const expected = { ...record, id: 'python-phase:ID' };
  const answers = { empty: {}, evidence: { 'a.jsonl': [record, [], [record], true, null, '}', 0], other: {} } };
  const chunks = [...answerChunks(answers)];
  assert.ok(chunks.length > 2);
  assert.deepEqual(readAnswers(Buffer.from(chunks.join(''))), {
    empty: {}, evidence: { 'a.jsonl': [expected, [], [expected], true, null, '}', 0], other: {} },
  });
  const sparse = '{"a":{"b":{"10":[[2]],"2":{"z":4},"0":1,"__proto__":[3]}}}';
  assert.deepEqual(readAnswers(Buffer.from(sparse)), JSON.parse(sparse));
});

test('bad syntax within or between records fails the comparison', () => {
  for (const records of ['[{"id":}]', '[{} {}]', '[{}', '[[],]', '[{]]', '["unterminated]']) {
    assert.throws(() => readAnswers(Buffer.from(`{"evidence":{"file":${records}}}`)), SyntaxError);
  }
});

test('decision values, condition order, source positions and probe table indexes are significant', () => {
  for (const [field, entries] of [
    ['values', [true, null, false]],
    ['conditions', [{ source: 'z' }, { source: 'a' }]],
    ['witness', [{ outcome: true }, { outcome: false }]],
    ['points', ['z', 'a']],
    ['decisions', ['z', 'a']],
    ['server/attempts/a.jsonl', [{ type: 'values', scope: { phase: 'test' } }, { type: 'hit' }]],
    ['server/background/b.jsonl', [{ type: 'values' }, { type: 'hit' }]],
    ['start', [23, 12]],
    ['end', [23, 14]],
  ]) {
    assert.deepEqual(answerOrder(field, entries), entries);
    assert.notDeepEqual(answerOrder(field, entries.toReversed()), entries);
  }
  assert.deepEqual(answerOrder('hits', ['b', 'a', 'a']), ['a', 'a', 'b']);
  assert.deepEqual(answerOrder('results.jsonl', [{ test: 'z' }, { test: 'a' }]), [{ test: 'a' }, { test: 'z' }]);
});

test('canonical comparison distinguishes a swapped MC/DC vector after reordering tests', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'supercov-answers-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const files = ['left', 'right'].map(name => join(dir, name + '.json'));
  const check = () => spawnSync(process.execPath, [join(import.meta.dirname, 'canonical-answers.mjs'), ...files], { encoding: 'utf8' });
  const a = { test: 'a', vector: { outcome: true, values: [true, false] } };
  const b = { test: 'b', vector: { outcome: false, values: [false, null] } };
  writeFileSync(files[0], JSON.stringify({ results: [a, b] }));
  writeFileSync(files[1], JSON.stringify({ results: [b, a] }));
  assert.equal(check().status, 0);
  a.vector.values.reverse();
  writeFileSync(files[1], JSON.stringify({ results: [b, a] }));
  const changed = check();
  assert.equal(changed.status, 1);
  assert.match(changed.stdout, /DIFFER/);
});

test('PHPUnit fixture names compare across checkouts but distinguish files and cases', () => {
  const phase = 'testParse with data set "tmp/build/test/a.test#2"#call';
  const scrub = value => answerPaths(value, '/tmp/build');
  const expected = 'testParse with data set "PROJECT_RELATIVE/test/a.test#2"#call';
  assert.equal(scrub(phase), expected);
  assert.equal(answerPaths(phase.replace('build', 'other'), '/tmp/other'), expected);
  assert.notEqual(scrub(phase.replace('a.test', 'b.test')), expected);
  assert.notEqual(scrub(phase.replace('#2', '#1')), expected);
  assert.notEqual(scrub(phase.replace('tmp', '/tmp')), expected);
  const elsewhere = phase.replace('build', 'build2');
  assert.equal(scrub(elsewhere), elsewhere);
  assert.equal(scrub('user text tmp/build/test/a.test'), 'user text tmp/build/test/a.test');
  assert.equal(scrub('/tmp/build/.supercov/workspaces/workspace/a'), 'PROJECTWORKSPACE');
});

test('a checkout-specific fixture key must identify the original test', () => {
  const scope = {
    workerId: '.',
    testId: '.::testParse with data set "tmp/build/test/a.test#2"',
    testKey: 'owned-test:d881be0381ae33b7ed32ecec',
  };
  const expected = 'owned-test:1026d24b26c22c38f556ef52';
  assert.equal(fixtureScope(scope, '/tmp/build').testKey, expected);
  const other = { ...scope, testId: scope.testId.replace('build', 'other'), testKey: 'owned-test:4687f9b251d0e39493fdc747' };
  assert.equal(fixtureScope(other, '/tmp/other').testKey, expected);
  assert.throws(() => fixtureScope({ ...other, testKey: scope.testKey }, '/tmp/other'), /identify its fixture/);
  assert.equal(fixtureScope(scope, '/elsewhere'), scope);
  assert.equal(fixtureScope({}, '/tmp/build').testKey, undefined);
});

test('JUnit File parameters retain the fixture, case and verified key across copies', () => {
  const scope = {
    workerId: '.',
    testId: '.::Test#parse(File)#[1] /tmp/build/.supercov/workspaces/workspace/build/target/a b.txt',
    testKey: 'owned-test:89ec9b6a88be54981611bb3d',
  };
  const expected = '.::Test#parse(File)#[1] PROJECTWORKSPACE/target/a b.txt';
  const other = {
    ...scope,
    testId: scope.testId.replaceAll('build', 'other'),
    testKey: 'owned-test:2d51de54ae3dc11ee273afe5',
  };
  assert.equal(answerPaths(scope.testId, '/tmp/build'), expected);
  assert.equal(answerPaths(other.testId, '/tmp/other'), expected);
  assert.equal(answerPaths(scope.testId + '#call', '/tmp/build'), expected + '#call');
  assert.equal(fixtureScope(scope, '/tmp/build').testKey, 'owned-test:7eb11a55b7320644fe87c2d0');
  assert.equal(fixtureScope(other, '/tmp/other').testKey, fixtureScope(scope, '/tmp/build').testKey);
  for (const testId of [scope.testId.replace('a b', 'x b'), scope.testId.replace('[1]', '[2]')]) {
    assert.notEqual(answerPaths(testId, '/tmp/build'), expected);
    assert.throws(() => fixtureScope({ ...scope, testId }, '/tmp/build'), /identify its fixture/);
  }
  assert.equal(fixtureScope(scope, '/tmp/other'), scope);
  const external = { ...scope, testId: scope.testId.replace('build/target', 'foreign/target') };
  assert.equal(fixtureScope(external, '/tmp/build'), external);
});

test('Mocha records keep their test identity across random journal filenames', () => {
  const name = 'mocha.mcdc.jsonl';
  assert.equal(evidenceName('mocha-PID-2fe63f93-0.mcdc.jsonl'), name);
  assert.equal(evidenceName('mocha-PID-0-1a.mcdc.jsonl'), name);
  for (const path of ['mocha-shard-1-0.mcdc.jsonl', 'server/mocha-PID-0-1.mcdc.jsonl',
    'mocha-PID-extra-0.mcdc.jsonl', 'mocha-PID-0-1.jsonl', 'mocha.mcdc.jsonl']) {
    assert.equal(evidenceName(path), path);
  }
  assert.equal(evidenceName('node_test-PID-1.mcdc.jsonl'), 'node_test.mcdc.jsonl');
  assert.equal(evidenceName('vitest-worker-PID-1.mcdc.jsonl'), 'vitest-worker.mcdc.jsonl');
});
