import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { compareSamples } from './compare-samples.mjs';
import { allPages } from './query-pages.mjs';
import { rustGroups, rustSaved } from './rust-results.mjs';
import { allMutants } from './mutant-pages.mjs';
import { failedCommands, goPackages, goResults, goSaved, goTopLevel, junitCounts, kinds, languageOf, score, testCounts } from './coverage-score.mjs';
import { report } from './coverage-summary.mjs';

const samples = [...kinds, 'second'].flatMap((kind) =>
  [1, 3].flatMap((seconds, round) =>
    ['plain', 'native', 'supercov'].map((variant) => ({ kind, variant, round, seconds, status: 0, run: 'r1' }))));
const swift = (n) => [
  ...Array.from({ length: n }, (_, i) => `✔ Test test${i}() passed after 0.1 seconds.`),
  `✔ Test run with ${n} tests in 4 suites passed after 0.1 seconds.`,
].join('\n');
const summary = (changes = {}) => '$ supercov runs r1 --json\nexit 0\n' + JSON.stringify({
  command: 'coverage.summary', ok: true, data: {
    run: 'r1', valid: true, stale: false, testExitCode: 0,
    measurement: { complete: true, evidenceCorruptions: 0, blocking: 0 },
    tests: 7, testOutcomes: { passed: 7, skipped: 0, todo: 0, failed: 0, flaky: 0, timedOut: 0, interrupted: 0, unknown: 0, unstarted: 0 },
    coverage: { lines: { covered: 1 } }, ...changes,
  },
});
const logs = (log) => (name) => name.endsWith('-first-query') ? summary() : log(name);
const goLogs = (log) => logs((name) => name === 'verify-plain' ? [
  '{"Action":"fail","Package":"a","Test":"TestA/inner"}',
  '{"Action":"pass","Package":"a","Test":"TestA"}',
  '{"Action":"pass","Package":"a","Test":"TestB"}',
  '{"Action":"pass","Package":"a"}',
  '{"Action":"skip","Package":"b","Test":"TestC"}',
  '{"Action":"pass","Package":"b"}',
  '{"Action":"skip","Package":"c"}',
].join('\n') : log(name));
const libtest = [
  'test one ... ok', 'test two - should panic ... ok', 'test three ... ignored, requires nightly',
  'test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out',
].join('\n');
const evaluate = (runs, log = () => swift(7)) => score('swift-log', 'log.swift', runs, logs(log));

test('the target is separate for languages that share an adapter', () => {
  assert.equal(languageOf('jvm-project', 'Util.kt'), 'Kotlin');
  assert.equal(languageOf('jvm-project', 'Util.java'), 'Java');
  assert.equal(languageOf('js-a', 'a.ts'), 'TypeScript');
  assert.equal(languageOf('js-a', 'a.js'), 'JavaScript');
  assert.equal(languageOf('cpp-a', 'a.c'), 'C');
  assert.equal(languageOf('cpp-a', 'a.hpp'), 'C++');
  assert.equal(languageOf('dart-flutter-a', 'a.dart'), 'Flutter');
});

test('both Swift runners count, including multiple test bundles', () => {
  const xctest = "Executed 2 tests, with 0 failures\nTest Suite 'All tests' passed at 09:00\n  Executed 129 tests, with 0 failures";
  assert.deepEqual(testCounts('swift-a', xctest + '\n' + swift(0)), [129, 0, 0, 0]);
  assert.deepEqual(testCounts('swift-a', xctest + '\n' + xctest + '\n' + swift(6)), [258, 0, 0, 6]);
  assert.deepEqual(testCounts('swift-a', swift(177) + '\n' + swift(10)), [0, 0, 0, 187]);
  assert.match(evaluate(samples, (id) => swift(id === 'edited-1-supercov' ? 0 : 7)).reason, /counts/);
  assert.match(evaluate(samples, () => swift(0)).reason, /counts/);
});

test('Swift compares completed tests within each bundle, including repeated display names and parameter counts', () => {
  const first = swift(4).replace('test1()', 'test0()').replace('test2()', '"different inputs" with 4 test cases');
  const second = swift(3);
  const plain = first + '\n' + second;
  const check = (changed) => evaluate(samples, (id) => id === 'second-0-native' ? changed : plain);
  const reordered = first.split('\n');
  reordered.unshift(reordered.splice(2, 1)[0]);
  assert.equal(check(second + '\n' + reordered.join('\n').replace('0.1', '0.2')).reason, undefined);
  for (const changed of [
    plain.replace('test0()', 'test4()'),
    plain.replace('4 test cases', '3 test cases'),
    plain.replace(/^[^\n]+\n/, ''),
    first.replace('test3()', 'test1()') + '\n' + second.replace('test1()', 'test3()'),
    plain + '\n✔ Test extra() passed after 0.1 seconds.',
  ]) assert.match(check(changed).reason, /Swift.*second round 0/);
  assert.match(evaluate(samples, () => plain.replace(/^[^\n]+\n/, '')).reason, /Swift/);
});

test('XCTest outcomes must agree by name even when every total is unchanged', () => {
  const bundle = [
    "Test Case 'Class.a' passed (0.01 seconds)",
    "Test Case 'Class.b' skipped (0.0 seconds)",
    "Test Suite 'All tests' passed at 09:00",
    '  Executed 2 tests, with 1 test skipped and 0 failures',
    swift(5),
  ].join('\n');
  const run = (log) => score('swift-example', '', samples, (name) =>
    name.endsWith('-first-query') ? outcomes(6, 1) : log(name));
  assert.equal(run(() => bundle).reason, undefined);
  for (const changed of [
    bundle.replace('Class.a', 'Class.b'),
    bundle.replace(/Class\.[ab]/g, (name) => name === 'Class.a' ? 'Class.b' : 'Class.a'),
    bundle.replace('skipped (', 'passed ('),
    bundle.replace('passed (', 'failed ('),
  ]) assert.match(run((name) => name.startsWith('edited-1-') ? changed : bundle).reason, /Swift.*edited round 1/);
});

test('runner totals include all processes and skipped tests', () => {
  const result = 'test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out';
  assert.deepEqual(testCounts('rust-a', result + '\n' + result), [4, 0, 2, 0, 0]);
  assert.deepEqual(testCounts('python-a', '851 passed, 1 skipped in 1.23s'), [851, 1, 0]);
  assert.deepEqual(testCounts('ruby-a', '813 runs, 1957 assertions, 0 failures, 0 errors, 0 skips'), [813, 1957, 0, 0, 0]);
  assert.deepEqual(testCounts('php-a', 'Tests: 1405, Assertions: 3073, Skipped: 5, Incomplete: 1.'), [1405, 3073, 5, 1]);
  assert.deepEqual(testCounts('cpp-a', '100% tests passed, 0 tests failed out of 22'), [0, 22]);
  assert.deepEqual(testCounts('csharp-a', 'Failed: 0, Passed: 9, Skipped: 1, Total: 10'), [0, 9, 1, 10]);
  assert.deepEqual(testCounts('dart-a', '🎉 277 tests passed, 3 skipped.'), [277, 3]);
  assert.deepEqual(testCounts('js-a', ' Tests  42 passed | 5 skipped (47)'), [0, 42, 5]);
  assert.deepEqual(testCounts('js-semver', '    ok 1 - a\nok 1 - file.js'), [2, 1]);
});

test('no speed from a failed, partial or duplicated comparison', () => {
  const failed = samples.map((run, i) => i === 1 ? { ...run, status: 2 } : run);
  assert.match(evaluate(failed).reason, /native exited 2/);
  assert.match(evaluate(samples.slice(1)).reason, /incomplete/);
  assert.match(evaluate([...samples, samples[0]]).reason, /duplicate/);
  assert.match(evaluate([...samples, { ...samples[0], variant: 'before' }]).reason, /incomplete/);
  assert.match(evaluate(samples, (id) => swift(id === 'second-0-native' ? 1 : 7)).reason, /counts/);
  assert.match(score('swift-log', '', samples, () => swift(7), { cold: 3 }).reason, /expected 3 cold/);
  assert.match(evaluate(samples, () => '').reason, /counts/);
  assert.match(score('cpp-a', 'a.cpp', samples, logs(() => '')).reason, /CTest/);
});

test('a timed suite cannot lose its summary or change between rounds', () => {
  assert.match(evaluate(samples, (id) => id === 'second-0-native' ? '' : swift(7)).reason, /counts.*second round 0/);
  assert.match(evaluate(samples, (id) => id.startsWith('edited-1-') ? '' : swift(7)).reason, /counts.*edited round 1/);
  assert.match(evaluate(samples, (id) => id.startsWith('cold-0-') ? '' : swift(7)).reason, /counts.*cold round 0/);
  assert.match(evaluate(samples, (id) => swift(id.startsWith('warm-1-') ? 6 : 7)).reason, /counts.*warm round 1/);
});

const outcomes = (passed, skipped = 0, todo = 0) => summary({
  tests: passed + skipped + todo,
  testOutcomes: { passed, skipped, todo, failed: 0, flaky: 0, timedOut: 0, interrupted: 0, unknown: 0, unstarted: 0 },
});

test('Python timings need one complete summary with the same passes, skips and expected failures', () => {
  const project = 'python-markdown';
  const log = '.....sss\nRan 8 tests in 1.2s\n\nOK (skipped=3)';
  const check = (changed, query = outcomes(5, 3)) => score(project, 'a.py', samples, (key) =>
    key.endsWith('-first-query') ? query : key === 'second-1-native' ? changed : log);
  assert.equal(check(log).reason, undefined);
  assert.match(check(log.replace('.....sss', '...sss..')).reason, /Python test outcomes/);
  assert.match(check(log.replace('.....sss', '.x...sss')).reason, /Python test outcomes/);
  assert.match(check(log.replace('.....sss', '')).reason, /Python test outcomes/);
  assert.match(check('F\n' + log).reason, /Python test outcomes/);
  assert.match(check(log, outcomes(6, 2)).reason, /runner reported/);
  assert.match(check(log.replace('skipped=3', 'expected failures=3')).reason, /counts.*second round 1/);
  assert.deepEqual(testCounts(project, 'Ran 1 test in 0.001s\n\nOK'), [1, 0, 0]);
  for (const bad of [log.split('\n')[0], log.replace('OK', 'FAILED'), log + '\n' + log,
    log.replace('skipped=3', 'skipped=9'), log.replace('skipped=3', 'unexpected successes=3')]) {
    assert.match(check(bad).reason, /Python summary.*second round 1/);
  }
  for (const bad of ['5 passed, 1 failed in 1.0s', '5 passed, 2 xpassed in 1.0s',
    '5 passed in 1.0s\n5 passed in 1.0s', '']) {
    assert.match(score('python-click', 'a.py', samples, logs(() => bad)).reason, /Python summary/);
  }
  const pytest = (marks) => score('python-click', 'a.py', samples, (key) => key.endsWith('-first-query')
    ? outcomes(5, 3) : marks + '\n5 passed, 1 skipped, 2 xfailed, 3 warnings in 0.02s');
  assert.equal(pytest('...s [ 50%]\n.xx. [100%]').reason, undefined);
  assert.match(pytest('.....ssx [100%]').reason, /Python test outcomes/);
  assert.match(pytest('X [ 10%]\n.....sxx [100%]').reason, /Python test outcomes/);
});

const ctest = [
  '    Start  2: yaml-cpp::test',
  '    Start  1: parse string',
  ' 1/2 Test  #1: parse string ..........   Passed    0.01 sec',
  ' 2/2 Test  #2: yaml-cpp::test ........   Passed    0.11 sec',
  '100% tests passed, 0 tests failed out of 2',
].join('\n');

test('CTest must finish the same programs, in any order, even with matching totals', () => {
  const check = (changed, when = 'warm-0-native') =>
    score('cpp-a', 'a.cpp', samples, logs((id) => id.startsWith(when) ? changed : ctest));
  const opposite = ctest.replace('1/2 Test  #1: parse string', '1/2 Test  #2: yaml-cpp::test')
    .replace('2/2 Test  #2: yaml-cpp::test', '2/2 Test  #1: parse string');
  assert.equal(check(opposite.replaceAll('\n', '\r\n')).reason, undefined);
  assert.match(check(ctest.replaceAll('parse string', 'other'), 'edited-1-').reason, /CTest.*edited round 1/);
  assert.match(check(ctest.replaceAll('parse string', 'other'), 'second-0-plain').reason, /CTest.*second/);
  for (const changed of [
    ctest.replace('parse string', 'other'),
    ctest.replaceAll('parse string', 'yaml-cpp::test'),
    ctest.replace('Passed', 'Skipped'),
    ctest.replace('1/2', '1/3'),
    ctest.replace('2/2', '1/2'),
    ctest.replace('#1', '#2'),
    ctest.replace('Start  1', 'Start  2'),
    ctest.replace(/^ .*Start.*\n/m, ''),
    ctest.replace(/^ .*Test .*?\n/m, ''),
    ctest.replace('100%', '50%'),
    ctest + '\n' + ctest,
  ]) assert.match(check(changed).reason, /CTest.*warm round 0/);
});

test('outcomes saved by either build must agree through the warm-up and edits', () => {
  const before = samples.filter((r) => r.variant === 'supercov').map((r) => ({ ...r, variant: 'before' }));
  const check = (changed, query) => score('cpp-a', 'a.c', [...samples, ...before], (id) => {
    if (!id.endsWith('-first-query')) return ctest;
    return id.startsWith(changed) ? query : outcomes(158, 1);
  });
  assert.equal(check('none', undefined).reason, undefined);
  for (const [where, query] of [
    ['second-1-supercov', outcomes(158)], ['warm-1-before', outcomes(157, 2)],
    ['edited-1-before', outcomes(158, 0, 1)], ['cold-1', outcomes(157, 1)],
  ]) assert.match(check(where, query).reason, /saved outcomes changed/);
  for (const invalid of [summary({ tests: 8 }), outcomes(1, -1), outcomes(1, 0.1)]) {
    assert.match(check('cold-0', invalid).reason, /inconsistent test outcomes/);
  }
});

test('consistent timing logs can still conceal tests missing from every report', () => {
  const check = (project, text, saved, runs = samples) => score(project, '', runs, (id) => id.endsWith('-first-query') ? saved : text);
  const dart = '🎉 232 tests passed, 1 skipped.';
  const miss = check('dart-a', dart, outcomes(230, 1));
  assert.match(miss.reason, /232 passed and 1 skipped.*230 passed, 1 skipped/);
  assert.match(report([miss]), /Excluded cases[^]*dart-a.*runner reported/);
  assert.doesNotMatch(report([miss]), /\| Dart \|/);
  const failed = samples.map((run) => run.variant === 'native' ? { ...run, status: 1 } : run);
  assert.equal(check('dart-a', dart, outcomes(230, 1), failed).plainPair, undefined);
  for (const [project, log, passed, skipped] of [
    ['dart-a', dart, 232, 1],
    ['dart-flutter-a', '+7 ~1: All other tests passed!', 7, 1],
    ['jvm-a', 'JUnit totals: 897 40 0 0', 857, 40],
    ['csharp-a', '  Skipped one [1 ms]\n  Skipped two [1 ms]\nFailed: 0, Passed: 9, Skipped: 1, Total: 10', 9, 2],
    ['python-a', '.....sxx [100%]\n5 passed, 1 skipped, 2 xfailed in 1.2s', 5, 3],
    ['python-markdown', '.'.repeat(1218) + 's'.repeat(52) + '\nRan 1270 tests in 4.120s\n\nOK (skipped=52)', 1218, 52],
    ['python-markdown', '.....sxx\r\nRan 8 tests in 1.2s\r\n\r\nOK (skipped=1, expected failures=2)', 5, 3],
    ['ruby-a', '9 runs, 20 assertions, 0 failures, 0 errors, 2 skips', 7, 2],
    ['ruby-money', '5 examples, 0 failures, 1 pending', 4, 1],
    ['php-parser', 'OK (8 tests, 20 assertions)', 8, 0],
    ['php-psr7', 'Tests: 10, Assertions: 24, Skipped: 2, Incomplete: 1.', 7, 3],
    ['php-psr7-xdebug', 'Tests: 10, Assertions: 24, Incomplete: 1.', 9, 1],
    ['rust-a', libtest, 2, 1],
    ['js-a', ' Tests  42 passed | 5 skipped (47)', 42, 5],
    ['js-b', 'ℹ pass 20\nℹ fail 0\nℹ cancelled 0\nℹ skipped 1\nℹ todo 0', 20, 1],
    ['swift-log', swift(7), 7, 0],
  ]) {
    const ok = check(project, log, outcomes(passed, skipped));
    assert.equal(ok.reason, undefined, project);
    const changed = check(project, log, outcomes(passed - 1, skipped + 1));
    assert.match(changed.reason, /runner reported/, project);
  }
});

test('Ruby and PHP need a complete summary even when every command exits zero', () => {
  for (const [project, log] of [
    ['ruby-liquid', ''],
    ['ruby-money', '7 examples, 0 failures\n7 examples, 0 failures'],
    ['php-parser', 'OK (7 tests, 7 assertions)\nTests: 7, Assertions: 7.'],
    ['ruby-money', '7 examples, 0 failures,'],
    ['php-psr7', 'Tests: 7, Assertions: 7, Incomplete:'],
  ]) {
    assert.match(score(project, '', samples, logs(() => log)).reason, /summary/);
  }
});

test('Ruby reports a failure even if its command returns success', () => {
  for (const log of ['7 examples, 1 failure', '7 runs, 9 assertions, 0 failures, 1 error, 0 skips']) {
    assert.match(score('ruby-a', '', samples, logs(() => log)).reason, /failures or errors/);
  }
});

test('Rack compares the whole suite and each file but saves one outcome per test', () => {
  const suite = '8 runs, 10 assertions, 0 failures, 0 errors, 1 skip';
  const a = ['/bin/ruby -w test/spec_a.rb', '3 runs, 5 assertions, 0 failures, 0 errors, 1 skip'];
  const b = ['/bin/ruby -w test/spec_b.rb', '5 runs, 5 assertions, 0 failures, 0 errors, 0 skips'];
  const log = [suite, ...a, ...b].join('\n');
  assert.deepEqual(testCounts('ruby-rack', log), [8, 10, 0, 0, 1]);
  for (const project of ['ruby-rack', 'ruby-rack-lines']) {
    const check = (changed, saved = outcomes(7, 1)) => score(project, '', samples, (id) =>
      id.endsWith('-first-query') ? saved : id === 'second-0-native' ? changed : log);
    assert.equal(check([suite, ...b, ...a].join('\n')).reason, undefined);
    assert.match(check(log, outcomes(14, 2)).reason, /runner reported/);
    for (const bad of [
      suite, [suite, ...a].join('\n'), log.replace('spec_b', 'spec_a'),
      log.replace('spec_b', 'spec_c'), log.replace('3 runs', '4 runs').replace('5 runs', '4 runs'),
      log.replace('3 runs', '2 runs'), log.replace('10 assertions', '9 assertions'),
    ]) assert.match(check(bad).reason, /Rack file summaries.*second round 0/);
  }
});

test('each round keeps the same Go packages and Rust URL cases', () => {
  const go = (read) => score('go-a', '', samples, goLogs(read));
  const order = (id) => id.startsWith('warm-') ? 'ok b 1s\nok a 0.006s' : 'ok a 2s\nok b 1s';
  assert.equal(go(order).reason, undefined);
  assert.match(go((id) => id.startsWith('edited-') ? 'ok a 1s' : order(id)).reason, /Go packages.*edited round 0/);
  const rust = (id) => libtest + '\n' +
    (id.startsWith('second-') ? '<b> ... ✅' : '<a> ... ✅');
  assert.match(score('rust-url', '', samples, id => id.endsWith('-first-query') ? outcomes(3, 1) : rust(id)).reason,
    /web-platform tests.*second round 0/);
});

test('Go timings must run the packages that reported tests, even when every round agrees', () => {
  const go = (text) => score('go-a', '', samples, goLogs(() => text));
  const native = 'ok  a\t0.002s\tcoverage: 99.1% of statements\r\nok\tb\t0.003s\tcoverage: [no statements]';
  assert.equal(go(native).reason, undefined);
  for (const bad of [
    'ok a 0.1s', 'ok a 0.1s\nok c 0.1s', native + '\nok b 0.004s', native + '\nFAIL',
    native.replace('0.002s', '(cached)'), native + '\t[no tests to run]',
    native.replace('0.003s', ''), 'ok a\n0.1s\nok b 0.2s',
  ]) assert.match(go(bad).reason, /Go packages.*cold round 0/);
  const ran = '{"Package":"a","Test":"TestA","Action":"pass"}\n';
  const end = '{"Package":"a","Action":"pass"}\n';
  for (const reference of [
    '', '{', ran, end, ran + end + end, ran + end + ran, ran + end.replace('pass', 'fail'), ran + end.replace('pass', 'skip'),
  ]) {
    assert.match(score('go-a', '', samples, logs(() => reference)).reason, /Go verification/);
  }
  const warmup = (id) => id === 'second-0-supercov' ? native.replace('0.003s', '(cached)') : native;
  assert.match(score('go-a', '', samples, goLogs(warmup)).reason, /Go packages.*second round 0/);
});

test('geometric mean of ratios, one median per runner, no rounding before the target check', () => {
  const a = evaluate(samples);
  assert.equal(a.warm.plain, 2);
  const b = { ...a, project: 'swift-other', warm: { plain: 100, supercov: 110.26, native: 110 } };
  const output = report([a, b, evaluate(samples.slice(1))]);
  assert.match(output, /Swift \| 2 \| 1.000× \| >1.050× \| 1.000× \| No \| 0\/2 \| 2\/2/);
  assert.match(output, /incomplete cold/);
  assert.match(output, /5260.0 ms/);
});

test('a language average can meet the target while an individual case misses it', () => {
  const measured = evaluate(samples);
  const a = { ...measured, cold: { plain: 100, supercov: 105, native: 106 } };
  const b = { ...measured, project: 'swift-other', edited: { plain: 100, supercov: 105.001, native: 106 } };
  const c = { ...measured, project: 'limited', language: 'C', blocking: 1 };
  const d = { ...measured, project: 'provisional', language: 'C', countsChecked: false };
  const output = report([a, b, c, d, { project: 'excluded', reason: 'failed' }]);
  assert.match(output, /Language averages \| 2\/2 \| 2\/2 \| 2\/2 \| 2\/2/);
  assert.match(output, /Languages meeting the target in every included case \| 2\/2 \| 2\/2 \| 1\/2 \| 1\/2/);
  assert.match(output, /Individual cases \| 4\/4 \| 4\/4 \| 3\/4 \| 3\/4/);
  assert.match(output, /Cases with checked test totals and no reported limits \| 2\/2 \| 2\/2 \| 1\/2 \| 1\/2/);
  assert.doesNotMatch(report([c, d]), /0\/0/);
  assert.doesNotMatch(report([{ project: 'excluded', reason: 'failed' }]), /Language averages|0\/0/);
});

test('each phase must meet the target in the same case', () => {
  const a = evaluate(samples);
  const slow = { plain: 100, supercov: 106, native: 107 };
  const output = report([{ ...a, cold: slow }, { ...a, project: 'swift-other', warm: slow }]);
  assert.match(output, /Individual cases \| 1\/2 \| 1\/2 \| 2\/2 \| 0\/2/);
});

test('rank first, repeat and edit gaps even when the repeat already meets the target', () => {
  const measured = evaluate(samples);
  const phase = (supercov) => ({ plain: 1, native: 2, supercov });
  const result = report([
    measured,
    { ...measured, project: 'edit', edited: phase(1.05001) },
    { ...measured, project: 'first', cold: phase(1.3), warm: phase(1.05) },
    { ...measured, project: 'several', warm: phase(1.15), edited: phase(1.55) },
    { project: 'failed', reason: 'failed command' },
  ]);
  const rows = result.split('### Time above')[1].split('\n').filter((line) => line.startsWith('| ')).slice(2);
  assert.deepEqual(rows, [
    '| several | — | 100.0 ms | 500.0 ms | 1.000 s | 2.000 s | 1.150 s (1.150×) |',
    '| first | 250.0 ms | — | — | 1.000 s | 2.000 s | 1.050 s (1.050×) |',
    '| edit | — | — | <0.1 ms | 2.000 s | 2.000 s | 2.000 s (1.000×) |',
  ]);
  assert.doesNotMatch(report([measured]), /### Time above/u);
});

test('quiet runs use suite reports or a separate check of the Go tests', () => {
  const xml = '<testsuite name="X" tests="9" failures="0" errors="0" skipped="2">';
  assert.deepEqual(junitCounts([xml, xml]), [18, 4, 0, 0]);
  assert.throws(() => junitCounts(['<testsuite tests="1">']), /missing skipped/);
  assert.deepEqual(testCounts('jvm-a', 'JUnit totals: 18 4 0 0'), [18, 4, 0, 0]);
  assert.deepEqual(goPackages('ok  b  1s\n? c [no test files]\nok  a  2s'), ['a', 'b']);
  const results = goResults('diagnostic\n{"Action":"pass","Package":"a"}\n{"Action":"skip","Package":"a","Test":"TestA"}\n');
  assert.deepEqual(results, [['a', 'TestA', 'skip']]);
  assert.match(score('go-a', '', samples, goLogs((id) => id.endsWith('native') ? 'ok b 1s' : 'ok a 1s\nok b 1s')).reason, /Go packages/);
});

test('a size limit can split saved Go outcomes across uneven pages', () => {
  const tests = [{ id: '.::TestA' }, { id: '.::TestB' }, { id: '.::TestC' }];
  const page = (offset, batch) => ({
    data: { tests: batch },
    pagination: { offset, total: 3, returned: batch.length, hasMore: !offset, nextOffset: offset ? null : 1 },
  });
  assert.deepEqual(allPages('tests', (offset) =>
    page(offset, offset ? tests.slice(offset) : tests.slice(0, 1))).data.tests, tests);
  assert.throws(() => allPages('tests', (offset) => page(offset, offset ? tests.slice(0, 2) : tests.slice(0, 1))));
  assert.throws(() => allPages('tests', () => page(0, [])));
});

test('the quick export keeps every mutant and the summary of the paged listing', () => {
  const rows = [{ id: 'a', status: 'survived' }, { id: 'b' }, { id: 'c' }];
  const offsets = [];
  const query = args => {
    const offset = args.includes('--offset') ? Number(args.at(-1)) : 0;
    offsets.push(offset);
    return {
      data: { summary: { total: 3 }, mutants: [rows[offset]] },
      pagination: { offset, total: 3, returned: 1, hasMore: offset < 2, nextOffset: offset + 1 },
    };
  };
  const paged = allMutants(query);
  assert.deepEqual(offsets.splice(0), [0, 1, 2]);
  assert.deepEqual(allMutants(query, () => rows), paged);
  assert.deepEqual(offsets.splice(0), [0]);
  assert.deepEqual(allMutants(query, () => undefined), paged);
  assert.deepEqual(offsets, [0, 1, 2]);
  assert.throws(() => allMutants(query, () => rows.slice(0, 2)));
  assert.throws(() => allMutants(query, () => [rows[0], rows[1], rows[1]]));
  assert.throws(() => allMutants(query, () => [{ id: 'a', status: 'killed' }, ...rows.slice(1)]));
});

test('one page of mutants needs no export', () => {
  const page = { data: { mutants: [] }, pagination: { offset: 0, total: 0, returned: 0, hasMore: false } };
  assert.deepEqual(allMutants(() => page, () => assert.fail('unexpected export')), { ...page, pagination: { ...page.pagination, limit: 0 } });
  const failure = { failed: 'mutants', status: 1 };
  assert.equal(allMutants(() => failure, () => assert.fail('unexpected export')), failure);
});

test('each saved Go test agrees with the full package, name and outcome from plain Go', () => {
  const listing = [['p/v2', 'TestA'], ['p/v2/q', 'TestA'], ['p/v2/q', 'FuzzX']].map(([Package, name]) =>
    JSON.stringify({ Package, Action: 'output', Output: name + '\n' })).join('\n');
  const top = goTopLevel([
    ['p/v2', 'TestAInternal', 'fail'],
    ['p/v2', 'TestA', 'fail'], ['p/v2', 'TestA/child', 'fail'],
    ['p/v2/q', 'TestA', 'skip'], ['p/v2/q', 'FuzzX', 'pass'], ['p/v2/q', 'FuzzX/seed#0', 'pass'],
  ], 'p/v2', listing);
  const tests = [
    { id: 'q::TestA', name: 'TestA', outcome: 'skipped' },
    { id: '.::TestA', name: 'TestA', outcome: 'failed' },
    { id: 'q::FuzzX', name: 'FuzzX', outcome: 'passed' },
    { id: 'go::background', name: 'background', outcome: 'failed' },
  ];
  assert.deepEqual(goSaved(tests), top);
  assert.notDeepEqual(goSaved(tests.slice(1)), top);
  assert.notDeepEqual(goSaved([...tests, tests[0]]), top);
  assert.notDeepEqual(goSaved([{ ...tests[0], outcome: 'failed' }, { ...tests[1], outcome: 'skipped' }, tests[2]]), top);
  assert.throws(() => goTopLevel([['p/v20/q', 'TestA', 'skip']], 'p/v2', listing), /package/);
  const twice = Array(2).fill(['p/v2', 'TestA', 'fail']);
  assert.throws(() => goTopLevel(twice, 'p/v2', listing), /twice/);
  assert.throws(() => goTopLevel([], 'p/v2', listing), /did not report/);
  assert.throws(() => goTopLevel([], 'p/v2', listing + '\n' + listing), /twice/);
});

test('Testify names retain pointer aliasing, arguments, outcomes and duplicates', () => {
  const tests = (Test, Action = 'pass', Package = 'github.com/stretchr/testify/assert') =>
    goResults(JSON.stringify({ Test, Action, Package }));
  const first = 'TestA/(*assert.A)(0xab),_(*assert.A)(0xab)';
  const second = first.replaceAll('0xab', '0x42');
  assert.deepEqual(tests(first), tests(second));
  assert.notDeepEqual(tests(first), tests(first.replace('0xab', '0x42')));
  assert.notDeepEqual(tests(first), tests(second, 'skip'));
  assert.notDeepEqual(tests(first, 'pass', 'other'), tests(second, 'pass', 'other'));
  assert.notDeepEqual(tests('TestA/0xff'), tests('TestA/0x42'));
  const now = 'TestObjectsAreEqualValues/ObjectsAreEqualValues(time.Date(1,_time.Local),_time.Date(1,_time.Local))';
  assert.deepEqual(tests(now), tests(now.replaceAll('1', '2')));
  assert.notDeepEqual(tests(now), tests(now.replace('1', '2')));
  const line = JSON.stringify({ Package: 'p', Test: 'TestA', Action: 'pass' });
  assert.equal(goResults(line + '\n' + line).length, 2);
});

test('checking individual Go results separately does not imply totals in timed logs', () => {
  const go = score('go-a', '', samples, goLogs(() => 'ok a 0.001s\nok b 1s'));
  const output = report([{ ...go, goTestCount: 7, goSavedTestCount: 4 }]);
  assert.match(output, /go-a \(4\)/);
  assert.match(output, /Test totals checked in every timed run/);
  assert.match(output, /Go \| 1 .* \| 0\/1 \|/);
  assert.match(output, /go-a \(7\)/);
  assert.match(output, /Provisional times/);
});

test('a failed native command leaves only complete checked plain pairs outside the ranking', () => {
  const runs = samples.map((run) => run.variant === 'native' ? { ...run, status: 1 } : run);
  const row = evaluate(runs);
  assert.match(row.reason, /native exited 1/);
  assert.equal(row.warm, undefined);
  assert.deepEqual(row.plainPair.warm, { plain: 2, supercov: 2 });
  const result = report([row]);
  assert.match(result, /Plain tests and Supercov only/);
  assert.match(result, /swift-log \| 2.000 s \| 2.000 s \| 1.000×/);
  assert.doesNotMatch(result, /\| Swift \|/);
  assert.equal(evaluate(runs, () => '').plainPair, undefined);
  assert.equal(evaluate(runs, (id) => swift(id === 'cold-1-plain' ? 8 : 7)).plainPair, undefined);
  assert.equal(evaluate(runs.slice(1)).plainPair, undefined);
  assert.equal(evaluate([...runs, runs[0]]).plainPair, undefined);
  assert.equal(evaluate(runs.map((r) => r.variant === 'supercov' ? { ...r, status: 1 } : r)).plainPair, undefined);
  assert.equal(evaluate([...runs, { ...runs[0], variant: 'before' }]).plainPair, undefined);
});

test('a later test failure is visible alongside a failed native tool, even on an interrupted job', () => {
  const runs = [
    { kind: 'cold', variant: 'native', round: 0, status: 1 },
    { kind: 'cold', variant: 'native', round: 1, status: 1 },
    { kind: 'second', variant: 'supercov', round: 0, status: 1 },
  ];
  const exclusion = failedCommands('js-elysia', 'src/utils.ts', runs);
  assert.deepEqual(exclusion, {
    project: 'js-elysia', language: 'TypeScript',
    reason: 'cold 0 native exited 1, second 0 supercov exited 1',
  });
  assert.deepEqual(score('js-elysia', 'src/utils.ts', runs, assert.fail), exclusion);
  assert.match(report([exclusion]), /js-elysia .*second 0 supercov exited 1/);
  assert.match(evaluate([{ ...samples[0], status: null }]).reason, /plain did not exit normally/);
});

test('the run queried after each timed command must have valid evidence and finished tests', () => {
  const check = (result) => score('swift-log', '', samples, (name) =>
    name === 'second-1-supercov-first-query' ? result : logs(() => swift(7))(name));
  assert.match(check('not JSON').reason, /malformed/);
  for (const data of [{ run: 'other' }, { valid: false }, { stale: true }, { testExitCode: 1 }]) {
    assert.match(check(summary(data)).reason, /invalid or stale/);
  }
  for (const data of [{ measurement: { evidenceCorruptions: 1 } }, { coverage: {} }]) {
    assert.match(check(summary(data)).reason, /missing or corrupt/);
  }
  assert.match(check(summary({ testOutcomes: { passed: 1, failed: 1 } })).reason, /unfinished/);
  const changed = samples.filter((r) => r.variant === 'supercov').map((r) => ({ ...r, variant: 'before', run: 'other' }));
  assert.match(evaluate([...samples, ...changed]).reason, /before: invalid/);
});

test('measurement limits are visible and kept out of the count without limits', () => {
  const limited = score('swift-log', '', samples, (name) => name === 'edited-1-supercov-first-query'
    ? summary({ measurement: { complete: false, evidenceCorruptions: 0, blocking: 4 } }) : logs(() => swift(7))(name));
  const other = { ...evaluate(samples), project: 'swift-other', warm: { plain: 1, supercov: 1, native: 2 } };
  const page = report([limited, other]);
  assert.match(page, /faster on repeat in 1 of 1 comparisons/);
  assert.match(page, /swift-log \(4\)/);
});

test('one additional blocking limit fails a paired comparison even on a warm-up', () => {
  const before = samples.filter((r) => r.variant === 'supercov').map((r) => ({ ...r, variant: 'before' }));
  const limited = summary({ measurement: { complete: false, evidenceCorruptions: 0, blocking: 1 } });
  const result = score('swift-log', '', [...before, ...samples], (name) =>
    name === 'second-1-supercov-first-query' ? limited : logs(() => swift(7))(name));
  assert.match(result.reason, /more blocking limits in second round 1/);
});

function samplesDirectory(t) {
  const dir = mkdtempSync(join(tmpdir(), 'coverage-samples-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('two samples separate stable coverage differences from variation in either build', (t) => {
  const dir = samplesDirectory(t);
  const write = (label, values, hits = ['one', 'two']) => {
    const row = { evidence: { test: 'example', hits, values } };
    writeFileSync(join(dir, label + '.json'), JSON.stringify(row));
  };
  write('before', [true, false]);
  write('supercov', [true, false], ['two', 'one']);
  assert.equal(compareSamples(dir, true), 'single match');
  write('before-2', [true, false]);
  write('supercov-2', [true, false]);
  assert.equal(compareSamples(dir, false), 'identical');
  write('supercov', [false, true]);
  assert.equal(compareSamples(dir, true), 'single difference');
  assert.equal(compareSamples(dir, false), 'variable');
  write('supercov-2', [false, true]);
  assert.equal(compareSamples(dir, false), 'different');
  write('before-2', [false, true]);
  assert.equal(compareSamples(dir, false), 'variable');
});

test('the summary names variable cases and distinguishes a single sample', () => {
  const rows = ['variable', 'single match', 'identical'].map((answers, i) =>
    ({ ...evaluate(samples), project: 'case-' + i, answers }));
  const text = report(rows);
  assert.match(text, /both builds matched after normalization in 1 of 3/);
  assert.match(text, /varied within a build[^]*case-0/);
  assert.match(text, /one matching sample per build was available for case-1/);
});

test('one variable test cannot hide a repeatable change to another', (t) => {
  const dir = samplesDirectory(t);
  for (const name of ['before', 'before-2', 'supercov', 'supercov-2']) {
    const records = [
      { test: 'variable', hits: [name] },
      { test: 'stable', hits: name.startsWith('before') ? ['old'] : ['new'] },
    ];
    const evidence = { 'results/00000000/mcdc.json': records };
    writeFileSync(join(dir, name + '.json'), JSON.stringify({ evidence }));
  }
  assert.equal(compareSamples(dir, false), 'different');
});

test('a changing test cannot hide a stable change in the manifest or a query', (t) => {
  const dir = samplesDirectory(t);
  const check = (changed) => {
    for (const name of ['before', 'before-2', 'supercov', 'supercov-2']) {
      const after = name.startsWith('supercov');
      const drop = (kind) => after && changed === kind;
      const evidence = {
        'manifest.json': [{ points: drop('point') ? [] : [{ id: 'one' }] }],
        'tap.mcdc.jsonl': [{ testId: 'changing', hits: [name] }],
      };
      if (drop('manifest')) delete evidence['manifest.json'];
      const mutants = { data: { mutants: [{ id: 'x', status: drop('verdict') ? 'survived' : 'killed' }] } };
      const files = { data: { files: [{ file: 'a', covered: drop('line') ? 0 : 1 }] } };
      const test = { changing: { hits: [name] } };
      writeFileSync(join(dir, name + '.json'), JSON.stringify({ evidence, files, mutants, test }));
    }
    return compareSamples(dir, false);
  };
  assert.equal(check('none'), 'variable');
  for (const change of ['point', 'manifest', 'verdict', 'line']) assert.equal(check(change), 'different', change);
});

test('one variable mutant cannot hide another mutant changing or disappearing', (t) => {
  const dir = samplesDirectory(t);
  const check = (changed) => {
    for (const name of ['before', 'before-2', 'supercov', 'supercov-2']) {
      const after = name.startsWith('supercov');
      const rows = [{ id: 'random', lineTests: [name] }];
      if (!after || changed !== 'lost') {
        rows.push({ id: 'other', status: after && changed === 'verdict' ? 'survived' : 'killed' });
      }
      const mutants = { data: { mutants: rows } };
      writeFileSync(join(dir, name + '.json'), JSON.stringify({ mutants }));
    }
    return compareSamples(dir, false);
  };
  assert.equal(check('none'), 'variable');
  for (const change of ['lost', 'verdict']) assert.equal(check(change), 'different', change);
});

test('a variable test still needs the same duplicate count and comparison outcomes', (t) => {
  const dir = samplesDirectory(t);
  const check = (changed) => {
    for (const name of ['before', 'before-2', 'supercov', 'supercov-2']) {
      const after = name.startsWith('supercov');
      const outcomes = [name, 'eq'];
      if (!after || changed !== 'comparison') outcomes.push('gt');
      if (after) outcomes.reverse();
      const runtime = [{ comparisons: [{ id: 'x', outcomes }] }];
      const rows = [{ test: 'example', runtime, hits: [name] }];
      if (!after || changed !== 'count') rows.push({ test: 'example', hits: [name] });
      if (name.endsWith('-2')) rows.reverse();
      const evidence = { 'results/00000000/mcdc.json': rows };
      writeFileSync(join(dir, name + '.json'), JSON.stringify({ evidence }));
    }
    return compareSamples(dir, false);
  };
  assert.equal(check('none'), 'variable');
  for (const change of ['count', 'comparison']) assert.equal(check(change), 'different', change);
});

test('a changing hit cannot hide a consistent loss in the same test', (t) => {
  const dir = samplesDirectory(t);
  const check = (changed) => {
    for (const name of ['before', 'before-2', 'supercov', 'supercov-2']) {
      const after = name.startsWith('supercov');
      const keep = (kind) => !(after && changed === kind);
      const side = name.endsWith('-2') ? 'left' : 'right';
      const hits = [name, side, 'shared-with-browser'];
      if (keep('hit')) hits.push('branch');
      const vectors = [{ outcome: false, values: [false, null] }];
      if (keep('decision')) vectors.push({ outcome: true, values: [true, false] });
      const runtime = [
        { hits, decisions: [{ id: 'if', vectors }] },
        { hits: ['shared'], logicals: [{ id: 'or', vectors: keep('logical') ? [{ right: false }] : [] }] },
      ];
      if (after) runtime.reverse();
      const browser = [{ hits: keep('browser') ? ['shared-with-browser'] : [] }];
      const record = {
        test: 'example', status: keep('status') ? 'passed' : 'skipped',
        attribution: keep('attribution') ? 'exact' : 'run-wide', runtime, browser,
      };
      const evidence = { [`results/${name}/mcdc.json`]: [record] };
      writeFileSync(join(dir, name + '.json'), JSON.stringify({ evidence }));
    }
    return compareSamples(dir, false);
  };
  assert.equal(check('none'), 'variable');
  for (const kind of ['hit', 'decision', 'logical', 'status', 'attribution', 'browser']) {
    assert.equal(check(kind), 'different', kind);
  }
});

test('a new hit in every run is visible even if a duplicate test varies', (t) => {
  const dir = samplesDirectory(t);
  for (const name of ['before', 'before-2', 'supercov', 'supercov-2']) {
    const rows = [{ test: 'example', hits: [name] }, { test: 'example', hits: ['shared'] }];
    if (name.startsWith('supercov')) rows[1].hits.push('new');
    if (name.endsWith('-2')) rows.reverse();
    writeFileSync(join(dir, name + '.json'), JSON.stringify({ evidence: { 'tap.mcdc.jsonl': rows } }));
  }
  assert.equal(compareSamples(dir, false), 'different');
});

test('a changing JavaScript worker cannot hide a stable change in a test or its journal', (t) => {
  const dir = samplesDirectory(t);
  const scope = { testId: 'tap:stable', retry: 0 };
  const write = (change) => {
    for (const name of ['before', 'before-2', 'supercov', 'supercov-2']) {
      const after = name.startsWith('supercov');
      const test = { ...scope, status: change === 'status' && after ? 'failed' : 'passed' };
      const journal = [
        { type: 'values', scope },
        { type: 'hit', id: 'one' },
        { type: 'hit', id: 'two' },
      ];
      if (change === 'order' && after) journal.push(journal.splice(1, 1)[0]);
      const evidence = {
        [`tap-${name}.mcdc.jsonl`]: [test, { testId: 'tap:variable', hits: [name] }],
        'server/attempts/stable.jsonl': change === 'large'
          ? [{ header: { scope }, hash: after ? 'b' : 'a' }]
          : journal,
      };
      writeFileSync(join(dir, name + '.json'), JSON.stringify({ evidence }));
    }
    return compareSamples(dir, false);
  };
  assert.equal(write('none'), 'variable');
  for (const change of ['status', 'order', 'large']) assert.equal(write(change), 'different', change);
});

test('a changing journal still exposes a missing hit, vector, outcome or phase', (t) => {
  const dir = samplesDirectory(t);
  const write = (change) => {
    for (const name of ['before', 'before-2', 'supercov', 'supercov-2']) {
      const scope = { testId: 'tap:a', retry: 0, attemptId: name };
      const altered = (kind) => name.startsWith('supercov') && change === kind;
      const events = [
        { type: 'values', scope },
        { type: 'hit', id: name },
        { type: 'decision', id: 'if', vector: { outcome: true, values: altered('vector') ? [false, true] : [true, false] } },
        { type: 'logical', id: 'or', outcome: !altered('logical') },
        { type: 'values', scope: { ...scope, phase: 'setup' } },
        { type: 'values', scope: { ...scope, phase: 'call' } },
      ];
      if (!altered('hit')) events.splice(altered('phase') ? 5 : 6, 0, { type: 'hit', id: 'line' });
      const evidence = { [`server/attempts/${name}.jsonl`]: events };
      writeFileSync(join(dir, name + '.json'), JSON.stringify({ evidence }));
    }
    return compareSamples(dir, false);
  };
  assert.equal(write('none'), 'variable');
  for (const change of ['hit', 'vector', 'logical', 'phase']) assert.equal(write(change), 'different', change);
});

test('Rust checks named results per binary, even with repeated names and equal totals', () => {
  const second = libtest.replace('two', 'four');
  const log = libtest + '\n' + second;
  const changed = (text) => score('rust-example', '', samples, id =>
    id.endsWith('-first-query') ? outcomes(4, 2) : id === 'second-0-native' ? text : log);
  const reversed = second + '\n' + libtest.replace('test one ... ok\ntest two - should panic ... ok',
    'test two - should panic ... ok\ntest one ... ok');
  assert.equal(changed(reversed).reason, undefined);
  for (const bad of [
    log.replace('two', 'other'), log.replace('two', 'one'), log.replace(' - should panic', ''),
    log.replace('two', 'three').replace('three ... ignored', 'two ... ignored'),
    log.replace('one', 'four').replace('four - should', 'one - should'),
    log.replace('0 failed', '1 failed'), log.replace('2 passed', '1 passed'),
    log.replace('ok.', 'FAILED.'), log + '\ntest extra ... ok', log + '\ntest extra ... FAILED',
  ]) assert.match(changed(bad).reason, /Rust test names.*second round 0/);
  assert.equal(rustGroups('test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'), undefined);
});

test('Rust saved IDs, paths and skips have to match the tests that ran', () => {
  const entry = (id, outcome = 'passed', runner = 'rust-libtest') =>
    ({ id, name: id, outcome, provenance: { runner } });
  const ids = [entry('a.rs::one'), entry('a.rs::two'), entry('a.rs::three', 'skipped')];
  const read = (rows, name = 'rust-example') => rustSaved(name, libtest, rows);
  assert.deepEqual(read([...ids].reverse()), read(ids));
  const other = ids.map(row => ({ ...row, name: row.name.replace('a.', 'b.'), id: row.id.replace('a.', 'b.') }));
  assert.notDeepEqual(read(other), read(ids));
  const custom = entry('url/tests/wpt.rs::url_wpt', 'passed', 'rust-custom');
  assert.equal(read([...ids, custom], 'rust-url').length, 4);
  assert.throws(() => read(ids, 'rust-url-tarpaulin'));
  assert.throws(() => read([...ids, { ...custom, outcome: 'skipped' }], 'rust-url'));
  assert.throws(() => read([...ids, custom]));
  for (const row of [
    entry('a.rs::two'), entry('a.rs::other'), entry('b.rs::one'), entry('one'),
    entry('a.rs::one', 'skipped'), entry('a.rs::one', 'passed', 'another'),
    { ...ids[0], name: 'another' },
  ]) assert.throws(() => read([row, ...ids.slice(1)]));
});

test('rust-url includes each web-platform test and result outside the libtest totals', () => {
  const ordinary = libtest + '\n';
  const lines = ['<a> ... ✅', '<b> ... ✅ (expected fail)'];
  for (const project of ['rust-url', 'rust-url-tarpaulin']) {
    const run = (ours, other = lines) => score(project, 'url/src/parser.rs', samples,
      name => name.endsWith('-first-query') ? outcomes(3, 1) : ordinary + (name.endsWith('supercov') ? ours : other).join('\n'));
    assert.equal(run([...lines].reverse()).reason, undefined);
    for (const cases of [[], [lines[0]], [lines[0], lines[0]], ['<a> ... ❌', lines[1]]]) {
      assert.match(run(cases).reason, /web-platform/);
    }
    assert.match(run([], []).reason, /web-platform/);
  }
});
