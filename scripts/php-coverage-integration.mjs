#!/usr/bin/env node
// End-to-end gate for PHP: the fixture's suite under every runner that tells
// Supercov of its tests, on the PHP of this machine.
//
//   node scripts/php-coverage-integration.mjs ['PHPUnit 13' …]
//
// The fixture's tests leave out a known few outcomes (GAPS below). Whichever
// of the runners runs them, those and no others have to read as uncovered,
// and each line has to name the tests that ran it. Then, with one of the
// runners: processes that a test starts, isolates or forks, tests that fail,
// are skipped or end their process, a child that is killed, what the command
// writes, and which tests a change affects. Each runner tests the fixture's
// mutants too, each of which has one known verdict (VERDICTS below),
// and has each statement its tests ran asked about, by a stand-in for Jev.
import assert from 'node:assert/strict';
import { cpSync, globSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, isAbsolute, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { assessWithStandIn } from './assess-with-stand-in.mjs';
import { composerInstall } from './composer-install.mjs';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${windows ? '.exe' : ''}`);
const launcher = resolve(repository, 'bin/supercov.js');
const fixture = resolve(repository, 'tests/fixtures/php-coverage');
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-php-coverage-'));

const php = process.env.SUPERCOV_PHP ?? 'php';
const environment = {
  ...process.env,
  SUPERCOV_RUST_BINARY: binary,
  NO_COLOR: '1',
  // `vendor/bin/phpunit` is run by the PATH's `php`.
  PATH: [...(isAbsolute(php) ? [dirname(php)] : []), process.env.PATH].join(delimiter),
};

const asked = spawnSync(php, ['-r', 'echo PHP_VERSION_ID, " ", (int) function_exists("pcntl_fork");'], { encoding: 'utf8', env: environment });
assert.equal(asked.status, 0, `php-coverage integration needs PHP on PATH (or SUPERCOV_PHP): ${asked.error ?? asked.stderr}`);
const [version, forks] = asked.stdout.trim().split(' ').map(Number);
assert.ok(version >= 70400, `php-coverage integration needs PHP 7.4 or newer, and ${php} is ${version}`);

// Each runner that tells of its tests in a way of its own, by the versions
// of PHP it runs on. PHPUnit 12.5 loads its classes before anything is asked
// for: no test was told apart under it, and only under it.
const RUNNERS = [
  { name: 'PHPUnit 8', packages: { 'phpunit/phpunit': '^8.5' }, from: 70200, until: 80000 },
  { name: 'PHPUnit 9', packages: { 'phpunit/phpunit': '^9.6' }, from: 70300, until: 80500 },
  { name: 'PHPUnit 10', packages: { 'phpunit/phpunit': '^10.5' }, from: 80100, until: 80500 },
  { name: 'PHPUnit 11', packages: { 'phpunit/phpunit': '^11.5' }, from: 80200 },
  { name: 'PHPUnit 12', packages: { 'phpunit/phpunit': '^12.5' }, from: 80300 },
  { name: 'PHPUnit 13', packages: { 'phpunit/phpunit': '^13.0' }, from: 80400 },
  { name: 'Pest 1', packages: { 'pestphp/pest': '^1.23' }, from: 70300, until: 80400, command: ['vendor/bin/pest', 'tests/pest'], runner: 'pest' },
  { name: 'Pest 2', packages: { 'pestphp/pest': '^2.36' }, from: 80100, until: 80500, command: ['vendor/bin/pest', 'tests/pest'], runner: 'pest' },
  { name: 'Pest 3', packages: { 'pestphp/pest': '^3.8' }, from: 80200, until: 80500, command: ['vendor/bin/pest', 'tests/pest'], runner: 'pest' },
  { name: 'Pest 4', packages: { 'pestphp/pest': '^4.0' }, from: 80300, until: 80600, command: ['vendor/bin/pest', 'tests/pest'], runner: 'pest' },
  { name: 'Pest 5', packages: { 'pestphp/pest': '^5.0' }, from: 80400, command: ['vendor/bin/pest', 'tests/pest'], runner: 'pest' },
  { name: 'Pest 5 in parallel', packages: { 'pestphp/pest': '^5.0' }, from: 80400, command: ['vendor/bin/pest', 'tests/pest', '--parallel', '--processes=2'], runner: 'pest' },
  // It runs every suite of phpunit.xml unless it is told of one.
  { name: 'ParaTest 6', packages: { 'brianium/paratest': '^6.11' }, from: 70300, until: 80000, command: ['vendor/bin/paratest', '-p', '2', '--testsuite', 'unit'] },
  { name: 'ParaTest 7', packages: { 'brianium/paratest': '^7.0' }, from: 80300, command: ['vendor/bin/paratest', '-p', '2'] },
].filter(({ name, from, until = Infinity }) => (process.argv.length > 2 ? process.argv.includes(name) : version >= from && version < until));

// What the tests of `tests/unit`, and the same ones of `tests/pest`, leave out.
const GAPS = {
  'src/Shapes.php': [
    '19 mcdc TFT -> T',
    '28 branch true',
    "29 statement return 'negative';",
    '33 branch false',
    "40 branch case 'boolean':",
    "40 branch case 'array':",
    "47 statement return 'list';",
    '63 branch true',
    '64 statement $total -= 100;',
    '77 branch right value used',
    '82 branch catch (\\RuntimeException $error)',
    "87 statement $done = 'failed';",
    '89 branch right value used',
  ],
  'src/functions.php': ['10 branch false'],
};

// What becomes of the fixture's 66 mutants under those tests, whichever
// runner runs them: those named here, and all others are killed.
const VERDICTS = {
  'no-coverage': [
    'src/Shapes.php:29:13-29:31:ReturnRemoval:removed',
    'src/Shapes.php:47:17-47:31:ReturnRemoval:removed',
    'src/Shapes.php:64:13-64:26:MinusEqual:+=',
    'src/Shapes.php:64:13-64:26:Assignment:=',
    'src/Shapes.php:64:23-64:26:DecrementInteger:99',
    'src/Shapes.php:64:23-64:26:IncrementInteger:101',
  ],
  timeout: [
    'src/Shapes.php:63:16-63:28:GreaterThanNegotiation:<=',
    'src/Shapes.php:67:13-67:21:Increment:--',
    'src/Shapes.php:68:18-68:28:LessThanNegotiation:>=',
  ],
  survived: [
    'src/Shapes.php:33:20-33:26:GreaterThan:>=',
    'src/Shapes.php:44:13-44:28:SharedCaseRemoval:removed',
    'src/Shapes.php:63:16-63:28:While_:false',
    'src/Shapes.php:63:16-63:28:GreaterThan:>=',
    'src/Shapes.php:68:18-68:28:DoWhile:false',
    'src/Shapes.php:68:18-68:28:LessThan:<=',
    'src/Shapes.php:75:9-75:48:AssignCoalesce:=',
    'src/Shapes.php:77:41-77:42:DecrementInteger:-1',
    'src/Shapes.php:77:41-77:42:IncrementInteger:1',
    'src/Shapes.php:86:11-88:10:CatchBlockRemoval:removed',
    'src/Shapes.php:88:11-90:10:Finally_:removed',
    "src/Shapes.php:88:11-90:10:UnwrapFinally:$done = $done ?? 'thrown';",
  ],
};

function run(program, args, cwd, env = environment) {
  const result = spawnSync(program, args, { cwd, encoding: 'utf8', env });
  assert.equal(result.error, undefined, `${program} did not start: ${result.error}`);
  return result;
}

const supercov = (project, args, extra = {}) => run(process.execPath, [launcher, ...args], project, { ...environment, ...extra });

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

/** The fixture with a runner installed, in a repository of its own. */
function installed({ name, packages }) {
  const project = resolve(temporary, name.toLowerCase().replaceAll(' ', '-'));
  cpSync(fixture, project, { recursive: true });
  writeFileSync(resolve(project, '.gitignore'), 'vendor/\n.supercov/\n');
  composerInstall(project, packages, environment);
  assert.equal(run('git', ['init', '-q', '.'], project).status, 0);
  return project;
}

/** The unit tests, whichever runner ran them. */
function assertFixture(project, { runner = 'phpunit' }) {
  const summary = query(project, []);
  const { lines, branches, coveredConditions, conditions } = summary.coverage;
  assert.deepEqual([lines.covered, lines.total], [38, 42], JSON.stringify(summary.coverage));
  assert.deepEqual([branches.covered, branches.total], [25, 34], JSON.stringify(summary.coverage));
  assert.deepEqual([coveredConditions, conditions], [2, 3], JSON.stringify(summary.coverage));
  assert.equal(summary.tests, 10);
  assert.equal(summary.testExitCode, 0);
  assert.equal(summary.measurement.complete, true, JSON.stringify(summary.measurement));
  for (const [file, expected] of Object.entries(GAPS)) {
    const obligations = query(project, ['file', file]).gapLines.flatMap(({ line, obligations }) => obligations.map((each) => ({ ...each, line })));
    const gaps = obligations.filter(({ kind }) => kind !== 'line').map((each) => `${each.line} ${each.kind} ${each.neededVector ?? each.missing ?? each.source}`);
    assert.deepEqual(gaps, expected, file);
  }
  const vectors = query(project, ['decision', 'src/Shapes.php:19']).decisions[0].vectors;
  const written = vectors.map(({ values, outcome }) => `${values.map((value) => (value === null ? '-' : value ? 'T' : 'F')).join('')} ${outcome ? 'T' : 'F'}`);
  assert.deepEqual(written.sort(), ['F-- F', 'TFF F', 'TT- T']);
  const [size, classified] = [testsOf(project, 'src/Shapes.php:31'), testsOf(project, 'src/Shapes.php:20')];
  assert.equal(size.length, 1, String(size));
  assert.match(size[0], /::testSize$|sizes$/u);
  assert.equal(classified.length, 1, String(classified));
  assert.match(classified[0], /both/u);
  // The group of one of them is its tag.
  assert.equal(query(project, ['--tag', 'slow']).tests, 1);
  assert.match(supercov(project, ['runs', 'latest', 'runners']).stdout, new RegExp(`^${runner}\\s+10 test\\(s\\)`, 'u'));
}

/** The mutants of the last run, tested with the command that made it. */
function assertMutants(project, name) {
  const pass = supercov(project, ['runs', 'latest', 'mutants', 'test']);
  // What the command wrote where the pass went wrong is all there is to go by.
  for (const file of globSync('.supercov/strong/*/*.log', { cwd: project })) {
    pass.stderr += `\n${file}:\n${readFileSync(resolve(project, file), 'utf8').slice(-3000)}`;
  }
  assert.equal(pass.status, 0, `${name}\n${pass.stdout}\n${pass.stderr}`);
  const { mutants } = query(project, ['mutants', '--limit', '100']);
  const verdicts = { 'no-coverage': [], timeout: [], survived: [], killed: [] };
  for (const { id, status, strong } of mutants) (verdicts[strong?.status ?? status] ??= []).push(id);
  const { killed, ...others } = verdicts;
  assert.deepEqual(others, VERDICTS, `${name}\n${pass.stderr}`);
  assert.equal(killed.length, 45, name);
}

/** The last run's assertions: each statement is asked about by its test. */
async function assertAssessed(project, name) {
  const { status, output } = await assessWithStandIn(binary, project, environment);
  assert.equal(status, 0, `${name}\n${output}`);
  assert.match(output, /\b100% asserted \((\d+) of \1 executed statements\)/u, output);
}

try {
  assert.ok(RUNNERS.some(({ runner }) => !runner), `no PHPUnit for PHP ${version}`);
  const projects = [];
  for (const runner of RUNNERS) {
    const project = installed(runner);
    const { command = ['vendor/bin/phpunit'], name } = runner;
    const plain = run(php, command, project);
    assert.equal(plain.status, 0, `${name} without Supercov\n${plain.stdout}\n${plain.stderr}`);
    const told = measured(project, command);
    assert.match(told.stderr, /\[supercov\] PHP coverage: 10 test\(s\) across 2 source file\(s\)/u, `${name}\n${told.stderr}`);
    assertFixture(project, runner);
    console.log(`[php-coverage] ${name}: each of its 10 tests is told apart, with exact totals`);
    assertMutants(project, name);
    console.log(`[php-coverage] ${name}: each of its 66 mutants has the verdict it should`);
    await assertAssessed(project, name);
    projects.push(project);
  }

  const project = projects[RUNNERS.findLastIndex(({ packages }) => 'phpunit/phpunit' in packages)];
  const phpunit = (suite, ...more) => [php, 'vendor/bin/phpunit', '--testsuite', suite, ...more];

  // What runs in a process that a test starts is that test's, and so is what
  // runs in one that the test itself is run in, or that it forks.
  measured(project, phpunit('processes'));
  assert.deepEqual(outcomes(project), { passed: forks ? 3 : 2, failed: 0, skipped: forks ? 0 : 1 });
  assert.deepEqual(testsOf(project, 'src/functions.php:10'), ['ProcessesTest::testAProgramOfTheProject']);
  assert.deepEqual(testsOf(project, 'src/Shapes.php:29'), ['ProcessesTest::testInAProcessOfItsOwn']);
  assert.deepEqual(testsOf(project, 'src/Shapes.php:33'), forks ? ['ProcessesTest::testAFork'] : []);
  assert.equal(query(project, []).measurement.complete, true);

  // A test that failed ran what it ran, and proves nothing by it. One that
  // asserts nothing passed, as PHPUnit says too.
  measured(project, phpunit('failing'), 2);
  assert.deepEqual(outcomes(project), { passed: 2, failed: 2, skipped: 2 });
  assert.deepEqual(testsOf(project, 'src/Shapes.php:42'), ['FailingTest::testPasses']);

  // A test that is tried again is what its last attempt was: what one that
  // failed reached proves nothing.
  if (RUNNERS.some(({ name }) => name === 'PHPUnit 13')) {
    measured(project, phpunit('retried'), 1);
    assert.deepEqual(outcomes(project), { passed: 2, failed: 1, skipped: 0 });
    assert.deepEqual(testsOf(project, 'src/Shapes.php:29'), []);
    assert.deepEqual(testsOf(project, 'src/Shapes.php:33'), ['RetriedTest::testPassesInTheEnd']);
  }

  // The process ends in the middle of a test, which an older PHPUnit says
  // nothing of: the one before it passed, it failed, and the one after it
  // never ran.
  const [, ...ending] = phpunit('ending');
  const ended = run(php, ending, project).status;
  assert.notEqual(ended, 0);
  measured(project, [php, ...ending], ended);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 1, skipped: 0 });

  // A child that is killed takes what it ran with it, and the run says so.
  measured(project, phpunit('killed'));
  if (forks) {
    assert.equal(query(project, []).measurement.complete, false);
    const limits = JSON.stringify(query(project, ['file', 'src/Shapes.php']));
    assert.match(limits, /1 PHP process\(es\) ended without reporting \(during KilledTest::testAProgramThatIsKilled\)/u);
  }

  // What the command writes is in the project, about the project.
  measured(project, phpunit('unit', '--log-junit', 'junit.xml'));
  const report = readFileSync(resolve(project, 'junit.xml'), 'utf8');
  assert.ok(report.includes(resolve(project, 'tests/unit/ShapesTest.php')), report.slice(0, 600));
  assert.doesNotMatch(report, /\.supercov/u);

  // `composer <script>` runs the tests in a process of its own, as `php
  // artisan test` does. A linter in the same script reads the author's code.
  const manifest = JSON.parse(readFileSync(resolve(project, 'composer.json'), 'utf8'));
  manifest.scripts.check = ['phpstan', 'phpunit'];
  writeFileSync(resolve(project, 'composer.json'), `${JSON.stringify(manifest, null, 2)}\n`);
  writeFileSync(resolve(project, 'vendor/bin/phpstan'), '#!/usr/bin/env php\n<?php echo "read ", strlen(file_get_contents("src/Shapes.php")), " bytes\\n";\n', { mode: 0o755 });
  if (windows) writeFileSync(resolve(project, 'vendor/bin/phpstan.bat'), '@php "%~dp0phpstan" %*\r\n');
  writeFileSync(
    resolve(project, 'artisan'),
    '<?php\nrequire __DIR__ . "/vendor/autoload.php";\nexit(proc_close(proc_open([PHP_BINARY, "vendor/bin/phpunit"], [STDIN, STDOUT, STDERR], $pipes)));\n',
  );
  const checked = measured(project, ['composer', 'check']);
  assert.match(checked.stdout, new RegExp(`read ${readFileSync(resolve(project, 'src/Shapes.php')).length} bytes`, 'u'), checked.stdout);
  assertFixture(project, {});
  measured(project, [php, 'artisan', 'test']);
  assertFixture(project, {});

  // A change to one method affects the test that ran it.
  const shapes = resolve(project, 'src/Shapes.php');
  const before = readFileSync(shapes, 'utf8');
  writeFileSync(shapes, before.replace("return 'empty';", "return 'none';"));
  const affected = supercov(project, ['runs', 'latest', 'tests', 'affected', '--names']);
  assert.equal(affected.status, 0, affected.stderr);
  assert.deepEqual(affected.stdout.trim().split('\n'), ['ShapesTest::testSize']);
  writeFileSync(shapes, before);

  // A loop whose every turn takes long is not waited for until it has had
  // all its turns, nor is a test that is slow by itself said to hang.
  if (forks) {
    writeFileSync(resolve(project, 'src/Slow.php'), "<?php\n\nnamespace App;\n\nfinal class Slow\n{\n    public static function sum(int $n): int\n    {\n        $sum = 0;\n        while ($n > 0) {\n            usleep(2000);\n            $sum += $n;\n            $n--;\n        }\n        return $sum;\n    }\n}\n");
    writeFileSync(resolve(project, 'tests/unit/SlowTest.php'), "<?php\n\nuse App\\Slow;\nuse PHPUnit\\Framework\\TestCase;\n\nrequire_once __DIR__ . '/../../src/Slow.php';\n\nfinal class SlowTest extends TestCase\n{\n    public function testSum(): void\n    {\n        $this->assertSame(6, Slow::sum(3));\n    }\n}\n");
    measured(project, phpunit('unit', '--filter', 'SlowTest'));
    const began = Date.now();
    const pass = supercov(project, ['runs', 'latest', 'mutants', 'test']);
    assert.equal(pass.status, 0, pass.stderr);
    const { mutants } = query(project, ['mutants', '--limit', '100']);
    const endless = mutants.filter(({ strong }) => strong?.status === 'timeout').map(({ id }) => id);
    assert.deepEqual(endless, ['src/Slow.php:13:13-13:17:Decrement:++'], JSON.stringify(mutants));
    assert.ok(Date.now() - began < 90_000, `${Date.now() - began} ms\n${pass.stderr}`);
    rmSync(resolve(project, 'src/Slow.php'));
    rmSync(resolve(project, 'tests/unit/SlowTest.php'));
  }

  // What it takes to build the suite is not said to hang where that has to be
  // done with the mutant on: a method's visibility is in its declaration.
  writeFileSync(resolve(project, 'src/Loads.php'), "<?php\n\nnamespace App;\n\nfinal class Loads\n{\n    public static function sum(int $n): int\n    {\n        $sum = 0;\n        while ($n > 0) {\n            $sum += $n;\n            $n--;\n        }\n        return $sum;\n    }\n\n    public static function twice(int $n): int\n    {\n        return $n * 2;\n    }\n}\n");
  writeFileSync(resolve(project, 'tests/unit/LoadsTest.php'), "<?php\n\nuse App\\Loads;\nuse PHPUnit\\Framework\\TestCase;\n\nrequire_once __DIR__ . '/../../src/Loads.php';\n\nLoads::sum(1500000);\n\nfinal class LoadsTest extends TestCase\n{\n    public function testTwice(): void\n    {\n        $this->assertSame(6, Loads::twice(3));\n    }\n}\n");
  measured(project, phpunit('unit', '--filter', 'LoadsTest'));
  const loads = supercov(project, ['runs', 'latest', 'mutants', 'test']);
  assert.equal(loads.status, 0, loads.stderr);
  const { mutants: loading } = query(project, ['mutants', '--limit', '100']);
  const hidden = loading.filter(({ mutator, original }) => mutator === 'PublicVisibility' && original.endsWith(' twice'));
  assert.deepEqual(hidden.map(({ strong }) => strong?.status), ['killed'], JSON.stringify(loading));
  rmSync(resolve(project, 'src/Loads.php'));
  rmSync(resolve(project, 'tests/unit/LoadsTest.php'));

  // A run that cannot be moved into the store says so, and none is published.
  const unpublished = supercov(project, ['--', ...phpunit('unit')], { SUPERCOV_TEST_FAULT: 'fs.rename#lifecycle.publish-run-with-fault.rename' });
  assert.notEqual(unpublished.status, 0, unpublished.stderr);
  assert.match(unpublished.stderr, /test fault at fs \(lifecycle\.publish-run-with-fault\.rename/u, unpublished.stderr);
  assert.doesNotMatch(unpublished.stderr, /panicked/u, unpublished.stderr);

  console.log(`[php-coverage] PHP ${version}: ${RUNNERS.map(({ name }) => name).join(', ')}; processes, failures, what the command writes and affected tests read as they are`);
} finally {
  if (!process.env.KEEP) rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 20 });
}
