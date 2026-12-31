#!/usr/bin/env node
// End-to-end conformance gate for the Python frontend, on one interpreter:
// SUPERCOV_PYTHON when set -- CI runs this once per supported CPython, 3.9
// through 3.14 -- otherwise the newest on PATH. The public CLI measures
// serial pytest, xdist, reruns, a killed worker, signalled children,
// concurrency adapters, unittest and the position corpus, and every total is
// pinned: the suites that avoid `match` must produce identical numbers on
// every interpreter, and the full suites (3.10+) theirs. Then what probes
// compiled at import have to get right on their own: bytecode left in
// pytest's cache, nothing written into the project, and what cannot be
// observed declared rather than missed. The coverage.py fixture remains an
// independent line/branch-outcome oracle; coverage.py itself is never
// imported by the product path.

import assert from 'node:assert/strict';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, delimiter, join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';

const repository = resolve(import.meta.dirname, '..');
const binary = (process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`));
const launcher = resolve(repository, 'bin/supercov.js');
const conformanceFixture = resolve(repository, 'tests/fixtures/python-conformance');
const positionFixture = resolve(repository, 'tests/fixtures/python-position-corpus');
const oracleFixture = resolve(repository, 'tests/fixtures/python-pytest');
// The runner spells TEMP as an 8.3 short name; the product resolves paths
// to long names, and a Ruby load path in two spellings loads every file
// twice. Real installations live under long names, so hand it those.
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-python-'));

function interpreterVersion(program) {
  const probe = spawnSync(program, ['-c', 'import sys; print(sys.version_info[0], sys.version_info[1])'], {
    encoding: 'utf8',
  });
  if (probe.status !== 0) return null;
  const [major, minor] = probe.stdout.trim().split(' ').map(Number);
  return { major, minor };
}

// The interpreter named is the one measured: a CI job for 3.9 that quietly
// fell back to the runner's own newer Python would prove nothing about 3.9.
function findInterpreter() {
  const named = process.env.SUPERCOV_PYTHON;
  const candidates = named
    ? [named]
    : ['python3.14', 'python3.13', 'python3.12', 'python3.11', 'python3.10', 'python3.9', 'python3', 'python'];
  for (const candidate of candidates) {
    const version = interpreterVersion(candidate);
    if (version && version.major === 3 && version.minor >= 9) return { program: candidate, version };
  }
  throw new Error(
    named
      ? `SUPERCOV_PYTHON=${named} is not CPython 3.9 or newer`
      : 'python integration needs CPython 3.9 or newer on PATH (or SUPERCOV_PYTHON)',
  );
}

function run(program, args, options = {}) {
  const result = spawnSync(program, args, { encoding: 'utf8', ...options });
  assert.equal(result.status, 0, `${program} ${args.join(' ')}\n${result.stdout}\n${result.stderr}`);
  return result;
}

function createProject(source, name) {
  const project = resolve(temporary, name);
  cpSync(source, project, { recursive: true });
  run('git', ['init', '-q', '.'], { cwd: project });
  return project;
}

function environmentFor(project, venv) {
  const environment = {
    ...process.env,
    SUPERCOV_RUST_BINARY: binary,
    PATH: `${resolve(venv, process.platform === 'win32' ? 'Scripts' : 'bin')}${delimiter}${process.env.PATH}`,
    SUPERCOV_PROJECT_ROOT: project,
  };
  delete environment.PYTHONPATH;
  delete environment.PYTEST_PLUGINS;
  // The cache scenarios read the bytecode pytest writes.
  delete environment.PYTHONDONTWRITEBYTECODE;
  return environment;
}

function supercov(project, args, environment) {
  return spawnSync(process.execPath, [launcher, ...args], {
    cwd: project,
    encoding: 'utf8',
    env: environment,
  });
}

function successfulSupercov(project, args, environment) {
  const result = supercov(project, args, environment);
  assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
  return result;
}


function query(project, args, environment) {
  const result = successfulSupercov(project, [...args, '--json'], environment);
  const payload = JSON.parse(result.stdout);
  assert.equal(payload.ok, true, result.stdout);
  return payload.data;
}

function decisionVectors(project, location, environment, filter = null) {
  const args = ['runs', 'latest', 'decision', location];
  if (filter) args.push('--filter', filter);
  const decision = query(project, args, environment).decisions[0];
  return decision.vectors
    .map((vector) => `${vector.values.map((value) => (value === null ? '-' : value ? 'T' : 'F')).join('')}->${vector.outcome ? 'T' : 'F'}`)
    .sort();
}

function totals(summary) {
  const coverage = summary.coverage;
  return [
    coverage.lines.covered, coverage.lines.total,
    coverage.statements.covered, coverage.statements.total,
    coverage.functions.covered, coverage.functions.total,
    coverage.branches.covered, coverage.branches.total,
    coverage.coveredConditions, coverage.conditions,
  ];
}

// Lines, statements, functions, branches, conditions: covered then total.
// `core` leaves out tests/test_patterns.py, whose `match` 3.9 cannot parse,
// and has to come out the same on every interpreter.
const FIXTURE_TOTALS = {
  full: [81, 82, 83, 84, 18, 18, 59, 70, 8, 16],
  core: [75, 82, 77, 84, 17, 18, 50, 70, 8, 16],
};
const CORPUS_TOTALS = {
  full: [67, 67, 69, 69, 17, 17, 65, 80, 12, 27],
  core: [61, 67, 63, 69, 16, 17, 55, 80, 12, 27],
};

function assertFixtureTotals(summary, expected = FIXTURE_TOTALS.full) {
  assert.equal(summary.model.variant, 'python-owned-probes');
  assert.equal(summary.measurement.complete, true, JSON.stringify(summary.measurement));
  assert.deepEqual(totals(summary), expected, JSON.stringify(summary.coverage));
  assert.equal(summary.testExitCode, 0);
}

function assertOracleAgreement(project, environment) {
  const expectedCoveredLines = new Set([1, 2, 3, 4, 5, 9, 10, 11, 12, 14]);
  const expectedMissingLines = new Set([6, 13]);
  for (const line of [...expectedCoveredLines, ...expectedMissingLines]) {
    const detail = query(project, ['runs', 'latest', 'line', `src/calculator.py:${line}`], environment);
    assert.equal(
      detail.covered,
      expectedCoveredLines.has(line),
      `coverage.py line differential disagreed at calculator.py:${line}`,
    );
  }
  const expectedMissingOutcomes = new Map([[2, 0], [4, 1], [10, 0], [12, 1]]);
  for (const [line, expected] of expectedMissingOutcomes) {
    const detail = query(project, ['runs', 'latest', 'line', `src/calculator.py:${line}`], environment);
    const missing = detail.remaining.filter((obligation) => obligation.kind === 'branch').length;
    assert.equal(missing, expected, `coverage.py branch differential disagreed at calculator.py:${line}`);
  }
}

try {
  const { program: python, version } = findInterpreter();
  // `match` arrived in 3.10 and `except*` in 3.11.
  const hasMatch = version.minor >= 10;
  const hasExceptStar = version.minor >= 11;
  const venv = resolve(temporary, 'venv');
  run(python, ['-m', 'venv', venv]);
  const venvPython = resolve(venv, process.platform === 'win32' ? 'Scripts/python.exe' : 'bin/python');
  run(venvPython, [
    '-m', 'pip', 'install', '--disable-pip-version-check', '-q',
    'pytest', 'pytest-xdist', 'pytest-rerunfailures', 'pytest-subtests',
  ]);

  const project = createProject(conformanceFixture, 'conformance');
  const environment = environmentFor(project, venv);
  const suite = hasMatch ? ['tests'] : ['tests', '--ignore=tests/test_patterns.py'];
  const ranTestFiles = ['tests/test_shapes.py', 'tests/test_unittest_style.py', ...(hasMatch ? ['tests/test_patterns.py'] : [])];
  const fixtureTotals = hasMatch ? FIXTURE_TOTALS.full : FIXTURE_TOTALS.core;

  // The same suite on every interpreter, the same numbers.
  successfulSupercov(
    project,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests', '--ignore=tests/test_patterns.py'],
    environment,
  );
  assertFixtureTotals(query(project, ['runs', 'latest'], environment), FIXTURE_TOTALS.core);
  // A run that cannot be moved into the store is said, and none is published.
  {
    const unpublished = spawnSync(
      binary,
      ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests', '--ignore=tests/test_patterns.py'],
      { cwd: project, env: { ...environment, SUPERCOV_TEST_FAULT: 'fs.rename#lifecycle.publish-run-with-fault.rename' }, encoding: 'utf8' },
    );
    assert.notEqual(unpublished.status, 0, unpublished.stderr);
    assert.match(unpublished.stderr, /test fault at fs \(lifecycle\.publish-run-with-fault\.rename/u, unpublished.stderr);
    assert.doesNotMatch(unpublished.stderr, /panicked/u, unpublished.stderr);
  }
  // A command that fails before any test runs keeps its own status:
  // pytest's 5 when nothing is selected, 4 for a path that is not there.
  for (const [extra, status] of [[['-k', 'no_such_test_name'], 5], [['tests/no_such_file.py'], 4]]) {
    const ran = spawnSync(
      binary,
      ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests', '--ignore=tests/test_patterns.py', ...extra],
      { cwd: project, env: environment, encoding: 'utf8' },
    );
    assert.equal(ran.status, status, `${extra.join(' ')}\n${ran.stdout}\n${ran.stderr}`);
    assert.match(ran.stderr, /exited \d+ before any test reported an outcome/u, ran.stderr);
  }

  const serial = successfulSupercov(
    project,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', ...suite],
    environment,
  );
  assert.match(serial.stdout, /\[coverage\] evidence:/);
  // Publication keeps the evidence and analyses none of it: the first query
  // builds the index and keeps it.
  const evidencePath = serial.stdout.match(/\[coverage\] evidence: (.+)/)[1].trim();
  const runDirectory = evidencePath.slice(0, -'evidence.raw.gz'.length);
  assert.ok(!existsSync(resolve(runDirectory, 'query-index.v1.bin')), 'publication analysed the run');
  assert.match(serial.stderr, /\[supercov\] timings .* evidence=\d+(?:\.\d)?ms publication=\d+(?:\.\d)?ms total=/);
  assert.match(serial.stderr, new RegExp(`${hasMatch ? 14 : 13} test\\(s\\) across 3 source file\\(s\\)`));
  assert.match(serial.stderr, new RegExp(`interpreter process\\(es\\) on Python 3\\.${version.minor}\\.`));
  assertFixtureTotals(query(project, ['runs', 'latest'], environment), fixtureTotals);
  assert.deepEqual(
    decisionVectors(project, 'app/shapes.py:26', environment),
    ['TF->T', 'TT->F'],
    'not (a and b) keeps both operands as conditions',
  );

  // test_account builds its Account before its first assertion: that line
  // is the assertion's evidence, and must be linked to it.
  const beforeAssertion = query(project, ['runs', 'latest', 'line', 'app/shapes.py:70'], environment);
  assert.ok(
    beforeAssertion.phases.some((phase) => phase.kind === 'assertion' && phase.source.endsWith('test_account')),
    `evidence before the first assertion links to it: ${JSON.stringify(beforeAssertion.phases)}`,
  );
  const comprehension = query(project, ['runs', 'latest', 'decision', 'app/shapes.py:12'], environment);
  assert.equal(comprehension.decisions[0].executed, true, 'comprehension filter mapped by offset order');
  const subprocessLine = query(project, ['runs', 'latest', 'line', 'app/shapes.py:34'], environment);
  assert.match(JSON.stringify(subprocessLine), /test_thread_and_subprocess/, 'child interpreter inherits exact identity');
  const exceptions = query(project, ['runs', 'latest', 'line', 'app/shapes.py:81'], environment);
  assert.doesNotMatch(JSON.stringify(exceptions), /not observed: try completed/, 'try completion is structural');

  successfulSupercov(
    project,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', '-n', '2', ...suite],
    environment,
  );
  assertFixtureTotals(query(project, ['runs', 'latest'], environment), fixtureTotals);

  const rerun = successfulSupercov(
    project,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests_extended/test_rerun.py'],
    environment,
  );
  assert.match(rerun.stderr, /1 test\(s\) across 3 source file\(s\)/, 'retry count is one logical test');
  const rerunSummary = query(project, ['runs', 'latest'], environment);
  assert.equal(rerunSummary.tests, 1);
  assert.equal(rerunSummary.testOutcomes.flaky, 1);
  assert.deepEqual(decisionVectors(project, 'app/shapes.py:26', environment, 'failed'), ['TF->T']);
  assert.deepEqual(decisionVectors(project, 'app/shapes.py:26', environment, 'passed'), ['TT->F']);

  // pytest's own verdicts: an xfail that fails is not a failure, one that
  // passes is a pass unless the mark is strict, and a fixture that errors in
  // setup or teardown fails its test.
  const expected = supercov(
    project,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests_extended/test_expected.py'],
    environment,
  );
  assert.equal(expected.status, 1, `${expected.stdout}\n${expected.stderr}`);
  const expectedSummary = query(project, ['runs', 'latest'], environment);
  assert.deepEqual(
    [expectedSummary.testOutcomes.passed, expectedSummary.testOutcomes.failed, expectedSummary.testOutcomes.skipped],
    [1, 3, 1],
    JSON.stringify(expectedSummary.testOutcomes),
  );
  for (const [name, outcome] of [
    ['test_expected_failure', 'skipped'],
    ['test_unexpected_pass', 'passed'],
    ['test_strict_unexpected_pass', 'failed'],
    ['test_setup_error', 'failed'],
    ['test_teardown_error', 'failed'],
  ]) {
    const [test] = query(project, ['runs', 'latest', 'test', `tests_extended/test_expected.py::${name}`], environment).tests;
    assert.equal(test.outcome, outcome, `${name}: ${JSON.stringify(test.attempts)}`);
  }

  const crashEnvironment = {
    ...environment,
    SUPERCOV_PYTHON_CRASH_MARKER: resolve(temporary, 'worker-crashed'),
  };
  successfulSupercov(
    project,
    [
      '--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider',
      '-n', '1', '--reruns', '1', 'tests_extended/test_crash.py',
    ],
    crashEnvironment,
  );
  const crashSummary = query(project, ['runs', 'latest'], crashEnvironment);
  assert.equal(crashSummary.tests, 1);
  assert.equal(crashSummary.testOutcomes.flaky, 1);
  assert.deepEqual(
    decisionVectors(project, 'app/shapes.py:26', crashEnvironment),
    ['TF->T', 'TT->F'],
    "the killed worker's slot keeps the decision it recorded before os._exit",
  );
  assert.deepEqual(decisionVectors(project, 'app/shapes.py:26', crashEnvironment, 'failed'), ['TF->T']);

  successfulSupercov(
    project,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests_extended/test_concurrency.py'],
    environment,
  );
  const smallLine = query(project, ['runs', 'latest', 'line', 'app/shapes.py:35'], environment);
  assert.match(JSON.stringify(smallLine), /test_thread_pool_first_context/);
  const largeLine = query(project, ['runs', 'latest', 'line', 'app/shapes.py:37'], environment);
  const largeOwners = JSON.stringify(largeLine);
  assert.match(largeOwners, /test_reused_thread_pool_gets_new_context/);
  assert.match(largeOwners, /test_spawned_multiprocessing_context/);
  assert.match(largeOwners, /test_interleaved_asyncio_tasks_keep_one_test_context/);

  // A function that is still running when a test ends goes on in another
  // context, and what it reaches again there is that context's too: what it
  // took as it began says only what the first one has.
  const relay = resolve(project, 'app/relay.py');
  const relayTests = resolve(project, 'tests_extended/test_relay.py');
  writeFileSync(relay, [
    'def relay(cases, result):',
    '    count = 0',
    '    for case in cases:',
    '        count += 1',
    '        case.run(result)',
    '    return count',
    '',
  ].join('\n'));
  writeFileSync(relayTests, [
    'import unittest',
    'from app.relay import relay',
    'class Inner(unittest.TestCase):',
    '    def runTest(self):',
    '        pass',
    'class RelayCases(unittest.TestCase):',
    '    def test_relay(self):',
    '        self.assertEqual(relay([Inner(), Inner()], unittest.TestResult()), 2)',
    '',
  ].join('\n'));
  successfulSupercov(
    project,
    ['--', 'python', '-m', 'unittest', '-q', 'tests_extended.test_relay.RelayCases'],
    environment,
  );
  const relayed = query(project, ['runs', 'latest', 'line', 'app/relay.py:4'], environment).confidence.tests;
  assert.equal(relayed.length, 2, `the first turn is the test's, the second is not: ${relayed}`);
  rmSync(relay);
  rmSync(relayTests);

  // An isolated case keeps its own async context across its phases. Only
  // the recorder's variables should change when a phase starts.
  const asyncProject = resolve(temporary, 'async-cases');
  mkdirSync(asyncProject);
  run('git', ['init', '-q', '.'], { cwd: asyncProject });
  const asyncEnv = environmentFor(asyncProject, venv);
  const isolatedSource = resolve(asyncProject, 'isolated.py');
  const isolatedTests = resolve(asyncProject, 'test_isolated.py');
  writeFileSync(isolatedSource, `def setup():
    return "bound"

def read_a(value):
    return value < 2

def read_b(value):
    return value > 2

def close():
    return "closed"

def cleanup():
    return "clean"
`);
  writeFileSync(isolatedTests, `import asyncio
import contextvars
import unittest
import isolated

value = contextvars.ContextVar('value', default='outside')

class TestAsync(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.assertEqual(value.get(), 'outside')
        value.set(isolated.setup())
        self.addAsyncCleanup(self.cleanup)

    async def test_a(self):
        self.assertEqual(value.get(), 'bound')
        await asyncio.sleep(0)
        self.assertFalse(isolated.read_a(2))

    async def test_b(self):
        self.assertEqual(value.get(), 'bound')
        self.assertFalse(isolated.read_b(2))

    async def asyncTearDown(self):
        self.assertEqual(value.get(), 'bound')
        self.assertEqual(isolated.close(), 'closed')

    async def cleanup(self):
        self.assertEqual(value.get(), 'bound')
        self.assertEqual(isolated.cleanup(), 'clean')
`);
  for (const [runner, target, prefix] of [
    ['unittest', 'test_isolated', 'test_isolated.TestAsync.'],
    ['pytest', 'test_isolated.py', 'test_isolated.py::TestAsync::'],
  ]) {
    const measure = process.platform === 'win32' ? asyncEnv : { ...asyncEnv, SUPERCOV_MUTANTS: '1' };
    successfulSupercov(asyncProject, ['--', 'python', '-m', runner, '-q', target], measure);
    assert.equal(query(asyncProject, ['runs', 'latest'], asyncEnv).testOutcomes.passed, 2);
    for (const [line, phase, cases] of [
      [2, 'setup', ['test_a', 'test_b']],
      [5, 'call', ['test_a']],
      [8, 'call', ['test_b']],
      [11, 'teardown', ['test_a', 'test_b']],
      [14, 'teardown', ['test_a', 'test_b']],
    ]) {
      const detail = query(asyncProject, ['runs', 'latest', 'line', `isolated.py:${line}`], asyncEnv);
      assert.deepEqual(detail.confidence.tests.sort(), cases.map((name) => prefix + name));
      // pytest runs a TestCase, including its setUp and tearDown, inside the call.
      const operation = runner === 'pytest' ? 'pytest call' : `unittest ${phase}`;
      assert.deepEqual(detail.phases.map((entry) => entry.operation), cases.map(() => operation));
    }
    if (process.platform !== 'win32') {
      successfulSupercov(asyncProject, ['runs', 'latest', 'mutants', 'test', '--json'], asyncEnv);
      const { mutants } = query(asyncProject, ['runs', 'latest', 'mutants', '--limit', '0'], asyncEnv);
      for (const [line, operator, name] of [[5, '<=', 'test_a'], [8, '>=', 'test_b']]) {
        const { strong } = mutants.find(({ id }) =>
          id.startsWith(`isolated.py:${line}:`) && id.endsWith(`:EqualityOperator:${operator}`),
        );
        assert.equal(strong.status, 'killed');
        assert.equal(strong.tests, 1);
        assert.equal(strong.killedBy, prefix + name);
      }
    }
  }

  successfulSupercov(
    project,
    [
      '--', 'python', '-m', 'unittest', '-q',
      'tests_extended.test_unittest_subtests.SubTestCases.test_passing_subtests',
    ],
    environment,
  );
  const subtestLine = query(project, ['runs', 'latest', 'line', 'app/shapes.py:35'], environment);
  assert.match(JSON.stringify(subtestLine), /SubTestCases\.test_passing_subtests/);
  const failedSubtest = supercov(
    project,
    [
      '--', 'python', '-m', 'unittest', '-q',
      'tests_extended.test_unittest_subtests.SubTestCases.test_failing_subtest_rolls_up',
    ],
    environment,
  );
  assert.equal(failedSubtest.status, 1, `${failedSubtest.stdout}\n${failedSubtest.stderr}`);
  const failedSubtestSummary = query(project, ['runs', 'latest'], environment);
  assert.equal(failedSubtestSummary.testOutcomes.failed, 1);
  assert.equal(failedSubtestSummary.measurement.complete, true, JSON.stringify(failedSubtestSummary.measurement));

  // pytest-subtests reports every subtest as its own result under the same
  // node id and the same call phase, so an attempt carries several outcomes
  // for the identity a phase id is derived from. Each became a phase of its
  // own with the same id, the run was refused whole, and a suite of 6872 tests
  // lost two and three-quarter hours of measurement to it (#40). The same
  // subtests as above, under the runner that narrates them one by one.
  successfulSupercov(
    project,
    [
      '--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider',
      'tests_extended/test_unittest_subtests.py::SubTestCases::test_passing_subtests',
    ],
    environment,
  );
  const pytestSubtests = query(project, ['runs', 'latest'], environment);
  assert.equal(pytestSubtests.tests, 1, 'the subtests are the one test that ran them');
  assert.equal(pytestSubtests.testOutcomes.passed, 1);
  assert.match(
    JSON.stringify(query(project, ['runs', 'latest', 'line', 'app/shapes.py:35'], environment)),
    /test_passing_subtests/,
    'the coverage the subtests recorded belongs to the test that ran them',
  );

  // And a subtest that fails fails its test, rather than folding into a pass.
  const failedPytestSubtest = supercov(
    project,
    [
      '--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider',
      'tests_extended/test_unittest_subtests.py::SubTestCases::test_failing_subtest_rolls_up',
    ],
    environment,
  );
  assert.equal(
    failedPytestSubtest.status,
    1,
    `${failedPytestSubtest.stdout}\n${failedPytestSubtest.stderr}`,
  );
  assert.doesNotMatch(
    `${failedPytestSubtest.stdout}${failedPytestSubtest.stderr}`,
    /duplicate frontend phase/,
    'the run is published rather than refused whole',
  );
  const failedPytestSummary = query(project, ['runs', 'latest'], environment);
  assert.equal(failedPytestSummary.testOutcomes.failed, 1);

  // One failing and one passing test per runner, reported as such. Everything
  // under `tests/` passes, so a runner whose failure path broke would look
  // fine to the totals above; the Ruby gate found exactly that in test-unit.
  for (const [runner, command] of [
    ['pytest', ['python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests_extended/test_failing.py']],
    ['unittest', ['python', '-m', 'unittest', '-q', 'tests_extended.test_unittest_failing']],
  ]) {
    const result = supercov(project, ['--', ...command], environment);
    assert.equal(result.status, 1, `${runner}: the failing test must fail the command\n${result.stdout}\n${result.stderr}`);
    const summary = query(project, ['runs', 'latest'], environment);
    assert.deepEqual(
      [summary.testOutcomes.passed, summary.testOutcomes.failed],
      [1, 1],
      `${runner} must report one passing and one failing test: ${JSON.stringify(summary.testOutcomes)}`,
    );
    assert.equal(summary.measurement.complete, true, `${runner}: ${JSON.stringify(summary.measurement)}`);
  }

  successfulSupercov(
    project,
    [
      '--', 'python', '-X', 'no_debug_ranges', '-m', 'pytest', '-q',
      '-p', 'no:cacheprovider', 'tests/test_shapes.py::test_chained',
    ],
    environment,
  );
  // Probes are placed from the parse, not from bytecode positions, so an
  // interpreter compiling without column tables measures exactly the same.
  const noDebug = query(project, ['runs', 'latest'], environment);
  assert.equal(noDebug.filesWithMeasurementLimitations, 0, 'no_debug_ranges costs nothing');
  assert.equal(noDebug.measurement.complete, true, JSON.stringify(noDebug.measurement));
  const noDebugLine = query(project, ['runs', 'latest', 'line', 'app/shapes.py:35'], environment);
  assert.equal(noDebugLine.covered, true, 'the line test_chained runs is covered without column tables');

  const isolated = supercov(
    project,
    [
      '--', 'python', '-I', '-m', 'pytest', '-q', '-p', 'no:cacheprovider',
      'tests/test_shapes.py::test_chained',
    ],
    environment,
  );
  assert.notEqual(isolated.status, 0, 'isolated mode must fail closed instead of publishing partial evidence');
  assert.doesNotMatch(isolated.stdout, /\[coverage\] evidence:/);

  const positionProject = createProject(positionFixture, 'positions');
  const positionEnvironment = environmentFor(positionProject, venv);
  const corpusSuite = hasMatch ? ['tests'] : ['tests', '--ignore=tests/test_patterns.py'];
  successfulSupercov(
    positionProject,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', ...corpusSuite],
    positionEnvironment,
  );
  const positionSummary = query(positionProject, ['runs', 'latest'], positionEnvironment);
  const positionFile = query(
    positionProject,
    ['runs', 'latest', 'file', 'src/corpus.py', '--limit', '200'],
    positionEnvironment,
  );
  assert.equal(
    positionSummary.filesWithMeasurementLimitations,
    0,
    `position corpus must map completely: ${JSON.stringify(positionFile.gapLines.filter((line) => line.limitations.length))}`,
  );
  assert.equal(positionSummary.testExitCode, 0);
  assert.deepEqual(
    totals(positionSummary),
    hasMatch ? CORPUS_TOTALS.full : CORPUS_TOTALS.core,
    'position corpus must have identical gaps on every supported interpreter',
  );

  const oracleProject = resolve(temporary, 'oracle');
  mkdirSync(oracleProject, { recursive: true });
  cpSync(resolve(oracleFixture, 'src'), resolve(oracleProject, 'src'), { recursive: true });
  cpSync(resolve(oracleFixture, 'tests'), resolve(oracleProject, 'tests'), { recursive: true });
  run('git', ['init', '-q', '.'], { cwd: oracleProject });
  const oracleEnvironment = environmentFor(oracleProject, venv);
  successfulSupercov(
    oracleProject,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests'],
    oracleEnvironment,
  );
  assertOracleAgreement(oracleProject, oracleEnvironment);

  // A Python script with no test runner is the command's choice, not a
  // Supercov bug: the run says so and keeps no evidence to send.
  const runnerless = resolve(temporary, 'plain');
  mkdirSync(resolve(runnerless, 'tests'), { recursive: true });
  writeFileSync(resolve(runnerless, 'pyproject.toml'), '[project]\nname = "plain"\nversion = "0"\n');
  writeFileSync(resolve(runnerless, 'double.py'), 'def double(x):\n    return x * 2\n');
  writeFileSync(resolve(runnerless, 'tests/check.py'), 'import sys\nsys.path.insert(0, ".")\nfrom double import double\nassert double(2) == 4\n');
  run('git', ['init', '-q', '.'], { cwd: runnerless });
  const unrun = supercov(runnerless, ['--', 'python', 'tests/check.py'], environmentFor(runnerless, venv));
  assert.notEqual(unrun.status, 0, unrun.stderr);
  assert.doesNotMatch(unrun.stderr, /Supercov bug/, unrun.stderr);
  // Each decision outcome is one branch: the export's total is its own
  // records, and the summary's, not the outcomes counted twice.
  successfulSupercov(oracleProject, ['runs', 'report', '--format', 'lcov', '--output', 'oracle.lcov'], oracleEnvironment);
  const tracefile = readFileSync(resolve(oracleProject, 'oracle.lcov'), 'utf8');
  const records = tracefile.split('\n').filter((line) => line.startsWith('BRDA:'));
  const declared = tracefile.split('\n').filter((line) => line.startsWith('BRF:')).reduce((sum, line) => sum + Number(line.slice(4)), 0);
  assert.equal(declared, records.length, tracefile);
  assert.equal(declared, query(oracleProject, ['runs', 'latest'], oracleEnvironment).coverage.branches.total);


  // A suite stops a server it started by signalling it. Python's default
  // SIGTERM ends the process without running atexit, so nothing written at
  // exit would survive -- but evidence goes into an mmap that the kernel has
  // already made durable, which is what makes a killed worker's coverage
  // recoverable at all. Assert that directly, for SIGKILL as well as SIGTERM,
  // because any move back to a buffer flushed at exit would silently undo it.
  const signalProject = resolve(temporary, 'signals');
  mkdirSync(signalProject, { recursive: true });
  writeFileSync(
    resolve(signalProject, 'worker.py'),
    [
      'def handle(kind):',
      '    if kind == "termed":',
      '        first = len(kind)',
      '        return "termed%d" % first',
      '    if kind == "killed":',
      '        second = len(kind)',
      '        return "killed%d" % second',
      '    return "other"',
      '',
    ].join('\n'),
  );
  writeFileSync(
    resolve(signalProject, 'child.py'),
    [
      'import sys',
      'from worker import handle',
      '',
      'for line in sys.stdin:',
      '    sys.stdout.write(handle(line.strip()) + "\\n")',
      '    sys.stdout.flush()',
      '',
    ].join('\n'),
  );
  writeFileSync(
    resolve(signalProject, 'test_signal.py'),
    [
      'import os',
      'import signal',
      'import subprocess',
      'import sys',
      '',
      '',
      'def drive(word, number):',
      '    child = subprocess.Popen(',
      '        [sys.executable, "child.py"],',
      '        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,',
      '    )',
      '    child.stdin.write(word + "\\n")',
      '    child.stdin.flush()',
      '    assert word in child.stdout.readline()',
      '    os.kill(child.pid, number)',
      '    child.wait()',
      '    # POSIX reports a signal death as the negated number. Windows has no',
      '    # signals: os.kill there is TerminateProcess with the number as the',
      '    # exit code, and every kill is already the hard kind.',
      '    expected = number if sys.platform == "win32" else -number',
      '    assert child.returncode == expected, "the child must die from the signal"',
      '',
      '',
      'def test_terminated():',
      '    drive("termed", signal.SIGTERM)',
      '',
      '',
      'def test_hard_killed():',
      '    drive("killed", getattr(signal, "SIGKILL", signal.SIGABRT))',
      '',
    ].join('\n'),
  );
  const signalEnvironment = environmentFor(signalProject, venv);
  successfulSupercov(
    signalProject,
    ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'test_signal.py'],
    signalEnvironment,
  );
  for (const [line, test] of [[3, 'test_terminated'], [6, 'test_hard_killed']]) {
    const detail = query(signalProject, ['runs', 'latest', 'line', `worker.py:${line}`], signalEnvironment);
    assert.match(
      JSON.stringify(detail),
      new RegExp(test),
      `worker.py:${line} must keep the coverage its signalled child produced`,
    );
  }

  // Child supervision must preserve the same observable behavior. Compare
  // plain and measured runs, then verify the direct-script measurement
  // boundary on every interpreter (including those without monitoring).
  const processes = createProject(resolve(repository, 'tests/fixtures/python-subprocess'), 'subprocess-edge-cases');
  const processesEnvironment = environmentFor(processes, venv);
  run('python', ['-m', 'unittest', '-q'], { cwd: processes, env: processesEnvironment });
  successfulSupercov(processes, ['--', 'python', '-m', 'unittest', '-q'], processesEnvironment);
  const processFiles = query(processes, ['runs', 'latest', 'files'], processesEnvironment).files;
  for (const file of ['app/entry_one.py', 'app/entry_two.py']) {
    // The parent imports these files and children run them as scripts. What
    // the imports ran stays measured; the direct runs are declared, so the
    // file reads as a lower bound rather than as unmeasured (issue #40).
    const detail = query(processes, ['runs', 'latest', 'file', file], processesEnvironment);
    assert.ok(detail.counts.totalLines > 0, 'a script the tests also import stays measured');
    assert.ok(detail.counts.coveredLines > 0, 'what its imports ran is counted');
    assert.ok(detail.totalTests > 0, 'the parent also imported this source, retaining its observed test identity');
    assert.equal(processFiles.find(row => row.file === file).measurementLimitations, 1, 'each affected script keeps its own limitation');
  }
  const moduleEntry = query(processes, ['runs', 'latest', 'file', 'app/module_entry.py'], processesEnvironment);
  assert.ok(moduleEntry.counts.coveredLines > 0, 'a module entry goes through the import loader and stays measured');
  assert.equal(moduleEntry.counts.measurementLimitations, 0);

  // A command that never ran its tests is the command's failure, not a
  // Supercov bug with evidence to send: pytest refuses an unknown option.
  const refusedProject = createProject(resolve(repository, 'tests/fixtures/python-subprocess'), 'refused');
  const refused = supercov(refusedProject, ['--', 'python', '-m', 'pytest', '--no-such-option'], environmentFor(refusedProject, venv));
  assert.notEqual(refused.status, 0);
  assert.match(refused.stderr, /before any test reported an outcome/);
  assert.doesNotMatch(refused.stderr, /Supercov bug/);

  // `python -m py_compile` runs py_compile as __main__, where the patch that
  // keeps its bytecode plain was never applied: a measured test that ran it
  // wrote probed bytecode to the ordinary cache (issue #40).
  const compiled = createProject(resolve(repository, 'tests/fixtures/python-subprocess'), 'py-compile');
  const compiledEnvironment = environmentFor(compiled, venv);
  writeFileSync(resolve(compiled, 'test_py_compile.py'), [
    'import marshal, os, pathlib, subprocess, sys, tempfile, unittest',
    '',
    'def names(code):',
    '    found = set(code.co_names)',
    '    for constant in code.co_consts:',
    '        if hasattr(constant, "co_names"):',
    '            found |= names(constant)',
    '    return found',
    '',
    'class PyCompile(unittest.TestCase):',
    '    def test_writes_plain_bytecode(self):',
    '        with tempfile.TemporaryDirectory() as prefix:',
    '            env = dict(os.environ, PYTHONPYCACHEPREFIX=prefix)',
    '            subprocess.run([sys.executable, "-m", "py_compile", "app/entry_one.py"], env=env, check=True)',
    '            [pyc] = list(pathlib.Path(prefix).rglob("entry_one*.pyc"))',
    '            probed = sorted(n for n in names(marshal.loads(pyc.read_bytes()[16:])) if "supercov" in n.lower())',
    '            self.assertEqual(probed, [])',
    '',
  ].join('\n'));
  if (version.minor >= 10) {
    successfulSupercov(compiled, ['--', 'python', '-m', 'unittest', '-q', 'test_py_compile'], compiledEnvironment);
  }

  // -- what probes compiled at import have to get right on their own --------
  // pytest keeps the bytecode it rewrote, site probes included; a plain run
  // after a measured one must not load it, and must not see Supercov at all.
  const venvPath = `${resolve(venv, process.platform === 'win32' ? 'Scripts' : 'bin')}${delimiter}${process.env.PATH}`;
  successfulSupercov(project, ['--', 'python', '-m', 'pytest', '-q', ...suite], environment);
  const plain = spawnSync('python', ['-m', 'pytest', '-q', ...suite], {
    cwd: project,
    encoding: 'utf8',
    env: { ...process.env, PATH: venvPath, PYTHONPATH: '' },
  });
  assert.equal(plain.status, 0, `a plain run after a measured one\n${plain.stdout}\n${plain.stderr}`);
  assert.doesNotMatch(plain.stdout + plain.stderr, /supercov|_scv_/i, 'nothing of Supercov surfaces in a plain run');
  // Nothing is written into the project but pytest's own cache and .supercov.
  const stray = readdirSync(project, { recursive: true })
    .map(String)
    .filter((entry) => !entry.startsWith('.supercov') && !entry.startsWith('.git'))
    .filter((entry) => /supercov|_scv_|\.slot$/i.test(basename(entry)) && !/-supercov-probes\d+(-[0-9a-f]+)?\.pyc$/.test(entry));
  assert.deepEqual(stray, [], 'the project holds no Supercov artefacts outside .supercov and pytest\'s cache');
  assert.equal(run('git', ['check-ignore', '.supercov/runs'], { cwd: project }).stdout.trim(), '.supercov/runs', 'direct Python runs initialize the store ignore file');

  // A measured module pytest rewrites itself -- registered with
  // register_assert_rewrite -- is cached by pytest under its own source's
  // mtime. Its probes are numbered into the run's slot layout, which moves
  // when another measured file changes; bytecode from before must not be
  // loaded after, or its stores land on other obligations' bytes.
  const rewritten = resolve(temporary, 'rewritten');
  mkdirSync(resolve(rewritten, 'app'), { recursive: true });
  mkdirSync(resolve(rewritten, 'tests'), { recursive: true });
  writeFileSync(resolve(rewritten, 'app/__init__.py'), '');
  writeFileSync(resolve(rewritten, 'app/helpers.py'), 'def double(x):\n    y = x * 2\n    return y\n\n\ndef unused(x):\n    return x - 1\n');
  writeFileSync(resolve(rewritten, 'conftest.py'), 'import pytest\npytest.register_assert_rewrite("app.helpers")\n');
  writeFileSync(resolve(rewritten, 'tests/test_helpers.py'), 'from app import helpers\n\n\ndef test_double():\n    assert helpers.double(2) == 4\n');
  run('git', ['init', '-q', '.'], { cwd: rewritten });
  const rewrittenEnvironment = environmentFor(rewritten, venv);
  const helperGaps = () =>
    query(rewritten, ['runs', 'latest', 'file', 'app/helpers.py'], rewrittenEnvironment).gapLines.map((line) => line.line);
  successfulSupercov(rewritten, ['--', 'python', '-m', 'pytest', '-q', 'tests'], rewrittenEnvironment);
  assert.deepEqual(helperGaps(), [6, 7]);
  // A file ahead of it in the plan gains obligations, so its numbering moves.
  writeFileSync(resolve(rewritten, 'app/__init__.py'), 'def a():\n    return 1\n\n\ndef b():\n    return 2\n');
  successfulSupercov(rewritten, ['--', 'python', '-m', 'pytest', '-q', 'tests'], rewrittenEnvironment);
  assert.deepEqual(helperGaps(), [6, 7], 'the rewritten module was measured through its current numbering');
  assert.deepEqual(
    totals(query(rewritten, ['runs', 'latest'], rewrittenEnvironment)).slice(0, 2),
    [6, 9],
    'and nothing it ran was credited to another file',
  );
  const helperCaches = readdirSync(resolve(rewritten, 'app/__pycache__')).filter((name) => name.startsWith('helpers.') && name.includes('-supercov-'));
  assert.equal(helperCaches.length, 1, `one cached rewrite per module, not one per numbering: ${helperCaches}`);

  // What probes cannot observe is declared on its file, never missed. An
  // `except*` clause that matched nothing leaves no trace a probe can see
  // (3.11+); a planned file compiled past the import system runs unprobed,
  // and the 3.12+ detector names it.
  const detects = version.minor >= 12;
  if (hasExceptStar || detects) {
    const declared = createProject(conformanceFixture, 'declared');
    const declaredEnvironment = environmentFor(declared, venv);
    const lines = ['import os'];
    if (hasExceptStar) {
      writeFileSync(
        resolve(declared, 'app/grouped.py'),
        'def grouped(values):\n    count = -1\n    try:\n        raise ExceptionGroup("g", [ValueError(v) for v in values])\n    except* ValueError as group:\n        count = len(group.exceptions)\n    except* TypeError:\n        count = -2\n    return count\n',
      );
      lines.push('from app import grouped', '', 'def test_grouped():', '    assert grouped.grouped([1, 2]) == 2', '');
    }
    lines.push(
      '',
      'def test_unprobed_copy():',
      '    import supercov_probes',
      '    path = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "app", "shapes.py"))',
      '    code = supercov_probes._original_compile(open(path).read(), path, "exec")',
      '    namespace = {"__name__": "app.shapes_plain"}',
      '    exec(code, namespace)',
      '    assert namespace["chained"](3) == "small"',
      '',
    );
    writeFileSync(resolve(declared, 'tests/test_declared.py'), lines.join('\n'));
    successfulSupercov(
      declared,
      ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests/test_declared.py'],
      declaredEnvironment,
    );
    const declaredSummary = query(declared, ['runs', 'latest'], declaredEnvironment);
    assert.equal(declaredSummary.measurement.complete, false, 'a run with declared limitations is not complete');
    const limited = Object.fromEntries(
      query(declared, ['runs', 'latest', 'files', '--limit', '50'], declaredEnvironment)
        .files.filter((file) => file.measurementLimitations > 0)
        .map((file) => [file.file, file.measurementLimitations]),
    );
    const expected = {};
    // Each except* handler has its own unobservable missed alternative.
    if (hasExceptStar) expected['app/grouped.py'] = 2;
    if (detects) expected['app/shapes.py'] = 1;
    assert.deepEqual(limited, expected, 'each declared limitation is named once, on its file');
    // The next run reuses compiled modules. Its denominator and limitation
    // records must be identical even though no AST transformation runs.
    successfulSupercov(
      declared,
      ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', 'tests/test_declared.py'],
      declaredEnvironment,
    );
    const warmLimited = Object.fromEntries(
      query(declared, ['runs', 'latest', 'files', '--limit', '50'], declaredEnvironment)
        .files.filter((file) => file.measurementLimitations > 0)
        .map((file) => [file.file, file.measurementLimitations]),
    );
    assert.deepEqual(warmLimited, expected, 'cached modules retain every measurement limitation');
    assert.equal(query(declared, ['runs', 'latest'], declaredEnvironment).measurement.complete, false);
    if (detects) {
      const files = query(declared, ['runs', 'latest', 'files', '--limit', '50'], declaredEnvironment).files;
      const detail = query(declared, ['runs', 'latest', 'file', 'app/shapes.py'], declaredEnvironment);
      assert.equal(detail.counts.totalLines, 0, 'the deliberately unobserved file is outside the measured denominator');
      assert.equal(files.find(file => file.file === 'app/shapes.py').uncoveredLines, 0, 'the list must not turn unmeasured lines into missed coverage');
    }
  }

  // Strong mutation under pytest (`docs/design/python-mutants.md`): the run
  // records the mutants' values, and the pass forks each mutant's tests
  // after collection, even where the command asks pytest-xdist for workers.
  if (process.platform !== 'win32') {
    const strong = resolve(temporary, 'strong');
    mkdirSync(resolve(strong, 'shop'), { recursive: true });
    mkdirSync(resolve(strong, 'tests'), { recursive: true });
    writeFileSync(resolve(strong, 'shop/__init__.py'), '');
    writeFileSync(
      resolve(strong, 'shop/cart.py'),
      'def shipping(total, express=False):\n    if total >= 50:\n        return 0\n    fee = 5\n    if express:\n        fee += 10\n    return fee\n\n\ndef label(name):\n    return name.upper() + "!"\n\n\ndef countdown(n):\n    while n > 0:\n        n -= 1\n    return n\n',
    );
    writeFileSync(
      resolve(strong, 'tests/test_cart.py'),
      'import pytest\nfrom shop.cart import shipping, label, countdown\n\n\n@pytest.fixture\ndef big():\n    return 80\n\n\ndef test_free(big):\n    assert shipping(big) == 0\n\n\n@pytest.mark.parametrize("total, fee", [(10, 5), (20, 5)])\ndef test_paid(total, fee):\n    assert shipping(total) == fee\n\n\ndef test_label():\n    assert label("a").startswith("A")\n\n\ndef test_countdown():\n    assert countdown(3) == 0\n\n\n@pytest.mark.skip(reason="later")\ndef test_later():\n    assert shipping(50) == 1\n\n\n@pytest.mark.skipif(True, reason="needs credentials")\ndef test_credentials():\n    assert label("b") == "x"\n',
    );
    writeFileSync(resolve(strong, 'pytest.ini'), '[pytest]\npythonpath = .\n');
    run('git', ['init', '-q', '.'], { cwd: strong });
    const strongEnvironment = environmentFor(strong, venv);
    successfulSupercov(
      strong,
      ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider', '-n', '2'],
      { ...strongEnvironment, SUPERCOV_MUTANTS: '1' },
    );
    // A test skipped by `pytest.mark.skip` or `skipif` is in the run,
    // skipped: never one that did not pass, nor a candidate.
    assert.equal(query(strong, ['runs', 'latest'], strongEnvironment).testOutcomes.skipped, 2);
    // `mutants test --json` answers with its reply alone, no envelope.
    const pass = successfulSupercov(strong, ['runs', 'latest', 'mutants', 'test', '--json'], strongEnvironment);
    assert.doesNotMatch(pass.stderr, /did not pass/u, pass.stderr);
    const tested = JSON.parse(pass.stdout);
    // pytest's report of each fork's tests stays out of what Supercov says.
    assert.doesNotMatch(pass.stderr, /\[\s*\d+%\]|passed in|failed in/u, pass.stderr);
    assert.equal(tested.summary.error, 0, JSON.stringify(tested));
    assert.equal(tested.passes[0].runner, 'pytest', JSON.stringify(tested));
    const listed = query(strong, ['runs', 'latest', 'mutants', '--limit', '0'], strongEnvironment);
    const verdicts = Object.fromEntries(listed.mutants.map((mutant) => [mutant.id, mutant.strong?.status]));
    for (const [id, status] of [
      ['shop/cart.py:1:29-1:34:BooleanLiteral:True', 'killed'],
      ['shop/cart.py:2:14-2:19:EqualityOperator:>', 'survived'],
      ['shop/cart.py:6:9-6:18:AugmentedAssignment:=', 'no-coverage'],
      ['shop/cart.py:11:12-11:24:MethodExpression:lower', 'killed'],
      ['shop/cart.py:11:12-11:30:ArithmeticOperator:-', 'killed'],
      ['shop/cart.py:11:27-11:30:StringLiteral:XX', 'survived'],
      ['shop/cart.py:16:9-16:15:AssignmentOperator:+=', 'timeout'],
    ]) {
      assert.equal(verdicts[id], status, `${id}: ${JSON.stringify(verdicts)}`);
    }
    // `countdown`'s `n - 1` (`n -= 1`'s value, made `None`) and `fee`'s
    // `None` site differ at their first evaluation in a test, and the
    // guarded code skips them afterwards: the mutants read as infected.
    const weak = Object.fromEntries(listed.mutants.map((mutant) => [mutant.id, mutant.status]));
    for (const id of ['shop/cart.py:4:5-4:12:AssignmentValue:None', 'shop/cart.py:11:12-11:30:ArithmeticOperator:-']) {
      assert.equal(weak[id], 'infected', `${id}: ${JSON.stringify(weak)}`);
    }
    // A plain run's modules bind none of the mutant probes' names.
    rmSync(resolve(strong, '.supercov/cache'), { recursive: true, force: true });
    successfulSupercov(strong, ['--', 'python', '-m', 'pytest', '-q', '-p', 'no:cacheprovider'], strongEnvironment);
    const probedNames = run(venvPython, ['-c', 'import sys, marshal, glob\nnames = set()\npaths = glob.glob(".supercov/cache/python/*.pyc")\nassert paths\nfor path in paths:\n    code = marshal.loads(open(path, "rb").read())[2]\n    names.update(n for n in code.co_names if n.startswith("_scv_m") or n.startswith("_scv_dn"))\nprint(sorted(names))'], { cwd: strong });
    assert.equal(probedNames.stdout.trim(), '[]', probedNames.stdout);
  }

  console.log(
    `[python] ${basename(python)} (3.${version.minor}) passed serial, xdist, retry, crash, concurrency, unittest, positions, signalled children, oracle differentials, cache safety, renumbered rewrites, declared limitations and strong mutation`,
  );
} finally {
  rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 20 });
}
