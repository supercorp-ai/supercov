#!/usr/bin/env node
// End-to-end gate for Swift: the fixture's package under `swift test`, with
// the toolchain of this machine.
//
//   node scripts/swift-coverage-integration.mjs
//
// What the package's tests (XCTest's and Swift Testing's) reach of each file,
// and each thing they leave out, is written down in EXPECTED. Then: a second
// run builds nothing, other commands that end in the same tests, tests that
// fail and one that crashes, which tests a change affects, code that does not
// compile, and a run that cannot be published.
import assert from 'node:assert/strict';
import { cpSync, globSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { assertAssessed } from './assess-with-stand-in.mjs';

const repository = resolve(import.meta.dirname, '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, 'target/debug/supercov');
const fixture = resolve(repository, 'tests/fixtures/swift-coverage');
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-swift-coverage-'));
const mac = process.platform === 'darwin';

const asked = spawnSync('swift', ['--version'], { encoding: 'utf8' });
assert.equal(asked.status, 0, `swift-coverage integration needs Swift on PATH: ${asked.error ?? asked.stderr}`);
const toolchain = asked.stdout.trim().split('\n')[0];

// What the tests reach of each file, of its lines, branch outcomes and MC/DC
// conditions; what they leave out, by line; and what cannot be measured.
const EXPECTED = {
  'Sources/Shop/Basket.swift': {
    lines: '32/33',
    branches: '4/8',
    conditions: '0/0',
    gaps: ['18 branch nil', '31 branch not nil', '37 branch true', '38 statement "thank you"', '48 branch false'],
    limits: ['71 swift-unprobed'],
  },
  'Sources/Shop/Prices.swift': {
    lines: '46/52',
    branches: '19/26',
    conditions: '5/8',
    gaps: [
      '18 mcdc F- -> F',
      '25 branch case .member',
      '25 branch case .staff',
      '27 branch false',
      '28 statement return 10',
      '29 statement return 50',
      '35 branch false',
      '35 statement return false',
      '36 mcdc FTF -> F',
      '42 branch zero iterations',
      '45 branch not nil',
      '46 branch false',
      '50 mcdc TF- -> F',
      '85 statement return "unknown"',
      '103 function neverCalled',
      '104 statement let one = 1',
      '105 statement return one + 1',
    ],
    limits: [],
  },
  'Sources/shopctl/main.swift': {
    lines: '3/4',
    branches: '1/2',
    conditions: '0/0',
    gaps: ['4 branch false', '7 function closure', '7 statement print(total(words.compactMap { parse($0) }.map(Price.init(cents:)), voucher: nil))', '7 statement parse($0)'],
    limits: [],
  },
};
/** What ran outside every test, among the tests of a line. */
const OUTSIDE = '#<outside every test>';
const TESTS = { 'swift-testing': 6, xctest: 8 };

function run(program, args, cwd, extra = {}) {
  const result = spawnSync(program, args, { cwd, encoding: 'utf8', env: { ...process.env, ...extra }, maxBuffer: 1 << 28, timeout: 600_000 });
  assert.equal(result.error, undefined, `${program} ${args.join(' ')}: ${result.error}\n${result.stdout}\n${result.stderr}`);
  return result;
}

function passes(program, args, cwd) {
  const result = run(program, args, cwd);
  assert.equal(result.status, 0, `${program} ${args.join(' ')}\n${result.stdout}\n${result.stderr}`);
  return result;
}

/** Measures `command`, which has to exit with `status`. */
function measured(project, command, status = 0) {
  const result = run(binary, ['--', ...command], project);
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

/** What was printed without colours. */
// Now and then Swift 6.4 does not end a line that says how far it is, and what
// comes next follows on it: `[7 / 11] Shop/private/…/Prices.swift:3:14: error: …`.
const legible = ({ stdout, stderr }) => `${stdout}\n${stderr}`.replaceAll(/\u001b\[[\d;]*m/gu, '').replaceAll(/^\[\d+\s*\/\s*\d+\] [^/\n]*(?=\/)/gmu, '');

/** How each test ended, as both libraries say it. */
const ended = (result) =>
  [...new Set(legible(result).split('\n').flatMap((line) => line.match(/Test Case .* (?:passed|failed|skipped)|Test \S+(?: with \d+ test cases?)? (?:passed|failed|skipped)/u) ?? []))].sort();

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

/** When each object file was written, in `under`. */
const written = (under) => Object.fromEntries(globSync('.build/**/*.o', { cwd: under }).map((file) => [file, statSync(resolve(under, file)).mtimeMs]));

try {
  const project = resolve(temporary, 'sample');
  cpSync(fixture, project, { recursive: true });
  writeFileSync(resolve(project, '.gitignore'), '.build/\n.supercov/\n');
  passes('git', ['init', '-q', '.'], project);
  passes('git', ['add', '-A'], project);
  passes('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.com', 'commit', '-q', '-m', 'fixture'], project);

  // The same tests end the same way.
  const plain = ended(passes('swift', ['test'], project));
  const tests = Object.values(TESTS).reduce((sum, count) => sum + count, 0);
  assert.equal(plain.length, tests, plain.join('\n'));
  const own = written(project);
  const told = measured(project, ['swift', 'test']);
  assert.deepEqual(ended(told), plain);
  const reached = found(project);
  assert.deepEqual(reached, EXPECTED, JSON.stringify(reached, null, 2));
  const files = Object.keys(EXPECTED).length;
  assert.ok(told.stderr.includes(`[supercov] Swift coverage: ${tests} test(s) across ${files} source file(s)`), told.stderr);

  // Each test has its own, those that ran at the same time too.
  const summary = query(project, []);
  assert.equal(summary.tests, tests);
  assert.deepEqual(outcomes(project), { passed: tests - 2, failed: 0, skipped: 2 });
  assert.deepEqual(testsOf(project, 'Sources/Shop/Prices.swift:19'), ['ShopTests.PricesTests/testStaffHaveItFreeOnSundays']);
  assert.deepEqual(testsOf(project, 'Sources/Shop/Prices.swift:51'), ['ShopTests.BasketTests/parses(_:_:)']);
  assert.deepEqual(testsOf(project, 'Sources/Shop/Prices.swift:60'), ['ShopTests.countsDown()']);
  assert.deepEqual(testsOf(project, 'Sources/Shop/Basket.swift:49'), ['ShopTests.PricesTests/testTill']);
  // A program is the test's that started it, where Supercov can see that.
  assert.deepEqual(testsOf(project, 'Sources/shopctl/main.swift:5'), [mac ? OUTSIDE : 'ShopTests.ProgramTests/testUsage']);
  const [{ vectors }] = query(project, ['decision', 'Sources/Shop/Prices.swift:36']).decisions;
  const seen = vectors.map(({ values, outcome }) => `${values.map((value) => (value === null ? '-' : value ? 'T' : 'F')).join('')} ${outcome ? 'T' : 'F'}`);
  assert.deepEqual(seen.sort(), ['FF- F', 'FTT T', 'T-- T']);
  // Swift 6.2 tells nobody of a test's tags.
  if (!/version 6\.2\b/u.test(toolchain)) assert.equal(query(project, ['--tag', 'slow']).tests, 1);
  const runners = passes(binary, ['runs', 'latest', 'runners'], project).stdout;
  for (const [runner, count] of Object.entries(TESTS)) assert.match(runners, new RegExp(`^${runner}\\s+${count} test\\(s\\)`, 'mu'));

  // Each statement is asked about by a test that ran it, shown by itself.
  await assertAssessed(binary, project, process.env, [
    { test: 'ShopTests.PricesTests/testStaffHaveItFreeOnSundays', has: /class PricesTests[^]*onSunday: false/u, not: /func testDiscounts/u },
    { test: 'ShopTests.countsDown()', has: /@Test[^]*func countsDown\(\)/u, not: /func parses/u },
  ]);

  // A second run builds nothing, in the copy or in the project.
  const [copy] = globSync('.supercov/workspaces/*/sample', { cwd: project }).map((path) => resolve(project, path));
  const built = written(copy);
  assert.notDeepEqual(Object.keys(built), []);
  const again = measured(project, ['swift', 'test']);
  assert.doesNotMatch(again.stderr, /building the copy/u);
  assert.deepEqual(ended(again), plain);
  assert.deepEqual(written(copy), built);
  assert.deepEqual(written(project), own);
  assert.equal(passes('git', ['status', '--porcelain'], project).stdout, '');
  assert.deepEqual(found(project), EXPECTED);

  // Other commands that end in the same tests, and in some of them.
  writeFileSync(resolve(project, 'Makefile'), `test:\n\t${mac ? 'xcrun ' : ''}swift test --parallel\n`);
  measured(project, ['make', 'test']);
  assert.deepEqual(outcomes(project), { passed: tests - 2, failed: 0, skipped: 2 });
  assert.deepEqual(testsOf(project, 'Sources/Shop/Prices.swift:19'), ['ShopTests.PricesTests/testStaffHaveItFreeOnSundays']);
  rmSync(resolve(project, 'Makefile'));
  measured(project, ['sh', '-c', 'swift build --build-tests && swift test --skip-build --filter PricesTests/testTotal']);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 0, skipped: 0 });
  // Where the command wants the events of its tests itself, it has them.
  measured(project, ['swift', 'test', '--event-stream-output-path', 'events.jsonl', '--event-stream-version', '0', '--filter', 'countsDown']);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 0, skipped: 0 });
  assert.match(readFileSync(resolve(project, 'events.jsonl'), 'utf8'), /"testEnded"/u);
  rmSync(resolve(project, 'events.jsonl'));

  // A test that failed ran what it ran, and is left out where only tests
  // that passed are asked for. One that never ended failed too.
  const library = resolve(project, 'Sources/Shop/Prices.swift');
  const before = readFileSync(library, 'utf8');
  const failing = resolve(project, 'Tests/ShopTests/FailingTests.swift');
  const head = 'import XCTest\n\n@testable import Shop\n\nfinal class FailingTests: XCTestCase {\n';
  writeFileSync(failing, `${head}    func testFails() { XCTAssertEqual(neverCalled(), 3) }\n    func testThrows() throws { _ = try take(3, of: 1) }\n}\n`);
  measured(project, ['swift', 'test', '--filter', 'FailingTests|testTaking'], 1);
  assert.deepEqual(outcomes(project), { passed: 1, failed: 2, skipped: 0 });
  assert.deepEqual(testsOf(project, 'Sources/Shop/Prices.swift:104'), ['ShopTests.FailingTests/testFails']);
  assert.deepEqual(testsOf(project, 'Sources/Shop/Prices.swift:104', '--filter', 'passed'), []);

  // A change affects the tests that ran the function it is in, and tests that
  // did not pass are always asked for again.
  const affected = (from, to) => {
    assert.ok(before.includes(from), from);
    writeFileSync(library, before.replace(from, to));
    return passes(binary, ['runs', 'latest', 'tests', 'affected', '--names'], project).stdout.trim().split('\n').sort();
  };
  const failed = ['ShopTests.FailingTests/testFails', 'ShopTests.FailingTests/testThrows'];
  assert.deepEqual(affected('let one = 1', 'let one = 2'), failed);
  assert.deepEqual(affected('return stock - wanted', 'return stock + wanted'), [...failed, 'ShopTests.PricesTests/testTaking']);
  writeFileSync(library, before);

  writeFileSync(failing, `${head}    func testCrashes() { print(evens([])[neverCalled()]) }\n}\n`);
  measured(project, ['swift', 'test', '--filter', 'FailingTests'], 1);
  assert.deepEqual(outcomes(project), { passed: 0, failed: 1, skipped: 0 });
  assert.deepEqual(testsOf(project, 'Sources/Shop/Prices.swift:105'), ['ShopTests.FailingTests/testCrashes']);

  // A test that stops at a failed check reached the check itself and
  // nothing beyond it. The same lines do count when the checks pass.
  const checks = resolve(project, 'Sources/Shop/Checks.swift');
  writeFileSync(checks, `func remaining(_ wanted: Int, of stock: Int) -> Int {
    assert(wanted > 0)
    Swift.precondition(wanted <= stock)
    return stock - wanted
}
func order(_ count: Int) -> Int {
    let left = remaining(count, of: 1)
    return left
}
`);
  writeFileSync(failing, `${head}    func testZero() { print(order(0)) }
    func testTooMany() { print(order(2)) }
    func testEnough() { print(order(1)) }
}
`);
  for (const [test, last] of [['testZero', 2], ['testTooMany', 3], ['testEnough', 4]]) {
    measured(project, ['swift', 'test', '--filter', `FailingTests/${test}`], last === 4 ? 0 : 1);
    const ran = [`ShopTests.FailingTests/${test}`];
    assert.deepEqual(testsOf(project, 'Sources/Shop/Checks.swift:7'), ran);
    assert.deepEqual(testsOf(project, 'Sources/Shop/Checks.swift:8'), last === 4 ? ran : []);
    for (const line of [2, 3, 4]) {
      assert.deepEqual(testsOf(project, `Sources/Shop/Checks.swift:${line}`), line <= last ? ran : []);
    }
  }
  rmSync(checks);
  rmSync(failing);

  // Code that does not compile gives the compiler's own errors.
  writeFileSync(library, before.replace('sum += price.cents', 'sum += price.name'));
  const errors = (result) => [...new Set(legible(result).split('\n').flatMap((line) => line.match(/^\S*Prices\.swift:\d+:\d+: error: .*/u) ?? []))].sort();
  const [alone, under] = [run('swift', ['test'], project), run(binary, ['--', 'swift', 'test'], project)];
  assert.deepEqual([under.status, errors(under)], [alone.status, errors(alone)], `${legible(under)}\n--- by itself:\n${legible(alone)}`);
  assert.equal(errors(alone).length, 1, legible(alone));
  assert.match(under.stderr, /exited 1 before any test reported an outcome/u);
  writeFileSync(library, before);

  // What the build before it learned of the compiler's refusals still holds.
  const mended = measured(project, ['swift', 'test']);
  assert.deepEqual(ended(mended), plain);
  assert.deepEqual(found(project), EXPECTED);

  // An edit is built by the command itself, as without Supercov, where the
  // compiler refused nothing of its file.
  const program = resolve(project, 'Sources/shopctl/main.swift');
  writeFileSync(program, `${readFileSync(program, 'utf8')}// Edited.\n`);
  const edited = measured(project, ['swift', 'test']);
  assert.doesNotMatch(edited.stderr, /building the copy/u);
  assert.deepEqual(ended(edited), plain);
  assert.deepEqual(found(project), EXPECTED);

  // A run that cannot be moved into the store says so, and none is published.
  const unpublished = run(binary, ['--', 'swift', 'test'], project, { SUPERCOV_TEST_FAULT: 'fs.rename#lifecycle.publish-run-with-fault.rename' });
  assert.notEqual(unpublished.status, 0, unpublished.stderr);
  assert.match(unpublished.stderr, /test fault at fs \(lifecycle\.publish-run-with-fault\.rename/u, `${unpublished.stdout}${unpublished.stderr}`);
  assert.doesNotMatch(unpublished.stderr, /panicked/u);

  console.log(`[swift-coverage] ${toolchain}: each of the ${tests} tests is told apart, with exact totals; a second run builds nothing; failures, crashes, compile errors and affected tests read as they are`);
} finally {
  if (process.env.KEEP) console.log(`[swift-coverage] kept ${temporary}`);
  else rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
