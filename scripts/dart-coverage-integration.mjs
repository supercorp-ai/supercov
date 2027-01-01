#!/usr/bin/env node
// End-to-end gate for Dart: the suites of two fixtures, one under `dart test`
// and one under `flutter test`.
//
//   node scripts/dart-coverage-integration.mjs [dart] [flutter]
//
// The fixtures' tests leave out a known few outcomes (GAPS below): those and
// no others have to read as uncovered, and each line has to name the tests
// that ran it. Then programs and isolates that a test starts, tests that fail,
// are skipped, are tried again or end their process, set-ups of several tests,
// what the command writes, and which tests a change affects. Then the mutants
// of each fixture, every one with the verdict a person gives it.
import assert from 'node:assert/strict';
import { cpSync, existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { assertAssessed } from './assess-with-stand-in.mjs';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${windows ? '.exe' : ''}`);
const launcher = resolve(repository, 'bin/supercov.js');
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-dart-coverage-'));
const environment = { ...process.env, SUPERCOV_RUST_BINARY: binary, NO_COLOR: '1' };
const asked = process.argv.length > 2 ? process.argv.slice(2) : ['dart', 'flutter'];

// What the tests in `test` leave out.
const GAPS = {
  'lib/shapes.dart': [
    '13 mcdc TFT -> T',
    '21 branch true',
    "22 statement return 'negative';",
    '26 branch false',
    '31 branch case List()',
    "38 statement return 'list';",
    '45 branch assignment skipped',
    '47 branch right value used',
    '51 branch on StateError catch (error)',
    '56 statement return error.message;',
    '69 branch _ when month.isNegative',
    '72 branch true',
  ],
  'lib/src/totals.dart': ['5 branch zero iterations', '11 branch true', '12 statement total -= 100;', '14 branch true'],
};
const FLUTTER_GAPS = {
  'lib/counter.dart': [
    '17 branch right value used',
    '21 branch null, the rest skipped',
    '36 branch true',
    '36 mcdc TT -> T',
    '36 mcdc TF -> F and TT -> T',
    '38 function () => setState(() => _count = 0)',
    '38 function () => _count = 0',
    '38 statement setState(() => _count = 0)',
    '38 statement _count = 0',
  ],
};

// How the mutants of the fixtures end, where that is not `killed`.
const LEFT = {
  'lib/shapes.dart': [
    '26:14 EqualityOperator survived',
    '26:18 NumberLiteral survived',
    // The program counts what nothing reads.
    '58:7 UpdateOperator survived',
  ],
  'lib/src/totals.dart': [
    '8:26 UpdateOperator timeout',
    '11:10 EqualityOperator survived',
    '11:18 NumberLiteral survived',
    '15:5 UpdateOperator timeout',
    '16:12 EqualityOperator survived',
    '16:20 NumberLiteral survived',
  ],
};
// Under the tests that start a program and an isolate, which reach less.
const PROCESSES = {
  killed: 12,
  left: { 'lib/greeting.dart': ['1:43 BooleanLiteral survived'], 'lib/shapes.dart': ['21:9 EqualityOperator survived', '21:13 NumberLiteral survived'] },
  killers: { 'lib/greeting.dart:3 ReturnValue': 'a program of the project', 'lib/shapes.dart:22 ReturnValue': 'an isolate', 'lib/shapes.dart:33 ReturnValue': 'a server' },
};
const FLUTTER_LEFT = { 'lib/counter.dart': ['36:22 NumberLiteral survived', '36:27 BooleanLiteral survived'] };

const run = (program, args, cwd, { shell = windows, env = environment } = {}) => {
  const result = spawnSync(program, args, { cwd, encoding: 'utf8', env, shell, maxBuffer: 1 << 26 });
  assert.equal(result.error, undefined, `${program} did not start: ${result.error}`);
  return result;
};

const supercov = (project, args, extra = {}) => run(process.execPath, [launcher, ...args], project, { shell: false, env: { ...environment, ...extra } });

/** Measures `command`, which has to exit with `status`. */
function measured(project, command, status = 0) {
  const result = supercov(project, ['--', ...command]);
  assert.equal(result.status, status, `${command.join(' ')}\n${result.stdout}\n${result.stderr}`);
  assert.match(result.stdout, /\[coverage\] evidence:/u);
  return result;
}

function query(project, args) {
  const result = supercov(project, ['runs', 'latest', ...args, '--json']);
  assert.equal(result.status, 0, `runs latest ${args.join(' ')}: ${result.stdout}${result.stderr}`);
  return JSON.parse(result.stdout).data;
}

const testsOf = (project, line) => query(project, ['line', line]).tests.map((test) => test.name).sort();
const outcomes = (project) => {
  const { passed, failed, skipped } = query(project, []).testOutcomes;
  return { passed, failed, skipped };
};

/** A fixture in a repository of its own, its packages resolved. */
function installed(tool) {
  const project = resolve(temporary, tool);
  cpSync(resolve(repository, `tests/fixtures/${tool}-coverage`), project, { recursive: true });
  assert.equal(run('git', ['init', '-q', '.'], project, { shell: false }).status, 0);
  const got = run(tool, ['pub', 'get'], project);
  assert.equal(got.status, 0, `dart-coverage integration needs ${tool} on PATH and pub.dev\n${got.stdout}${got.stderr}`);
  return project;
}

/** The totals of the latest run, which was complete, and what it left out. */
function assertCoverage(project, { totals, tests, gaps, runner }) {
  const summary = query(project, []);
  const { lines, branches, coveredConditions, conditions } = summary.coverage;
  assert.deepEqual([lines.covered, lines.total, branches.covered, branches.total, coveredConditions, conditions], totals, JSON.stringify(summary.coverage));
  assert.equal(summary.tests, tests);
  assert.equal(summary.testExitCode, 0);
  assert.equal(summary.measurement.complete, true, JSON.stringify(summary.measurement));
  for (const [file, expected] of Object.entries(gaps)) {
    const obligations = query(project, ['file', file]).gapLines.flatMap(({ line, obligations }) => obligations.map((each) => ({ ...each, line })));
    const found = obligations.filter(({ kind }) => kind !== 'line').map((each) => `${each.line} ${each.kind} ${each.neededVector ?? each.missing ?? each.source ?? ''}`.trim());
    assert.deepEqual(found, expected, file);
  }
  assert.match(supercov(project, ['runs', 'latest', 'runners']).stdout, new RegExp(`^${runner}\\s+${tests} test\\(s\\)`, 'u'));
}

/** What git would list in the project: the tools' own directories and no more. */
function assertClean(project, before) {
  const after = run('git', ['status', '--porcelain', '--ignored'], project, { shell: false }).stdout;
  assert.equal(after.replace('!! .supercov/\n', ''), before);
}
const listed = (project) => run('git', ['status', '--porcelain', '--ignored'], project, { shell: false }).stdout;

/** Runs every mutant the tests of `command` reach, and tells how each ended. */
function assertMutants(project, command, { killed, left, killers }) {
  const result = supercov(project, ['mutants', '--json', '--', ...command]);
  assert.equal(result.status, 0, `mutants: ${result.stdout}\n${result.stderr}`);
  const ran = query(project, ['mutants', '--limit', '0']).mutants.filter(({ strong }) => strong && strong.status !== 'no-coverage');
  const others = {};
  const caught = {};
  for (const { id, strong } of ran) {
    const [, file, line, column, mutator] = /^(.*?):(\d+):(\d+)-\d+:\d+:([^:]+)/u.exec(id);
    if (strong.status === 'killed') caught[`${file}:${line} ${mutator}`] = strong.killedBy;
    else (others[file] ??= []).push({ line: +line, column: +column, said: `${line}:${column} ${mutator} ${strong.status}` });
  }
  for (const [file, found] of Object.entries(others)) {
    others[file] = found.sort((a, b) => a.line - b.line || a.column - b.column).map(({ said }) => said);
  }
  assert.deepEqual(others, left, result.stdout);
  assert.equal(ran.length - Object.values(left).flat().length, killed);
  for (const [place, name] of Object.entries(killers)) assert.ok(caught[place]?.endsWith(`::${name}`), `${place} expected ${name}, got ${caught[place]}`);
  // The run holds its mutants, so nothing is measured or run again.
  const again = supercov(project, ['mutants', '--', ...command]);
  assert.equal(again.status, 0, again.stderr);
  assert.doesNotMatch(again.stderr, /measuring first/u);
  assert.match(again.stdout, /ran 0 mutant\(s\)/u, again.stdout);
}

async function dart() {
  const project = installed('dart');
  const before = listed(project);
  const plain = run('dart', ['test'], project);
  assert.equal(plain.status, 0, `${plain.stdout}\n${plain.stderr}`);
  // The second run goes on from what the first compiled.
  for (const _ of ['clean', 'again']) {
    const told = measured(project, ['dart', 'test']);
    assert.match(told.stderr, /\[supercov\] Dart coverage: 13 test\(s\) across 4 source file\(s\)/u, told.stderr);
    assertCoverage(project, { totals: [35, 45, 30, 45, 4, 5], tests: 13, gaps: GAPS, runner: 'dart-test' });
  }
  assertClean(project, before);
  const vectors = query(project, ['decision', 'lib/shapes.dart:13']).decisions[0].vectors;
  const written = vectors.map(({ values, outcome }) => `${values.map((value) => (value === null ? '-' : value ? 'T' : 'F')).join('')} ${outcome ? 'T' : 'F'}`);
  assert.deepEqual(written.sort(), ['F-- F', 'TFF F', 'TT- T']);
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:14'), ['classify both']);
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:24'), ['sizes']);
  // What an asynchronous test reaches is its own, after each wait too.
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:54'), ['work that is done, and work that is not']);
  assert.deepEqual(testsOf(project, 'lib/src/totals.dart:21'), ['0', '1', '9']);
  assert.equal(query(project, ['--tag', 'slow']).tests, 1);
  console.log('[dart-coverage] dart test: each of its 13 tests is told apart, with exact totals');

  // The earlier test's callback reaches a line the running test has already
  // visited. Both tests get credit, regardless of which one came first.
  measured(project, ['dart', 'test', 'suites/callback_test.dart']);
  assert.deepEqual(outcomes(project), { passed: 2, failed: 0, skipped: 0 });
  for (const line of [14, 17, 22, 24]) {
    assert.deepEqual(testsOf(project, `lib/shapes.dart:${line}`), ['invokes', 'registers']);
  }
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:33'), ['registers']);
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:38'), ['invokes']);

  // The synchronous caller must recover its own test after a nested call
  // from a different zone. Both calls run the same body, in opposite roles.
  const owner = resolve(project, 'lib/owner.dart');
  const nested = resolve(project, 'suites/nested_test.dart');
  writeFileSync(owner, `int visit(bool inner, void Function() callback) {
  var n = 0;
  n++;
  n++;
  callback();
  n++;
  if (inner) return n;
  return n + 1;
}
`);
  writeFileSync(nested, `import 'dart:async';
import 'package:shop/owner.dart';
import 'package:test/test.dart';

void main() {
  late void Function() callback;
  test('inner', () {
    callback = Zone.current.bindCallback(() { visit(true, () {}); });
  });
  test('outer', () { expect(visit(false, callback), 4); });
}
`);
  measured(project, ['dart', 'test', 'suites/nested_test.dart']);
  assert.deepEqual(outcomes(project), { passed: 2, failed: 0, skipped: 0 });
  for (const line of [2, 5, 6]) {
    assert.deepEqual(testsOf(project, `lib/owner.dart:${line}`), ['inner', 'outer']);
  }
  assert.deepEqual(testsOf(project, 'lib/owner.dart:8'), ['outer']);
  rmSync(nested);
  rmSync(owner);

  // What runs in a program or an isolate that a test starts is that test's.
  measured(project, ['dart', 'test', 'suites/processes_test.dart']);
  assert.deepEqual(outcomes(project), { passed: 4, failed: 0, skipped: 0 });
  assert.deepEqual(testsOf(project, 'bin/greet.dart:4'), ['a program of the project']);
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:22'), ['an isolate']);
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:33'), ['a server']);
  assert.deepEqual(testsOf(project, 'lib/greeting.dart:6'), ['here']);
  assert.equal(query(project, []).measurement.complete, true);

  // A test that failed ran what it ran, and proves nothing by it. One fails
  // once it is over, and Dart says so too.
  measured(project, ['dart', 'test', 'suites/failing_test.dart'], 1);
  assert.deepEqual(outcomes(project), { passed: 2, failed: 3, skipped: 3 });
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:38'), ['passes']);

  // A test that is tried again is what its last attempt was: what one that
  // failed reached proves nothing.
  measured(project, ['dart', 'test', 'suites/retried_test.dart'], 1);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 1, skipped: 0 });
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:24'), ['passes in the end']);

  // The process ends in the middle of a test: the one before it passed, it
  // failed, and the one after it never ran. The run says that it is not whole.
  measured(project, ['dart', 'test', 'suites/ending_test.dart'], 3);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 1, skipped: 0 });
  assert.equal(query(project, []).measurement.complete, false);

  // What a set-up of several started goes on in the tests, and is theirs.
  measured(project, ['dart', 'test', 'suites/sets_up_test.dart']);
  assert.deepEqual(outcomes(project), { passed: 3, failed: 0, skipped: 0 });
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:24'), ['of zero']);
  assert.deepEqual(testsOf(project, 'lib/shapes.dart:22'), ['of less']);

  // A program compiled ahead of time, and the ways to say `dart test`.
  // On Windows, Dart 3.0 itself now and then waits for ever for the end of
  // such a program: 6 of 913 runs without Supercov, 8 of 913 with it.
  const told = run('dart', ['--version'], project);
  if (!(windows && /version: 3\.0\./u.test(told.stdout + told.stderr))) {
    measured(project, ['dart', 'test', '--compiler=exe', 'test/more']);
    assert.equal(query(project, []).tests, 3);
  }
  measured(project, ['dart', 'run', 'test', 'test/more']);
  assert.equal(query(project, []).tests, 3);

  // What the command writes is in the project, about the project.
  // An older package:test writes no lcov.info itself, and one of Windows on
  // ARM finds no service of the Dart VM to ask.
  const lcov = run('dart', ['test', '--coverage-path=coverage/lcov.info', 'test/more'], project).status === 0;
  rmSync(resolve(project, 'coverage'), { recursive: true, force: true });
  const reports = lcov ? ['report.json', 'coverage/lcov.info'] : ['report.json'];
  measured(project, ['dart', 'test', '--file-reporter=json:report.json', ...(lcov ? ['--coverage-path=coverage/lcov.info'] : [])]);
  for (const file of reports) {
    const report = readFileSync(resolve(project, file), 'utf8');
    assert.match(report, /shapes(_test)?\.dart/u, file);
    assert.doesNotMatch(report, /\.supercov/u, `${file}\n${report.slice(0, 3000)}`);
  }

  measured(project, ['dart', 'test']);
  // Each statement is asked about by a test that ran it, shown by itself.
  await assertAssessed(binary, project, environment, [
    { test: 'sizes', has: /test\('sizes'[^]*'large'/u, not: /test\('(?:kinds|lengths|both)'/u },
    { test: 'initials', has: /setUpAll[^]*test\('initials'/u, not: /test\('(?:kinds|seasons|both)'/u },
  ]);

  // A change to one function affects the test that ran it.
  const shapes = resolve(project, 'lib/shapes.dart');
  const source = readFileSync(shapes, 'utf8');
  writeFileSync(shapes, source.replace("return 'empty';", "return 'none';"));
  const affected = supercov(project, ['runs', 'latest', 'tests', 'affected', '--names']);
  assert.equal(affected.status, 0, affected.stderr);
  assert.deepEqual(affected.stdout.trim().split('\n'), ['sizes']);
  writeFileSync(shapes, source);

  assertMutants(project, ['dart', 'test'], {
    killed: 28,
    left: LEFT,
    killers: { 'lib/shapes.dart:14 ReturnValue': 'classify both', 'lib/shapes.dart:45 RemovedAssignment': 'lengths', 'lib/src/totals.dart:21 LogicalOperator': '0' },
  });
  // The tests that ran what survived are known after an edit too.
  const greeting = resolve(project, 'lib/greeting.dart');
  const greets = readFileSync(greeting, 'utf8');
  writeFileSync(greeting, `${greets}\nint unused(int a) => a + 1;\n`);
  const edited = supercov(project, ['mutants', '--', 'dart', 'test']);
  assert.equal(edited.status, 0, edited.stderr);
  assert.doesNotMatch(edited.stdout, /candidates could not be read/u);
  writeFileSync(greeting, greets);
  // A program and an isolate that a test starts have the mutant on too.
  assertMutants(project, ['dart', 'test', 'suites/processes_test.dart'], PROCESSES);

  // Distinct declarations can have the same title. A literal suffix belongs
  // to its author, and a skipped test still has a place in declaration order.
  const values = resolve(project, 'lib/values.dart');
  const repeated = resolve(project, 'suites/repeated_test.dart');
  writeFileSync(values, `int first() => 5;
int second() => 6;
int third() => 7;
int bracket() => 8;
int ignored() => 9;
`);
  writeFileSync(repeated, `import 'package:shop/values.dart';
import 'package:test/test.dart';

void main() {
  test('shared', () {
    // When the assertion fails, the callback never runs. Keep the
    // assertion and its test name even if the isolate exits first.
    final complete = expectAsync0(() {});
    expect(first(), 5);
    complete();
  });
  test('shared', () => expect(ignored(), 9), skip: true, tags: ['optional']);
  test('shared', () => expect(second(), 6), tags: ['middle']);
  test('shared', () => expect(third(), 7));
  test('shared [2]', () => expect(bracket(), 8));
}
`);
  const sameTitle = ['dart', 'test', 'suites/repeated_test.dart'];
  measured(project, sameTitle);
  assert.deepEqual(outcomes(project), { passed: 4, failed: 0, skipped: 1 });
  const expected = ['shared [1]', 'shared [4]', 'shared [5]', 'shared [2]'];
  for (const [i, name] of expected.entries()) assert.deepEqual(testsOf(project, `lib/values.dart:${i + 1}`), [name]);
  assert.deepEqual(testsOf(project, 'lib/values.dart:5'), []);
  assertMutants(project, sameTitle, {
    killed: 4, left: {},
    killers: Object.fromEntries(expected.map((name, i) => [`lib/values.dart:${i + 1} ReturnValue`, name])),
  });
  measured(project, [...sameTitle, '--tags', 'middle']);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 0, skipped: 0 });
  assert.deepEqual(testsOf(project, 'lib/values.dart:2'), [expected[1]]);
  // Select on the declared name, including its literal brackets. Titles in
  // the report keep the same numbers even when the selection omits a test.
  measured(project, [...sameTitle, '-n', '^shared$', '--plain-name=har']);
  assert.deepEqual(outcomes(project), { passed: 3, failed: 0, skipped: 1 });
  assert.deepEqual(query(project, ['test', '', '--limit', '0']).tests
    .filter((test) => test.outcome === 'skipped').map((test) => test.name), ['shared [3]']);
  measured(project, [...sameTitle, '--exclude-tags=optional']);
  assert.deepEqual(outcomes(project), { passed: 4, failed: 0, skipped: 0 });
  measured(project, [...sameTitle, '-t', 'middle || optional']);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 0, skipped: 1 });
  assert.deepEqual(testsOf(project, 'lib/values.dart:2'), [expected[1]]);
  measured(project, ['dart', 'test', 'suites/repeated_test.dart?full-name=shared%20%5B2%5D']);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 0, skipped: 0 });
  assert.deepEqual(testsOf(project, 'lib/values.dart:4'), ['shared [2]']);
  measured(project, [...sameTitle, '-n', '^shared$', '--total-shards=2', '--shard-index=0']);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 0, skipped: 1 });
  measured(project, [...sameTitle, '--total-shards=2', '--shard-index=1']);
  assert.deepEqual(outcomes(project), { passed: 2, failed: 0, skipped: 0 });
  measured(project, [...sameTitle, '--run-skipped', '-Nshared']);
  assert.deepEqual(outcomes(project), { passed: 5, failed: 0, skipped: 0 });
  assert.deepEqual(testsOf(project, 'lib/values.dart:5'), ['shared [3]']);
  rmSync(repeated);
  rmSync(values);

  // A run that cannot be moved into the store says so, and none is published.
  const unpublished = supercov(project, ['--', 'dart', 'test'], { SUPERCOV_TEST_FAULT: 'fs.rename#lifecycle.publish-run-with-fault.rename' });
  assert.notEqual(unpublished.status, 0, unpublished.stderr);
  assert.match(unpublished.stderr, /test fault at fs \(lifecycle\.publish-run-with-fault\.rename/u, unpublished.stderr);
  assert.doesNotMatch(unpublished.stderr, /panicked/u, unpublished.stderr);
  console.log('[dart-coverage] programs, isolates, failures, what the command writes and affected tests read as they are, and each mutant ends as it should');
}

async function flutter() {
  const project = installed('flutter');
  const plain = run('flutter', ['test'], project);
  assert.equal(plain.status, 0, `${plain.stdout}\n${plain.stderr}`);
  const before = listed(project);
  for (const command of [['flutter', 'test'], ['flutter', 'test', '--coverage']]) {
    const told = measured(project, command);
    assert.match(told.stderr, /\[supercov\] Dart coverage: 3 test\(s\) across 2 source file\(s\)/u, told.stderr);
    assertCoverage(project, { totals: [10, 12, 7, 10, 0, 2], tests: 3, gaps: FLUTTER_GAPS, runner: 'flutter-test' });
    assert.deepEqual(testsOf(project, 'lib/counter.dart:17'), ['counts', 'says when it is full']);
    assert.deepEqual(testsOf(project, 'lib/main.dart:12'), ['counts']);
  }
  // Once: the same questions are answered from what was kept.
  await assertAssessed(binary, project, environment, [{ test: 'counts', has: /testWidgets\('counts'[^]*'Reset'/u, not: /testWidgets\('says/u }]);
  const report = resolve(project, 'coverage/lcov.info');
  assert.ok(existsSync(report), 'flutter test --coverage left no report in the project');
  assert.doesNotMatch(readFileSync(report, 'utf8'), /\.supercov/u);
  rmSync(resolve(project, 'coverage'), { recursive: true });
  assertMutants(project, ['flutter', 'test'], { killed: 9, left: FLUTTER_LEFT, killers: { 'lib/counter.dart:20 UpdateOperator': 'counts', 'lib/counter.dart:21 NegatedCondition': 'says when it is full' } });
  assertClean(project, before);
  console.log('[dart-coverage] flutter test: each of its 3 tests is told apart, with exact totals, and each mutant ends as it should');
}

try {
  for (const tool of asked) await { dart, flutter }[tool]();
} finally {
  if (process.env.KEEP) console.log(temporary);
  else rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 20 });
}
