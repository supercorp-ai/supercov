#!/usr/bin/env node
// End-to-end gate for C and C++: the fixture's suite under every test
// framework that Supercov is told of tests by, built with this machine's
// compiler, or the one CC and CXX name.
//
//   node scripts/cpp-coverage-integration.mjs ['Catch2 3' … | program]
//
// Each suite tests the same things. What they leave out (GAPS below), and no
// more, has to read as uncovered, and each line has to name the tests that
// ran it. Each mutant has to live or die as the suite says (LIVE below).
// Then: tests that fail, are skipped, or end their process; tests
// that ctest starts one by one; a makefile; and a file whose probes the
// compiler refuses.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { assertAssessed } from './assess-with-stand-in.mjs';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${windows ? '.exe' : ''}`);
const launcher = resolve(repository, 'bin/supercov.js');
const fixture = resolve(repository, 'tests/fixtures/cpp-coverage');
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-cpp-coverage-'));
const environment = { ...process.env, SUPERCOV_RUST_BINARY: binary, NO_COLOR: '1' };

const asked = (name) => process.argv.length === 2 || process.argv.includes(name);

const NUMBER = {
  zero: ['7 branch false', '9 statement return 0;'],
  rest: ['14 mcdc TF -> F', '21 mcdc FT -> T'],
};
const WORDS = {
  word: ['6 branch case 1', '6 branch default', '8 statement return "one";', '12 statement break;', '14 statement return "many";'],
  empty: ['20 branch true', '21 statement throw std::invalid_argument("empty");', '23 statement return -1;'],
  letters: ['26 branch zero iterations'],
};
const PLAIN = ['inside', 'larger', 'negative', 'positive', 'total', 'word'];
const SUITE = [...PLAIN, 'length'].sort();

// The mutants no scenario can tell from the source: each changes what happens
// at a limit that no test is at. Where a suite tests zero, some die.
const LIVE = {
  larger: 'include/words.hpp one < other -> one <= other',
  positive: 'src/number.c number > 0 -> number >= 0',
  negative: 'src/number.c number < 0 -> number <= 0',
  low: 'src/number.c number >= low -> number > low',
  high: 'src/number.c number <= high -> number < high',
};
const { larger, positive, negative, low, high } = LIVE;

// `named` is how a framework names the test of a scenario, `more` the tests
// a suite has besides them, and `zero` and `empty` whether those reach what
// the scenarios do not.
const FRAMEWORKS = [
  { name: 'GoogleTest', option: 'googletest', runner: 'googletest', named: (name) => `Numbers.${name}`, more: ['NumbersDeathTest.ends'], zero: 'NumbersDeathTest.ends', live: [larger, positive, low, high], skips: 1 },
  { name: 'GoogleTest 1.8', option: 'googletest', settings: ['-DGOOGLETEST_VERSION=release-1.8.1', '-DCMAKE_POLICY_VERSION_MINIMUM=3.5'], runner: 'googletest', named: (name) => `Numbers.${name}`, more: ['NumbersDeathTest.ends'], zero: 'NumbersDeathTest.ends', live: [larger, positive, low, high], skips: 0 },
  { name: 'Catch2 3', option: 'catch2', runner: 'catch2', named: (name) => name, more: ['sections of one'], zero: 'sections of one', empty: 'sections of one', live: [larger, low, high], skips: 1 },
  { name: 'Catch2 2', option: 'catch2-v2', settings: ['-DCMAKE_POLICY_VERSION_MINIMUM=3.5'], runner: 'catch2', named: (name) => name, more: ['sections of one'], zero: 'sections of one', empty: 'sections of one', live: [larger, low, high], skips: 0 },
  { name: 'doctest', option: 'doctest', settings: ['-DCMAKE_POLICY_VERSION_MINIMUM=3.5'], runner: 'doctest', named: (name) => name, more: ['sections of one'], zero: 'sections of one', empty: 'sections of one', live: [larger, low, high], skips: 0 },
  { name: 'Boost.Test', option: 'boost', runner: 'boost-test', named: (name) => `numbers/${name}`, more: ['limits/_0'], zero: 'limits/_0', live: [larger, low, high], skips: 1 },
  { name: 'CppUTest', option: 'cpputest', settings: ['-DCMAKE_POLICY_VERSION_MINIMUM=3.5'], runner: 'cpputest', named: (name) => `Numbers.${name}`, more: [], live: Object.values(LIVE), skips: 0 },
  { name: 'Unity', option: 'unity', runner: 'unity', named: (name) => `test_${name}`, scenarios: ['inside', 'negative', 'positive', 'total'], more: [], live: [positive, low, high, negative], skips: 1 },
].filter(({ name }) => asked(name));

function run(program, args, cwd) {
  const result = spawnSync(program, args, { cwd, encoding: 'utf8', env: environment });
  assert.equal(result.error, undefined, `${program} did not start: ${result.error}`);
  return result;
}

function succeeds(program, args, cwd) {
  const result = run(program, args, cwd);
  assert.equal(result.status, 0, `${program} ${args.join(' ')}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
}

const supercov = (project, args) => run(process.execPath, [launcher, ...args], project);

/** Measures `command`, which has to end as it does without Supercov. */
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
const gapsOf = (project, file) =>
  query(project, ['file', file])
    .gapLines.flatMap(({ line, obligations }) => obligations.map((each) => ({ ...each, line })))
    .filter(({ kind }) => kind !== 'line')
    .map((each) => `${each.line} ${each.kind} ${each.neededVector ?? each.missing ?? each.source}`);

/** Mutation-tests with `command`: these mutants live and all others die. */
function assertMutants(project, command, live) {
  const result = supercov(project, ['mutants', '--', ...command]);
  assert.equal(result.status, 0, `mutants ${command.join(' ')}\n${result.stdout}\n${result.stderr}`);
  const { mutants } = query(project, ['mutants', '--limit', '0']);
  const of = (wanted) =>
    mutants
      .filter(({ strong }) => wanted.includes(strong?.status))
      .map(({ file, original, replacement }) => `${file} ${original} -> ${replacement}`)
      .sort();
  assert.deepEqual(of(['survived']), [...live].sort(), JSON.stringify(mutants, null, 1));
  const died = of(['killed', 'timeout']).length;
  const ran = mutants.filter(({ strong }) => strong?.status !== 'no-coverage');
  assert.equal(died + live.length, ran.length, JSON.stringify(ran.filter(({ strong }) => !strong), null, 1));
  assert.ok(died >= 10, JSON.stringify(mutants));
  return result;
}

/** The fixture in a repository of its own, configured as somebody would. */
function configured(name, settings) {
  const project = resolve(temporary, name.toLowerCase().replaceAll(' ', '-'));
  cpSync(fixture, project, { recursive: true });
  writeFileSync(resolve(project, '.gitignore'), 'build/\n.supercov/\n');
  succeeds('git', ['init', '-q', '.'], project);
  succeeds('cmake', ['-S', '.', '-B', 'build', ...settings], project);
  return project;
}

/** What the tests of `scenarios` reach, and what they do not. */
function assertScenarios(project, { named = (name) => name, scenarios = SUITE, zero, empty }) {
  const numbers = [...(zero ? [] : NUMBER.zero), ...NUMBER.rest];
  assert.deepEqual(gapsOf(project, 'src/number.c'), numbers);
  if (scenarios.includes('word')) {
    assert.deepEqual(gapsOf(project, 'src/words.cpp'), [...WORDS.word, ...(empty ? [] : WORDS.empty), ...WORDS.letters]);
    assert.deepEqual(gapsOf(project, 'include/words.hpp'), []);
    assert.deepEqual(testsOf(project, 'include/words.hpp:10'), [named('larger')]);
    assert.deepEqual(testsOf(project, 'src/words.cpp:10'), [named('word')]);
    assert.deepEqual(testsOf(project, 'src/words.cpp:23'), empty ? [empty] : []);
  }
  assert.deepEqual(testsOf(project, 'src/number.c:6'), [named('positive')]);
  assert.deepEqual(testsOf(project, 'src/number.c:8'), [named('negative')]);
  assert.deepEqual(testsOf(project, 'src/number.c:9'), zero ? [zero] : []);
  assert.deepEqual(testsOf(project, 'src/number.c:23'), [named('total')]);
  const vectors = query(project, ['decision', 'src/number.c:14']).decisions[0].vectors;
  const written = vectors.map(({ values, outcome }) => `${values.map((value) => (value === null ? '-' : value ? 'T' : 'F')).join('')} ${outcome ? 'T' : 'F'}`);
  assert.deepEqual(written.sort(), ['F- F', 'TT T']);
  const { measurement, testExitCode } = query(project, []);
  assert.equal(measurement.complete, true, JSON.stringify(measurement));
  assert.equal(testExitCode, 0);
}

try {
  for (const framework of FRAMEWORKS) {
    const { name, option, settings = [], runner, named, scenarios = SUITE, more, zero, live, skips } = framework;
    const project = configured(name, [`-DFRAMEWORK=${option}`, ...settings]);
    const ctest = ['ctest', '--test-dir', 'build', '--output-on-failure'];
    const told = measured(project, ctest);
    const count = scenarios.length + more.length;
    assert.match(told.stderr, new RegExp(`C and C\\+\\+ coverage: ${count} test\\(s\\)`, 'u'), `${name}\n${told.stderr}`);
    assert.deepEqual(outcomes(project), { passed: count, failed: 0, skipped: 0 });
    assertScenarios(project, framework);
    assert.match(supercov(project, ['runs', 'latest', 'runners']).stdout, new RegExp(`^${runner}\\s+${count} test\\(s\\)`, 'u'));

    // Each statement is asked about by a test that ran it, shown by itself.
    await assertAssessed(binary, project, environment, [
      { test: named('positive'), has: /SCENARIO_TEST\(positive\)/u, not: /SCENARIO_TEST\((?:total|larger)\)/u },
      { test: named('total'), has: /SCENARIO_TEST\(total\)/u, not: /SCENARIO_TEST\((?:larger|word)\)/u },
    ]);

    assertMutants(project, ctest, live);

    // A test that failed ran what it ran and proves nothing by it; one that
    // was skipped ran nothing.
    measured(project, [...ctest, '-C', 'Failing', '-R', 'failing'], 8);
    assert.deepEqual(outcomes(project), { passed: 1, failed: 1, skipped: skips });
    assert.deepEqual(testsOf(project, 'src/number.c:6'), [option === 'googletest' ? 'Failing.passes' : option === 'boost' ? 'passes' : named('passes')]);

    // Its process ends in the middle of the second: the first passed, and
    // the third never ran.
    measured(project, [...ctest, '-C', 'Ending', '-R', 'ending'], 8);
    assert.deepEqual(outcomes(project), { passed: 1, failed: 1, skipped: 0 });
    console.log(`[cpp-coverage] ${name}: each of its ${count} tests is told apart, with exact gaps`);

    if (option === 'googletest' && !settings.length || option === 'catch2') {
      // A process for each test, which the build found by running the suite.
      succeeds('cmake', ['-S', '.', '-B', 'build', '-DDISCOVER=ON'], project);
      measured(project, ctest);
      assert.deepEqual(outcomes(project), { passed: count, failed: 0, skipped: 0 });
      assertScenarios(project, framework);
      assert.ok(zero);
      assertMutants(project, ctest, live);
      console.log(`[cpp-coverage] ${name}: the same with a process for each test`);
    }
  }

  if (asked('program')) withoutAFramework();
  if (asked('precompiled')) withHeadersCompiledOnce();
  if (asked('meson') && !windows) builtByMeson();
} catch (error) {
  // Why a compiler refused a probe is what most failures come down to.
  for (const file of readdirSync(temporary, { recursive: true })) {
    if (/(?:refused|repaired)\.log$/u.test(file)) console.error(`${file}\n${readFileSync(resolve(temporary, file), 'utf8')}`);
  }
  throw error;
} finally {
  rmSync(temporary, { recursive: true, force: true, maxRetries: 5 });
}

/** The project's own header among those a build compiles once. */
function withHeadersCompiledOnce() {
  const project = configured('precompiled', ['-DPRECOMPILED=ON']);
  const ctest = ['ctest', '--test-dir', 'build'];
  measured(project, ctest);
  assert.deepEqual(outcomes(project), { passed: 6, failed: 0, skipped: 0 });
  assertScenarios(project, { scenarios: PLAIN });
  assertMutants(project, ctest, Object.values(LIVE));
  console.log('[cpp-coverage] headers compiled once: the same');
}

/** A build that Meson set up, tested by Meson and by Ninja. */
function builtByMeson() {
  const project = resolve(temporary, 'meson');
  cpSync(fixture, project, { recursive: true });
  writeFileSync(resolve(project, '.gitignore'), 'build/\n.supercov/\n');
  succeeds('git', ['init', '-q', '.'], project);
  succeeds('meson', ['setup', 'build', '-Dchecked=true', '-Dbuildtype=release'], project);
  for (const command of [['meson', 'test', '-C', 'build'], ['ninja', '-C', 'build', 'test']]) {
    measured(project, command);
    assert.deepEqual(outcomes(project), { passed: 6, failed: 0, skipped: 0 });
    assertScenarios(project, { scenarios: PLAIN, named: (name) => `program ${name}` });
  }
  assertMutants(project, ['meson', 'test', '-C', 'build'], Object.values(LIVE));
  console.log('[cpp-coverage] a build of Meson: the same by meson and by ninja');
}

/** Programs that are tests by themselves, and what a build may ask of one. */
function withoutAFramework() {
  const project = configured('program', []);
  // Visual Studio's builds are of several configurations.
  const several = /^CMAKE_CONFIGURATION_TYPES/mu.test(readFileSync(resolve(project, 'build/CMakeCache.txt'), 'utf8'));
  const ctest = ['ctest', '--test-dir', 'build', ...(several ? ['-C', 'Debug'] : [])];
  measured(project, ctest);
  assert.deepEqual(outcomes(project), { passed: 6, failed: 0, skipped: 0 });
  assertScenarios(project, { scenarios: PLAIN });

  // Again with nothing changed: nothing is compiled again.
  const again = measured(project, ctest);
  assert.doesNotMatch(`${again.stdout}${again.stderr}`, several ? /number\.c\b/u : /Building C/u);
  assertScenarios(project, { scenarios: PLAIN });

  assertMutants(project, ctest, Object.values(LIVE));
  // The copy has the programs of a run without mutants by then: they are
  // built once more.
  measured(project, ctest);

  // What a makefile builds and runs, and none of CMake's.
  if (!windows) {
    measured(project, ['make', 'check']);
    assert.deepEqual(outcomes(project), { passed: 6, failed: 0, skipped: 0 });
    assertScenarios(project, { scenarios: PLAIN, named: (name) => `program ${name}` });
    assertMutants(project, ['make', 'check'], Object.values(LIVE));
  }
  console.log('[cpp-coverage] a program with no framework: the same by ctest and by make');

  // A constant that a compiler option makes of a macro is no constant with a
  // probe in it: the probe goes, and is said to be missing.
  const words = resolve(project, 'src/words.cpp');
  writeFileSync(words, `${readFileSync(words, 'utf8')}\nALWAYS int five()\n{\n    return 5;\n}\nstatic_assert(five() == 5, "five");\n`);
  const lists = resolve(project, 'CMakeLists.txt');
  writeFileSync(lists, `${readFileSync(lists, 'utf8')}\ntarget_compile_definitions(numbers PRIVATE ALWAYS=constexpr)\n`);
  measured(project, ctest);
  assert.deepEqual(outcomes(project), { passed: 6, failed: 0, skipped: 0 });
  assert.deepEqual(testsOf(project, 'src/words.cpp:10'), ['word']);
  const limitations = query(project, ['file', 'src/words.cpp']).gapLines.flatMap((line) => line.limitations);
  assert.deepEqual(limitations.map(({ kind, line }) => [kind, line]), [['probe-refused', 31]], JSON.stringify(limitations));
  console.log('[cpp-coverage] a probe the compiler refuses is taken out, and said to be');
}
