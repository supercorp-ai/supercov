import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { compare, report } from './versus.mjs';

test('distinguishes different, missing, ambiguous and undecided verdicts from agreement', () => {
  const mutant = (span, status) => ({ span, status, id: span, mutator: 'BlockStatement', descriptor: '{}', replacement: '{}' });
  const a = [mutant('1', 'NoCoverage'), mutant('2', 'Killed'), mutant('3', 'RuntimeError'), mutant('4', 'Timeout'), mutant('5', 'Killed'), mutant('5', 'Killed')];
  const b = [mutant('1', 'Survived'), mutant('2', 'Survived'), mutant('3', 'Killed'), mutant('4', 'Killed'), mutant('5', 'Killed'), mutant('6', 'Killed')];
  assert.deepEqual(compare(a, b), {
    agree: 2, disagreements: ['2 (StrykerJS Killed, Supercov Survived)'], undecided: 1, unmatched: [2, 2], ambiguous: 1,
  });
});

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), 'mutation-report-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const write = (name, file, value) => writeFileSync(join(dir, name, file), JSON.stringify(value));
  const results = {};
  for (const name of ['stryker-cold', 'supercov-mutants', 'supercov-after-run']) {
    mkdirSync(join(dir, name));
    const stryker = name === 'stryker-cold';
    const phases = ['tests', ...(stryker ? [name] : name === 'supercov-mutants' ? ['supercov-strong'] : ['supercov-measure', 'supercov-strong'])];
    results[name] = {
      project: 'defu', commit: 'abc', machine: { cpus: 4 }, versions: { node: '24', supercov: '1', stryker: '2' },
      scenario: stryker ? name : 'supercov-cold', variant: name === 'supercov-mutants' ? 'first' : null,
      phases: phases.map((phase) => ({ name: phase, exitCode: 0, wallS: stryker ? 6 : 2 })),
    };
    write(name, 'result.json', results[name]);
    const path = `/tmp/${name}/mutation-bench/defu`;
    write(name, 'tests.json', { numTotalTests: 1, numFailedTests: 0, testResults: [
      { name: path + '/index.test.ts', assertionResults: [{ fullName: 'relative ' + path, status: 'passed' }] },
    ] });
    if (stryker) {
      write(name, 'stryker-cold.json', { files: { 'src/index.ts': { source: 'true', mutants: [{
        mutatorName: 'BooleanLiteral', replacement: 'false', status: 'Timeout',
        location: { start: { line: 1, column: 1 }, end: { line: 1, column: 5 } },
      }] } } });
    } else {
      write(name, 'supercov-strong.result.json', { summary: { mutants: 1, commandExitCode: 0, notRun: {} } });
      write(name, 'supercov-strong.mutants.jsonl', { id: 'src/index.ts:1:1-1:5:BooleanLiteral:false', strong: { status: 'killed' } });
    }
  }
  return { dir, write, results };
}

test('charges both phases for the measured path and ignores checkout paths in test names', (t) => {
  const { dir } = fixture(t);
  const { markdown, excluded } = report([dir]);
  assert.deepEqual(excluded, []);
  assert.match(markdown, /6\.00 s \| 2\.00 s \| 3\.00×/);
  assert.match(markdown, /6\.00 s \| 4\.00 s \| 1\.50×/);
});

test('excludes timeouts, missing phases, truncated lists and mismatched workloads', (t) => {
  const { dir, write, results } = fixture(t);
  for (const change of [
    (r) => { r.phases.at(-1).exitCode = null; },
    (r) => r.phases.splice(1, 1),
    (r) => { r.commit = 'xyz'; },
    (r) => { r.machine.cpus++; },
  ]) {
    const run = structuredClone(results['supercov-after-run']);
    change(run);
    write('supercov-after-run', 'result.json', run);
    assert.equal(report([dir]).excluded.length, 1);
    assert.doesNotMatch(report([dir]).markdown, /3\.00×/);
  }
  write('supercov-after-run', 'result.json', results['supercov-after-run']);
  write('supercov-after-run', 'supercov-strong.result.json', { summary: { mutants: 2, commandExitCode: 0, notRun: {} } });
  assert.match(report([dir]).markdown, /incomplete or out-of-scope/);
});
