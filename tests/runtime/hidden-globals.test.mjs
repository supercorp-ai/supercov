import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

const runtime = JSON.stringify(pathToFileURL(resolve(import.meta.dirname, '../../runtime/javascript/runtime.mjs')).href);
// What a process that runs `source` prints.
function said(source) {
  const ran = spawnSync(process.execPath, ['--input-type=module', '-e', source], { encoding: 'utf8' });
  assert.equal(ran.status, 0, ran.stderr);
  return JSON.parse(ran.stdout.trim().split('\n').at(-1));
}

// Mocha's --check-leaks fails a test whose run adds an enumerable key to the
// global object. Supercov's runtime first sets some of its globals while a
// test runs: none of them may show among those keys, nor among those of
// `process`, which the runtime is on as well.
test("the runtime's globals never show among the global object's keys", () => {
  const { added, testId, phaseId } = said(`
    const listed = () => [...Object.keys(globalThis), ...Object.keys(process)];
    const before = new Set(listed());
    // One that is there keeps its value.
    globalThis.__SUPERCOV_PHASE_ID__ = 'a phase';
    const runtime = await import(${runtime});
    runtime.resetCoverage('a test');
    runtime.activateCoverageScope('a scope');
    runtime.coverageHit('a point');
    runtime.activateCoverageScope(undefined);
    const added = listed().filter(key => !before.has(key));
    if (process.__SUPERCOV_DIRECT_RUNTIME__ === undefined) throw new Error('not on process');
    console.log(JSON.stringify({ added, testId: globalThis.__SUPERCOV_MCDC_TEST_ID__, phaseId: globalThis.__SUPERCOV_PHASE_ID__ }));
  `);
  assert.deepEqual(added.filter(key => key.startsWith('__SUPERCOV_')), []);
  // Still set and read as before.
  assert.equal(testId, 'a test');
  assert.equal(phaseId, 'a phase');
});

// Where no `import` reaches, that object is the runtime: to a program's files,
// and to the files of Supercov's that Node loads as CommonJS.
test('the runtime on the global object has all that the runtime exports', () => {
  const { exported, there, other } = said(`
    const runtime = await import(${runtime});
    const there = globalThis.__SUPERCOV_DIRECT_RUNTIME__;
    const exported = Object.keys(runtime);
    console.log(JSON.stringify({ exported, there: Object.keys(there), other: exported.filter(name => runtime[name] !== there[name]) }));
  `);
  assert.deepEqual(there.sort(), exported.sort());
  assert.deepEqual(other, []);
});
