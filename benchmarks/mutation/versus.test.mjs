import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { joinMutants, readStrykerMutants, strykerDescriptor } from './supercov-join.mjs';
import { compare, compareCommands, report } from './versus.mjs';

test('distinguishes different, missing, ambiguous and undecided verdicts from agreement', () => {
  const mutant = (span, status) => ({ span, status, id: span, mutator: 'BlockStatement', descriptor: '{}', replacement: '{}' });
  const a = [mutant('1', 'NoCoverage'), mutant('2', 'Killed'), mutant('3', 'RuntimeError'), mutant('4', 'Timeout'), mutant('5', 'Killed'), mutant('5', 'Killed')];
  const b = [mutant('1', 'Survived'), mutant('2', 'Survived'), mutant('3', 'Killed'), mutant('4', 'Killed'), mutant('5', 'Killed'), mutant('6', 'Killed')];
  assert.deepEqual(compare(a, b), {
    agree: 2, disagreements: ['2 (StrykerJS Killed, Supercov Survived)'], unresolved: ['3 (StrykerJS RuntimeError, Supercov Killed)'], unmatched: [2, 2], ambiguous: 1,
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
    write(name, 'tests.json', { success: true, numFailedTestSuites: 0, numTotalTests: 1, numFailedTests: 0, testResults: [
      { name: path + '/index.test.ts', assertionResults: [{ fullName: 'relative ' + path, status: 'passed' }] },
    ] });
    if (stryker) {
      write(name, 'stryker-cold.json', { files: { 'src/index.ts': { source: 'true', mutants: [{
        mutatorName: 'BooleanLiteral', replacement: 'false', status: 'Timeout',
        location: { start: { line: 1, column: 1 }, end: { line: 1, column: 5 } },
      }] } } });
    } else {
      verdict(name, 'killed');
    }
  }
  function verdict(name, status, weak = 'unknown') {
    const id = 'src/index.ts:1:1-1:5:BooleanLiteral:false';
    const base = { run: 'a', mutantSet: 'stryker-js@10.1.1' };
    const summary = { mutants: 1, commandExitCode: 0, notRun: {}, killed: 0, timeout: 0, survived: 0,
      noCoverage: 0, equivalent: 0, error: 0, unviable: 0, unplaceable: 0, [status]: 1 };
    write(name, 'supercov-strong.result.json', { ...base, summary });
    write(name, 'supercov-strong.strong-mutation.json', { ...base, mutants: { [id]: { status } } });
    write(name, 'supercov-strong.mutants.jsonl', { id, status: weak, strong: { status, anchor: 'x' } });
    return { ...base, summary };
  }
  return { dir, write, results, verdict };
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

test('matches by edit even if the commands run in different orders or swap two detections', () => {
  const a = { id: 'a', status: 'Killed' };
  const b = { id: 'b', status: 'Survived' };
  assert.deepEqual(compareCommands([a, b], [{ ...b, status: 'NoCoverage' }, { ...a, status: 'Timeout' }]), []);
  assert.equal(compareCommands([a, b], [{ ...b, status: a.status }, { ...a, status: b.status }]).length, 2);
  assert.throws(() => compareCommands([a], [b]), /missing Supercov edit/);
});

test('excludes inconsistent commands and names the changed edit', (t) => {
  const { dir, verdict } = fixture(t);
  verdict('supercov-after-run', 'survived');
  const { markdown, excluded } = report([dir]);
  assert.match(excluded[0], /disagree on detection/);
  assert.match(markdown, /src\/index.ts.*mutants Killed, measure \+ test Survived/);
  assert.doesNotMatch(markdown, /3\.00×/);
});

test('requires saved verdicts, counts and weak evidence to match each export', (t) => {
  const { dir, write, verdict } = fixture(t);
  const name = 'supercov-mutants';
  write(name, 'supercov-strong.strong-mutation.json', { run: 'stale' });
  assert.match(report([dir]).excluded[0], /different saved strong pass/);
  const result = verdict(name, 'killed');
  result.summary.killed = 0;
  write(name, 'supercov-strong.result.json', result);
  assert.match(report([dir]).excluded[0], /wrong killed count/);
  verdict(name, 'killed', 'not-infected');
  assert.match(report([dir]).excluded[0], /contradicts weak evidence/);
  verdict(name, 'killed');
  write(name, 'supercov-strong.mutants.jsonl', { id: 'src/index.ts:1:1-1:5:BooleanLiteral:false', strong: { status: 'survived' } });
  assert.match(report([dir]).excluded[0], /different exported verdict/);
});

test('does not pair the wrong edit when one candidate remains', () => {
  const edit = (value) => ({
    id: 'm-' + value, file: 'a.ts', span: '1:1-1:2', mutator: 'ConditionalExpression',
    descriptor: value, replacement: value, rawReplacement: value,
  });
  const a = edit('true');
  const b = edit('false');
  assert.equal(joinMutants([a], [b]).pairs.length, 0);
  for (const ours of [[a, b], [b, a]]) {
    const { pairs, supercovOnly, strykerOnly } = joinMutants(ours, [b]);
    assert.deepEqual(pairs, [[b, b]]);
    assert.deepEqual(supercovOnly, [a]);
    assert.deepEqual(strykerOnly, []);
  }
  const duplicate = { ...a, id: 'another' };
  const collision = joinMutants([a, duplicate], [a, b]);
  assert.equal(collision.pairs.length, 0);
  assert.deepEqual(collision.ambiguous, [a.id, duplicate.id]);
  assert.deepEqual(collision.strykerOnly, [a, b]);
});

test('preserves operators between comments and identifies typed method calls', () => {
  const replacement = 'a === 1 /* ignored && */ || a === 2 /* end */';
  const location = { start: { line: 1, column: 1 }, end: { line: 1, column: 7 } };
  const [edit] = readStrykerMutants({ files: {
    'a.ts': { source: 'a && b', mutants: [{ mutatorName: 'LogicalOperator', replacement, location }] },
  } });
  assert.match(edit.replacement, /\|\|a===2$/);
  assert.equal(strykerDescriptor('LogicalOperator', '', replacement), '||');
  assert.equal(strykerDescriptor('LogicalOperator', '', 'a // ||\n && b'), '&&');
  assert.equal(strykerDescriptor('MethodExpression', 'items.filter<string>(test)', 'items'), 'removed');
});

test('keeps spaces in strings and patterns and tolerates JavaScript string escapes', () => {
  const a = { id: 'pattern', mutator: 'Regex', replacement: '/ab/', descriptor: 'a b', rawReplacement: '/a b/' };
  const b = { ...a, rawReplacement: '/ab/' };
  const blank = { mutator: 'StringLiteral', replacement: '""', descriptor: 'empty', rawReplacement: '""' };
  assert.equal(joinMutants([blank], [{ ...blank, rawReplacement: '" "' }]).pairs.length, 0);
  assert.equal(joinMutants([a], [b]).pairs.length, 0);
  assert.equal(joinMutants([a], [{ ...b, rawReplacement: '"a b"' }]).pairs.length, 1);
  assert.equal(joinMutants([a], [{ ...b, rawReplacement: '"\\x41"' }]).pairs.length, 0);
});

test('rejects a changed replacement under an unchanged Supercov ID', () => {
  const first = { id: 'a', status: 'Killed', rawReplacement: 'a + b' };
  assert.throws(() => compareCommands([first], [{ ...first, rawReplacement: 'a - b' }]), /different replacement/);
});

test('rejects a baseline file that failed before registering any assertions', (t) => {
  const { dir, write } = fixture(t);
  const name = 'stryker-cold';
  for (const failure of [{ success: false }, { numFailedTestSuites: 1 }, { suite: 'failed' }]) {
    write(name, 'tests.json', { success: true, numFailedTestSuites: 0, numTotalTests: 1, numFailedTests: 0,
      ...failure, testResults: [
        { name: 'one.ts', status: 'passed', assertionResults: [{ fullName: 'one', status: 'passed' }] },
        { name: 'two.ts', status: failure.suite ?? 'passed', assertionResults: [] },
      ] });
    assert.match(report([dir]).excluded[0], /failed baseline suite/);
  }
});
