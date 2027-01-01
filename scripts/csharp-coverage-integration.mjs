#!/usr/bin/env node
// End-to-end gate for C#: the fixture's solution under `dotnet test`, on the
// .NET SDK of this machine.
//
//   node scripts/csharp-coverage-integration.mjs
//
// The fixture has a library built for two frameworks, a program, a server, and
// a project of tests for each way a test framework tells Supercov of its tests
// (xUnit 2, 3 and 4, NUnit, and MSTest before and after what it changed). What
// its tests reach of each file, and each thing they leave out, is written
// down in EXPECTED, and what came of its mutants in
// `tests/fixtures/csharp-coverage-verdicts.json`. Then: a second run compiles nothing, what is taken for
// built is built first, what the command writes, tests that fail, which
// tests a change affects, code that does not compile, and a run that cannot
// be published.
import assert from 'node:assert/strict';
import { cpSync, globSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { assertAssessed } from './assess-with-stand-in.mjs';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${windows ? '.exe' : ''}`);
const fixture = resolve(repository, 'tests/fixtures/csharp-coverage');
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-csharp-coverage-'));

const asked = spawnSync('dotnet', ['--version'], { encoding: 'utf8' });
assert.equal(asked.status, 0, `csharp-coverage integration needs the .NET SDK on PATH: ${asked.error ?? asked.stderr}`);
const sdk = asked.stdout.trim();
const major = Number(sdk.split('.')[0]);
const environment = { ...process.env, SAMPLE_FRAMEWORK: `net${major}.0`, DOTNET_NOLOGO: '1', DOTNET_CLI_TELEMETRY_OPTOUT: '1', NO_COLOR: '1' };

// What the tests reach of each file, of its lines, branch outcomes and MC/DC
// conditions; what they leave out, by line; and what cannot be measured.
const EXPECTED = {
  'src/App/Program.cs': { lines: '8/8', branches: '8/8', conditions: '1/2', gaps: ['9 mcdc TF -> F'], limits: [] },
  'src/Lib/Basics.cs': {
    lines: '91/94',
    branches: '67/77',
    conditions: '14/19',
    gaps: [
      '13 mcdc TF -> F',
      '29 mcdc TFFF -> F',
      '44 branch true',
      '44 statement total /= 2;',
      '45 branch true',
      '59 branch zero iterations',
      '70 branch false',
      '82 branch case 1',
      '82 branch case 2',
      '84 statement return "a";',
      '85 statement return "b";',
      '100 mcdc TFF -> F',
      '106 branch null',
      '111 branch null',
      '111 branch null',
      '128 mcdc T- -> T',
      '137 mcdc F- -> F',
      '156 function n => -n',
      '156 statement -n',
      '191 branch false',
      '209 function Changed.remove',
      '209 statement changed -= value;',
    ],
    limits: [],
  },
  'src/Lib/Generated.cs': { lines: '3/3', branches: '1/2', conditions: '0/2', gaps: ['11 branch false', '11 mcdc F- -> F', '11 mcdc TF -> F'], limits: [] },
  'src/Lib/Modern.cs': {
    lines: '107/108',
    branches: '78/99',
    conditions: '9/25',
    gaps: [
      '15 branch false',
      '28 branch not null',
      '38 mcdc F- -> F',
      '50 branch zero iterations',
      '66 branch zero iterations',
      '66 mcdc TF -> F',
      '68 branch false',
      '92 branch not null, kept',
      '98 mcdc F-- -> F',
      '98 mcdc TTF -> F',
      '99 branch null',
      '99 branch null',
      '106 branch false',
      '106 mcdc F- -> F',
      '106 mcdc TF -> F',
      '107 statement return text;',
      '112 branch true',
      '112 mcdc F- -> F and TT -> T',
      '112 mcdc TT -> T',
      '121 branch true',
      '126 mcdc FT -> T',
      '134 branch not null',
      '134 branch not null',
      '143 branch null',
      '143 branch null',
      '149 branch zero iterations',
      '149 mcdc TF -> F',
      '150 branch null',
      '151 branch true',
      '167 mcdc FF -> T',
      '179 mcdc TF -> F',
      '192 branch false',
      '192 mcdc F- -> F',
      '192 mcdc TF -> F',
      '193 branch false',
      '193 mcdc FF -> F and T- -> T',
      '193 mcdc FF -> F',
      '198 branch false',
    ],
    limits: ['114 csharp-expression-tree', '133 csharp-decision-of-another-type', '142 csharp-decision-of-another-type', '143 csharp-dynamic', '197 csharp-decision-of-another-type', '198 csharp-decision-of-another-type'],
  },
  'src/Web/Program.cs': { lines: '11/11', branches: '4/4', conditions: '0/0', gaps: [], limits: [] },
  ...(major >= 10 && {
    'src/Lib/Fourteen.cs': {
      lines: '23/23',
      branches: '21/26',
      conditions: '3/6',
      gaps: ['9 mcdc TF -> F', '18 branch false', '24 branch zero iterations', '24 mcdc FT -> T', '31 branch null', '39 branch false', '46 mcdc TF -> F', '59 branch true', '59 statement return "";'],
      limits: [],
    },
  }),
  ...(major >= 11 && {
    'src/Lib/Fifteen.cs': {
      lines: '27/28',
      branches: '17/23',
      conditions: '1/2',
      gaps: ['12 branch bool b', '14 mcdc TF -> F', '17 branch true', '17 branch false', '17 statement b ? "yes" : "no"', '31 branch zero iterations', '49 branch false', '68 branch false'],
      limits: [],
    },
  }),
};
/** What ran outside every test, among the tests of a line. */
const OUTSIDE = '#<outside every test>';
const TESTS = { mstest: 32, nunit: 13, xunit: 44 + (major >= 10 ? 3 : 0) + (major >= 11 ? 3 : 0) };

/** What a solution of `projects` holds. The .NET 11 SDK's own `dotnet sln add` adds what a project references too, and then fails on being given it. */
function solution(projects) {
  const id = (index) => `{${String(index + 1).padStart(8, '0')}-0000-0000-0000-000000000000}`;
  const configurations = ['Debug|Any CPU', 'Release|Any CPU'];
  return [
    'Microsoft Visual Studio Solution File, Format Version 12.00',
    ...projects.flatMap((path, index) => [`Project("{9A19103F-16F7-4668-BE54-9A1E7A4F7556}") = "${basename(path, '.csproj')}", "${path.replaceAll('/', '\\')}", "${id(index)}"`, 'EndProject']),
    'Global',
    '\tGlobalSection(SolutionConfigurationPlatforms) = preSolution',
    ...configurations.map((each) => `\t\t${each} = ${each}`),
    '\tEndGlobalSection',
    '\tGlobalSection(ProjectConfigurationPlatforms) = postSolution',
    ...projects.flatMap((_, index) => configurations.flatMap((each) => ['ActiveCfg', 'Build.0'].map((what) => `\t\t${id(index)}.${each}.${what} = ${each}`))),
    '\tEndGlobalSection',
    'EndGlobal',
    '',
  ].join('\r\n');
}

function run(program, args, cwd, extra = {}) {
  const result = spawnSync(program, args, { cwd, encoding: 'utf8', env: { ...environment, ...extra }, maxBuffer: 1 << 28, timeout: 600_000 });
  assert.equal(result.error, undefined, `${program} ${args.join(' ')}: ${result.error}\n${result.stdout}\n${result.stderr}`);
  return result;
}

function passes(program, args, cwd) {
  const result = run(program, args, cwd);
  assert.equal(result.status, 0, `${program} ${args.join(' ')}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
}

/** Measures `command`, which has to exit with `status`. */
function measured(project, command, status = 0, extra = {}) {
  const result = run(binary, ['--', ...command], project, extra);
  assert.equal(result.status, status, `${command.join(' ')}\n${result.stdout}\n${result.stderr}`);
  assert.match(result.stdout, /\[coverage\] evidence:/u);
  return result;
}

function query(project, args) {
  const result = run(binary, ['runs', 'latest', ...args, '--json'], project);
  assert.equal(result.status, 0, `runs latest ${args.join(' ')}: ${result.stdout}${result.stderr}`);
  return JSON.parse(result.stdout).data;
}

const testsOf = (project, line, ...filters) => query(project, ['line', line, ...filters]).tests.map((test) => test.name).sort();
const outcomes = (project) => {
  const { passed, failed, skipped } = query(project, []).testOutcomes;
  return { passed, failed, skipped };
};

/** How each project's tests ended. Several say so at once, some on one line. */
const ended = (printed) => (printed.match(/Failed: +\d+, Passed: +\d+, Skipped: +\d+, Total: +\d+/gu) ?? []).sort();

/** What a run measured, as EXPECTED has it. */
function found(project) {
  const files = query(project, ['files', '--limit', '100']).files.toSorted((left, right) => (left.file < right.file ? -1 : 1));
  return Object.fromEntries(
    files.map(({ file, covered, totals }) => {
      const lines = query(project, ['file', file, '--limit', '500']).gapLines;
      const gaps = lines.flatMap(({ line, obligations }) => obligations.filter(({ kind }) => kind !== 'line').map((each) => `${line} ${each.kind} ${each.neededVector ?? each.missing ?? each.source ?? each.needs}`));
      const limits = lines.flatMap(({ line, limitations }) => limitations.map(({ kind }) => `${line} ${kind}`));
      return [file, { lines: `${covered.lines}/${totals.lines}`, branches: `${covered.branches}/${totals.branches}`, conditions: `${covered.mcdcConditions}/${totals.mcdcConditions}`, gaps, limits }];
    }),
  );
}

/** When each of the sample's libraries was written, in `under`. */
const written = (under) => Object.fromEntries(globSync('*/*/bin/Debug/**/*.dll', { cwd: under }).map((file) => [file, statSync(resolve(under, file)).mtimeMs]));

function trackFixture(project) {
  writeFileSync(resolve(project, '.gitignore'), 'bin/\nobj/\n.supercov/\n');
  passes('git', ['init', '-q', '.'], project);
  passes('git', ['add', '-A'], project);
  passes('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.com', 'commit', '-q', '-m', 'fixture'], project);
}

try {
  const project = resolve(temporary, 'sample');
  cpSync(fixture, project, { recursive: true });
  writeFileSync(resolve(project, 'Sample.sln'), solution(globSync('*/*/*.csproj', { cwd: project }).sort()));
  trackFixture(project);

  // The same tests end the same way, and the project's own builds are as the
  // plain run left them.
  const plain = ended(passes('dotnet', ['test'], project));
  assert.equal(plain.length, 9, plain.join('\n'));
  const own = written(project);
  const tests = Object.values(TESTS).reduce((sum, count) => sum + count, 0);
  const told = measured(project, ['dotnet', 'test']);
  assert.deepEqual(ended(told.stdout), plain);
  const files = Object.keys(EXPECTED).length;
  assert.ok(told.stderr.includes(`[supercov] C# coverage: ${tests} test(s) across ${files} source file(s)`), told.stderr);
  const reached = found(project);
  assert.deepEqual(reached, EXPECTED, JSON.stringify(reached, null, 2));

  // Each test has its own: one that shares its name with another project's,
  // and one that runs while others of its class do. What a class's fixture
  // does, what a test left running once it is over and what the program that
  // it starts does counts for the run.
  const summary = query(project, []);
  assert.equal(summary.tests, tests);
  assert.equal(summary.measurement.complete, true, JSON.stringify(summary.measurement));
  assert.deepEqual(outcomes(project), { passed: tests - 9, failed: 0, skipped: 9 });
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:15'), ['MSTests.Plain.Big', 'MSTests.Plain.Big', 'MSTests.Plain.Big', 'MSTests.Plain.Big', 'NUnit.Tests.Anew.Nothing', 'NUnit.Tests.Plain.Big', 'Xunit2.Tests.BasicsTests.Big', 'Xunit4.Tests.TogetherTests.Big']);
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:17').filter((name) => name.startsWith('Xunit4')), ['Xunit4.Tests.TogetherTests.Small']);
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:143'), ['Xunit2.Tests.BasicsTests.Guarded']);
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:22'), [OUTSIDE, 'NUnit.Tests.Plain#<fixture setup>', 'Xunit2.Tests.Collected#<fixture setup>']);
  // What a test left running looks up whose it is once for each call.
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:182'), [OUTSIDE]);
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:175'), [OUTSIDE, 'Xunit3.Tests.LeftRunning#<fixture setup>']);
  assert.deepEqual(testsOf(project, 'src/App/Program.cs:14'), [OUTSIDE]);
  // A request is the test's that sent it, whatever the server does it on.
  assert.deepEqual(testsOf(project, 'src/Web/Program.cs:16'), ['Web.Tests.WebTests.Big']);
  assert.deepEqual(testsOf(project, 'src/Web/Program.cs:17'), ['Web.Tests.WebTests.Small']);
  assert.deepEqual(testsOf(project, 'src/Web/Program.cs:11'), ['Web.Tests.WebTests.Closed']);
  const [{ vectors }] = query(project, ['decision', 'src/Lib/Basics.cs:29']).decisions;
  const seen = vectors.map(({ values, outcome }) => `${values.map((value) => (value === null ? '-' : value ? 'T' : 'F')).join('')} ${outcome ? 'T' : 'F'}`);
  assert.deepEqual(seen.sort(), ['F--- F', 'TFFT T', 'TFT- F', 'TT-- T']);
  // A category is a tag, and so is any other trait, with its value.
  assert.equal(query(project, ['--tag', 'slow']).tests, 5);
  assert.equal(query(project, ['--tag', 'owner=me']).tests, 4);
  const kinds = run(binary, ['runs', 'latest', 'kinds'], project).stdout;
  assert.match(kinds, /^integration\s+1 test\(s\)/mu);
  const runners = run(binary, ['runs', 'latest', 'runners'], project).stdout;
  for (const [runner, count] of Object.entries(TESTS)) assert.match(runners, new RegExp(`^${runner}\\s+${count} test\\(s\\)`, 'mu'));

  // Each statement is asked about by a test that ran it, shown by itself.
  await assertAssessed(binary, project, environment, [
    { test: 'Web.Tests.WebTests.Small', has: /class WebTests[^]*Task Small\(\)/u, not: /Task Closed\(\)/u },
    { test: 'Web.Tests.WebTests.Closed', has: /\[Fact\]\n.*Task Closed\(\)[^]*ServiceUnavailable/u },
  ]);

  // Every mutant tried under every framework at once: what came of each that
  // no test finds, and of how many a test does.
  const pass = run(binary, ['runs', 'latest', 'mutants', 'test'], project, { SAMPLE_ALONE: 'true' });
  assert.equal(pass.status, 0, `${pass.stdout}${pass.stderr}`);
  const mutants = passes(binary, ['runs', 'latest', 'mutants', '--format', 'jsonl'], project).trim().split('\n').map((line) => JSON.parse(line));
  const verdicts = {};
  for (const { id, status, strong } of mutants) (verdicts[strong?.status ?? status] ??= []).push(id);
  const known = JSON.parse(readFileSync(resolve(repository, 'tests/fixtures/csharp-coverage-verdicts.json'), 'utf8'));
  const listed = new Set(mutants.map(({ id }) => id));
  const here = (ids = []) => ids.filter((id) => listed.has(id)).sort();
  const { killed, timeout, ...others } = Object.fromEntries(Object.entries(verdicts).map(([status, ids]) => [status, ids.sort()]));
  const { timeout: endless, ...expected } = Object.fromEntries(Object.entries(known).map(([status, ids]) => [status, here(ids)]));
  assert.deepEqual(others, expected, JSON.stringify(others, null, 2));
  // One of these can fail a test first, or run out of stack, depending on how
  // fast the machine is.
  assert.deepEqual(timeout.filter((id) => !endless.includes(id)), []);
  assert.ok(killed.length > 200, `${killed.length} killed`);
  // Nothing of the pass stays beside what was built.
  assert.deepEqual(globSync('.supercov/workspaces/**/*.supercov', { cwd: project }), []);

  // A second run compiles nothing, in the copy or in the project.
  const [copy] = globSync('.supercov/workspaces/*/sample', { cwd: project }).map((path) => resolve(project, path));
  const built = written(copy);
  assert.notDeepEqual(Object.keys(built), []);
  // Beside each build of the library's is Supercov's, though one did not find
  // it by itself (Lib.csproj).
  for (const library of Object.keys(built).filter((file) => basename(file) === 'Lib.dll')) assert.ok(join(dirname(library), 'Supercov.Runtime.dll') in built, library);
  assert.deepEqual(ended(measured(project, ['dotnet', 'test']).stdout), plain);
  assert.deepEqual(written(copy), built);
  assert.deepEqual(written(project), own);
  assert.equal(passes('git', ['status', '--porcelain'], project), '');
  assert.deepEqual(found(project), EXPECTED);

  // The command takes the project for built, as it is; its copy is not.
  rmSync(copy, { recursive: true, maxRetries: 10, retryDelay: 100 });
  const unbuilt = measured(project, ['dotnet', 'test', '--no-build']);
  assert.match(unbuilt.stderr, /the test command takes the project for built, and its copy is not: running `dotnet build` first/u);
  assert.deepEqual(ended(unbuilt.stdout), plain);

  // Tests that are a program of their own, started as one, and several of
  // them by the .NET 10 SDK's `dotnet test`, where the project asks for it.
  measured(project, ['dotnet', 'run', '--project', 'tests/Xunit4.Tests']);
  assert.deepEqual(outcomes(project), { passed: 2, failed: 0, skipped: 0 });
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:15'), ['Xunit4.Tests.TogetherTests.Big']);
  if (major >= 10) {
    const names = ['MSTest45.Tests', 'NUnit.Tests', 'Xunit4.Tests'].map((name) => `tests/${name}/${name}.csproj`);
    const added = { 'global.json': '{ "test": { "runner": "Microsoft.Testing.Platform" } }\n', 'Platform.sln': solution(['src/Lib/Lib.csproj', ...names]) };
    for (const [file, text] of Object.entries(added)) writeFileSync(resolve(project, file), text);
    for (const options of [[], ['--no-build', '--output', 'Detailed']]) {
      measured(project, ['dotnet', 'test', '--solution', 'Platform.sln', ...options], 0, { SAMPLE_PLATFORM: 'true' });
      assert.deepEqual(outcomes(project), { passed: 20, failed: 0, skipped: 3 });
      assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:15'), ['MSTests.Plain.Big', 'NUnit.Tests.Anew.Nothing', 'NUnit.Tests.Plain.Big', 'Xunit4.Tests.TogetherTests.Big']);
    }
    for (const file of Object.keys(added)) rmSync(resolve(project, file));
  }

  // What the command writes is in the project, about the project.
  measured(project, ['dotnet', 'test', 'tests/NUnit.Tests', '-c', 'Release', '--logger', 'trx']);
  const [report] = globSync('tests/NUnit.Tests/TestResults/*.trx', { cwd: project });
  const said = readFileSync(resolve(project, report), 'utf8');
  assert.ok(said.toLowerCase().includes(resolve(project, 'tests/NUnit.Tests/bin/Release').toLowerCase()), said.slice(0, 2000));
  assert.doesNotMatch(said, /\.supercov/u);
  rmSync(resolve(project, 'tests/NUnit.Tests/TestResults'), { recursive: true });

  // A test that failed ran what it ran, and is left out where only tests
  // that passed are asked for.
  const library = resolve(project, 'src/Lib/Basics.cs');
  const before = readFileSync(library, 'utf8');
  writeFileSync(
    resolve(project, 'tests/Xunit2.Tests/FailingTests.cs'),
    'using Lib;\nusing Xunit;\n\nnamespace Xunit2.Tests;\n\npublic class FailingTests\n{\n    [Fact] public void Fails() => Assert.Equal("b", Basics.Open(1));\n    [Fact] public void Passes() => Assert.Equal("b", Basics.Open(2));\n}\n',
  );
  measured(project, ['dotnet', 'test', 'tests/Xunit2.Tests'], 1);
  assert.equal(outcomes(project).failed, 1);
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:84'), ['Xunit2.Tests.FailingTests.Fails']);
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:84', '--filter', 'passed'), []);
  assert.deepEqual(testsOf(project, 'src/Lib/Basics.cs:85'), ['Xunit2.Tests.FailingTests.Passes']);

  // A change to one method affects the test that ran it, and tests that did
  // not pass are always asked for again.
  writeFileSync(library, before.replace('return -2;', 'return -3;'));
  const affected = run(binary, ['runs', 'latest', 'tests', 'affected', '--names'], project);
  assert.equal(affected.status, 0, affected.stderr);
  assert.deepEqual(affected.stdout.trim().split(/\r?\n/u).sort(), ['Xunit2.Tests.BasicsTests.Guarded', 'Xunit2.Tests.BasicsTests.Skipped', 'Xunit2.Tests.FailingTests.Fails']);

  // Code that does not compile gives the compiler's own errors.
  writeFileSync(library, before.replace('return -2;', 'return "no number";'));
  const errors = ({ stdout, stderr }) => [...new Set(`${stdout}${stderr}`.split('\n').flatMap((line) => line.match(/\S*Basics\.cs\(.*error CS\d+: [^[]*/u) ?? []))].map((line) => line.trim()).sort();
  const [alone, under] = [run('dotnet', ['build', 'src/Lib'], project), run(binary, ['--', 'dotnet', 'build', 'src/Lib'], project)];
  assert.deepEqual([under.status, errors(under)], [alone.status, errors(alone)], `${under.stdout}${under.stderr}`);
  assert.equal(errors(alone).length, 1, alone.stdout);
  writeFileSync(library, before);

  // A run that cannot be moved into the store says so, and none is published.
  const unpublished = run(binary, ['--', 'dotnet', 'test', 'tests/Xunit2.Tests'], project, { SUPERCOV_TEST_FAULT: 'fs.rename#lifecycle.publish-run-with-fault.rename' });
  assert.notEqual(unpublished.status, 0, unpublished.stderr);
  assert.match(unpublished.stderr, /test fault at fs \(lifecycle\.publish-run-with-fault\.rename/u, `${unpublished.stdout}${unpublished.stderr}`);
  assert.doesNotMatch(unpublished.stderr, /panicked/u);

  // Arguments to base and this run before the constructor body. The last
  // argument is skipped when evaluating the first one throws.
  const constructors = resolve(temporary, 'constructors');
  cpSync(resolve(repository, 'tests/fixtures/csharp-constructors'), constructors, { recursive: true });
  trackFixture(constructors);
  const messages = run(binary, ['mutants', '--', 'dotnet', 'test', 'tests/Checks/Checks.csproj'], constructors);
  assert.equal(messages.status, 0, messages.stdout + messages.stderr);
  const argumentsTested = passes(binary, ['runs', 'latest', 'mutants', '--format', 'jsonl'], constructors).trim().split('\n').map((line) => JSON.parse(line));
  const strings = argumentsTested.filter(({ mutator }) => mutator === 'StringLiteral');
  assert.deepEqual(strings.map(({ original, weak, strong }) => [original, weak.code, strong?.status]), [
    [`$"Unknown key '{key}'. "`, 'statement-not-run', 'no-coverage'],
    ['"Check the settings."', 'statement-not-run', 'no-coverage'],
    ['$"Missing {key}."', 'reached', 'killed'],
    ['"retry"', 'reached', 'killed'],
    ['"never called"', 'statement-not-run', 'no-coverage'],
  ]);

  // Each flag can install a listener. Neither edit alone can call it.
  const callbacks = resolve(temporary, 'callbacks');
  cpSync(resolve(repository, 'tests/fixtures/csharp-callbacks'), callbacks, { recursive: true });
  trackFixture(callbacks);
  const together = run(binary, ['mutants', '--', 'dotnet', 'test', 'tests/Checks/Checks.csproj'], callbacks, { SUPERCOV_STRONG_WORKERS: '1' });
  assert.equal(together.status, 0, together.stdout + together.stderr);
  const flags = passes(binary, ['runs', 'latest', 'mutants', '--format', 'jsonl'], callbacks).trim().split('\n').map((line) => JSON.parse(line));
  assert.deepEqual(flags.map(({ strong }) => strong?.status), ['survived', 'survived'], JSON.stringify(flags));

  // The statement ran even when ?? skipped the literal or a nested throw.
  const coalescing = resolve(temporary, 'coalescing');
  cpSync(resolve(repository, 'tests/fixtures/csharp-coalesce'), coalescing, { recursive: true });
  trackFixture(coalescing);
  const fallback = run(binary, ['mutants', '--', 'dotnet', 'test', 'tests/Checks/Checks.csproj'], coalescing);
  assert.equal(fallback.status, 0, fallback.stdout + fallback.stderr);
  const changes = passes(binary, ['runs', 'latest', 'mutants', '--format', 'jsonl'], coalescing).trim().split('\n').map((line) => JSON.parse(line));
  const skipped = changes.filter(({ weak }) => weak.reach === 'not-reached');
  assert.deepEqual(skipped.map(({ original }) => original).sort(), [
    '"not selected"', '"unneeded"', '"unused"', 'name ?? "unused"',
  ]);
  assert.ok(skipped.every(({ weak, strong }) => weak.code === 'fallback-not-run' && strong?.status === 'no-coverage'));
  assert.deepEqual(changes.filter(({ strong }) => strong?.status === 'killed').map(({ original }) => original).sort(), [
    '"needed"', '"selected"', '"sometimes"', 'name ?? "unneeded"', 'value ?? "not selected"', 'value ?? "sometimes"',
  ]);
  assert.equal(changes.filter(({ strong }) => strong?.status === 'survived').length, 2);

  // The static field forces a new copy for the control run. A named EF Core
  // store must keep rows across contexts in one copy and lose them between copies.
  if (major >= 11) {
    const store = resolve(temporary, 'store');
    cpSync(resolve(repository, 'tests/fixtures/csharp-in-memory'), store, { recursive: true });
    trackFixture(store);
    const checked = run(binary, ['mutants', '--', 'dotnet', 'test', 'tests/Checks/Checks.csproj'], store, { SUPERCOV_STRONG_WORKERS: '1' });
    assert.equal(checked.status, 0, checked.stdout + checked.stderr);
    const rows = passes(binary, ['runs', 'latest', 'mutants', '--format', 'jsonl'], store).trim().split('\n').map((line) => JSON.parse(line));
    const rates = Array.from({ length: 11 }, (_, i) => Array(i + 2).fill('1').join(' + '));
    const price = rows.filter(({ file }) => file !== 'src/Shop/Stock.cs');
    assert.deepEqual(price.map(({ original }) => original).sort(), [...rates, 'n * Rate']);
    for (const row of price) assert.equal(row.strong?.status, 'killed', row.id);

    // Clearing the listeners in the first test must suppress its own
    // assertions only. The next test detects the changed condition.
    const changed = rows.find(({ original, replacement }) => original === 'count == 1' && replacement === 'count != 1');
    assert.equal(changed?.strong?.status, 'killed', JSON.stringify(rows));
    assert.match(changed.strong.killedBy, /StockTests\.ChecksStock$/u);
  }

  console.log(`[csharp-coverage] .NET SDK ${sdk}: each of the ${tests} tests is told apart, with exact totals; a second run compiles nothing; failures, what the command writes and affected tests read as they are`);
} finally {
  if (process.env.KEEP) console.log(`[csharp-coverage] kept ${temporary}`);
  else rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
