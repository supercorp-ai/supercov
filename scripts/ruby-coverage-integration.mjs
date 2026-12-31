#!/usr/bin/env node
// End-to-end gate for the owned Ruby frontend: a real Ruby 3.3+ runs the
// construct fixture through RSpec and Minitest with nothing but Supercov's
// environment variables, and the published run must report the exact
// denominator and observations the fixture is designed to produce.

import assert from 'node:assert/strict';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';

const repository = resolve(import.meta.dirname, '..');
const binary = (process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`));
const launcher = resolve(repository, 'bin/supercov.js');
const fixture = resolve(repository, 'tests/fixtures/ruby-coverage');
// The runner spells TEMP as an 8.3 short name; the product resolves paths
// to long names, and a Ruby load path in two spellings loads every file
// twice. Real installations live under long names, so hand it those.
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-ruby-coverage-'));
const project = resolve(temporary, 'project');

function interpreterVersion(program) {
  const probe = spawnSync(program, ['-e', 'puts RUBY_VERSION'], { encoding: 'utf8' });
  if (probe.status !== 0) return null;
  const [major, minor] = probe.stdout.trim().split('.').map(Number);
  return { major, minor };
}

// Where `gem` and the interpreter itself live. Deriving this from the string
// that launched Ruby breaks the moment that string is a bare `ruby` from PATH,
// which is how every CI runner provides it.
function interpreterBindir(program) {
  const probe = spawnSync(program, ['-e', 'print RbConfig::CONFIG["bindir"]'], { encoding: 'utf8' });
  assert.equal(probe.status, 0, `could not ask ${program} for its bindir: ${probe.stderr}`);
  return probe.stdout.trim();
}

function findInterpreter() {
  const candidates = process.env.SUPERCOV_RUBY
    ? [process.env.SUPERCOV_RUBY]
    : ['/opt/homebrew/opt/ruby/bin/ruby', 'ruby'];
  for (const candidate of candidates) {
    const version = interpreterVersion(candidate);
    if (version && (version.major > 3 || (version.major === 3 && version.minor >= 3))) return candidate;
  }
  throw new Error('ruby-coverage integration needs Ruby 3.3 or newer on PATH (or SUPERCOV_RUBY)');
}

// On Windows `gem` is a batch file, which only a command interpreter can start.
const windows = process.platform === 'win32';
function shell(command, args) {
  return windows
    ? [process.env.ComSpec ?? 'cmd.exe', ['/d', '/s', '/c', command, ...args]]
    : [command, args];
}

function run(program, args, options = {}) {
  const result = spawnSync(program, args, { encoding: 'utf8', ...options });
  assert.equal(result.status, 0, `${program} ${args.join(' ')}\n${result.stdout}\n${result.stderr}`);
  return result;
}

function supercov(args, environment, cwd = project) {
  return spawnSync(process.execPath, [launcher, ...args], {
    cwd,
    encoding: 'utf8',
    env: environment,
  });
}

function query(args, environment, cwd = project) {
  const result = supercov([...args, '--json'], environment, cwd);
  assert.equal(result.status, 0, result.stderr);
  const payload = JSON.parse(result.stdout);
  assert.equal(payload.ok, true, result.stdout);
  return payload.data;
}


// The strong pass on the latest run: no mutant in error, and `killed` killed
// by `killer`, the runner's own id for the test.
function assertStrongPass(runner, killed, killer, environment) {
  const ran = supercov(['runs', 'latest', 'mutants', 'test', '--json'], { ...environment, SUPERCOV_STRONG_JOBS: '2' });
  // The driver forks the loaded suite, which Windows cannot: there no mutant
  // runs, each is counted not run under its runner, and the pass exits 2.
  if (process.platform === 'win32') {
    assert.equal(ran.status, 2, `${runner} strong pass\n${ran.stdout}\n${ran.stderr}`);
    assert.ok(JSON.parse(ran.stdout).summary.notRun[runner] > 0, `${runner}: ${ran.stdout}`);
    return;
  }
  assert.equal(ran.status, 0, `${runner} strong pass\n${ran.stdout}\n${ran.stderr}`);
  const reply = JSON.parse(ran.stdout);
  assert.equal(reply.summary.error, 0, `${runner}: ${ran.stdout}\n${ran.stderr}`);
  assert.ok(reply.summary.killed > 0 && reply.summary.survived > 0, `${runner}: ${ran.stdout}`);
  // Every mutant, written whole: a reply holds only as many as fit.
  const output = resolve(temporary, `${runner}-mutants.jsonl`);
  const written = supercov(['runs', 'latest', 'mutants', '--format', 'jsonl', '--output', output], environment);
  assert.equal(written.status, 0, written.stderr);
  const listed = readFileSync(output, 'utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line));
  const mutant = listed.find((each) => each.id === killed);
  assert.equal(mutant?.strong?.status, 'killed', `${runner}: ${JSON.stringify(mutant ?? listed.length)}`);
  assert.equal(mutant.strong.killedBy, killer, `${runner}: ${JSON.stringify(mutant)}`);
}

function assertStdlibOnlyTotals(summary) {
  // Ruby 3.3 measures through Coverage alone: lines, methods and stdlib
  // branches are exact, probe-driven obligations are declared unmeasured.
  assert.equal(summary.model.variant, 'ruby-owned-coverage');
  // `case ... in`, `x = begin`, `kind = case`, `detail = {`, bare `begin` and
  // `if false` lines carry no line event on 3.3, so their statements are
  // declared unmeasured and leave the line total with them; on 3.4+ the
  // runtime probes them instead.
  assert.deepEqual([summary.coverage.lines.covered, summary.coverage.lines.total], [79, 82], JSON.stringify(summary.coverage));
  assert.equal(summary.testExitCode, 0);
  // 3.3 declares two interpreter boundaries (a line it never counts, the
  // probe-only obligations), so the run is not Complete there by design.
  assert.equal(summary.measurement.complete, false, JSON.stringify(summary.measurement));
}

function assertFixtureTotals(summary) {
  // The fixture is designed so `return "unreachable"` and `when Array` never
  // run, `c` in `a && (b || c)` never short-circuits, `cache[key] ||=` never
  // short-circuits, and the guard `n > 5` is never false. Everything
  // else is observed exactly, including elsif, ternaries, `for`/`while`/
  // `until`, safe navigation, case/in, rescue flow and same-line statements.
  assert.equal(summary.model.variant, 'ruby-owned-coverage');
  assert.deepEqual([summary.coverage.lines.covered, summary.coverage.lines.total], [85, 88], JSON.stringify(summary.coverage));
  assert.deepEqual([summary.coverage.branches.covered, summary.coverage.branches.total], [87, 102], JSON.stringify(summary.coverage));
  assert.deepEqual([summary.coverage.coveredConditions, summary.coverage.conditions], [13, 19], JSON.stringify(summary.coverage));
  assert.equal(summary.testExitCode, 0);
  assert.equal(summary.measurement.complete, true, JSON.stringify(summary.measurement));
}

try {
  const ruby = findInterpreter();
  const version = interpreterVersion(ruby);
  // Ruby 3.3+ compiles instrumented files with a probe on every statement.
  const probes = version.major > 3 || version.minor >= 3;
  const assertTotals = probes ? assertFixtureTotals : assertStdlibOnlyTotals;
  const rubyDirectory = interpreterBindir(ruby);
  const gems = resolve(temporary, 'gems');
  run(...shell(resolve(rubyDirectory, windows ? 'gem.cmd' : 'gem'), [
    'install',
    '--install-dir',
    gems,
    '--no-document',
    'rspec',
    'minitest',
    'test-unit',
    'cucumber',
  ]));
  cpSync(fixture, project, { recursive: true });
  run('git', ['init', '-q', '.'], { cwd: project });

  const environment = {
    ...process.env,
    SUPERCOV_RUST_BINARY: binary,
    GEM_PATH: gems,
    PATH: [rubyDirectory, resolve(gems, 'bin'), process.env.PATH].join(delimiter),
  };
  delete environment.RUBYOPT;
  delete environment.GEM_HOME;

  const rspec = supercov(['--', 'rspec'], environment);
  assert.equal(rspec.status, 0, `${rspec.stdout}\n${rspec.stderr}`);
  assert.match(rspec.stdout, /\[coverage\] evidence:/);
  assert.match(rspec.stderr, /13 test\(s\) across 1 source file\(s\)/);
  assert.match(rspec.stderr, /interpreter process\(es\) on Ruby (3\.[3-9]|[4-9])/);
  assertTotals(query(['runs', 'latest'], environment));
  // A run that cannot be moved into the store is said, and none is published.
  const unpublished = supercov(['--', 'rspec'], { ...environment, SUPERCOV_TEST_FAULT: 'fs.rename#lifecycle.publish-run-with-fault.rename' });
  assert.notEqual(unpublished.status, 0, unpublished.stderr);
  assert.match(unpublished.stderr, /test fault at fs \(lifecycle\.publish-run-with-fault\.rename/u, unpublished.stderr);
  assert.doesNotMatch(unpublished.stderr, /panicked/u, unpublished.stderr);

  // RSpec can finish an example without entering its per-example hooks.
  const cases = resolve(temporary, 'outcomes');
  mkdirSync(resolve(cases, 'lib'), { recursive: true });
  writeFileSync(resolve(cases, 'lib/answer.rb'), 'def answer\n  42\nend\n');
  writeFileSync(resolve(cases, 'outcomes_spec.rb'), `
require_relative 'lib/answer'
RSpec.describe 'outcomes' do
  it 'no body'
  xit('disabled') { answer }
  it('metadata', skip: 'later') { answer }
  it('runtime') { skip 'later' }
  it('expected failure') { pending 'later'; expect(answer).to eq(1) }
  it('unexpected success') { pending 'later'; expect(answer).to eq(42) }
  context 'disabled' do
    before(:context) { skip 'later' }
    it('never runs') { answer }
  end
  context 'blocked' do
    before(:context) { raise 'setup failed' }
    it('never runs') { answer }
  end
end
`);
  const outcomes = supercov(['--', 'rspec', 'outcomes_spec.rb', '--order', 'defined'], environment, cases);
  assert.equal(outcomes.status, 1, outcomes.stderr);
  assert.match(outcomes.stdout, /8 examples, 2 failures, 6 pending/);
  const example = id => query(['runs', 'latest', 'test', `outcomes_spec.rb[1:${id}]`], environment, cases).tests[0];
  for (const id of [1, 2, 3, '7:1']) {
    const skipped = example(id);
    assert.equal(skipped.outcome, 'skipped');
    assert.deepEqual(skipped.phases.map(phase => phase.kind), ['test']);
    assert.deepEqual(skipped.hits, []);
  }
  assert.equal(example(4).outcome, 'skipped');
  assert.deepEqual(example(5).attempts, [{ retry: 0, status: 'failed', expectedStatus: 'failed' }]);
  assert.deepEqual(example(6).attempts, [{ retry: 0, status: 'passed', expectedStatus: 'failed' }]);
  const blocked = example('8:1');
  assert.equal(blocked.outcome, 'failed');
  assert.deepEqual(blocked.phases.map(phase => phase.kind), ['setup']);
  const dryRun = supercov(['--', 'rspec', 'outcomes_spec.rb', '--dry-run'], environment, cases);
  assert.match(dryRun.stderr, /the Ruby run produced no test outcomes/);

  // A Ruby script with no test runner is the command's choice, not a
  // Supercov bug: the run says which runners it measures, and keeps no
  // evidence to send.
  const plain = resolve(temporary, 'plain');
  mkdirSync(resolve(plain, 'test'), { recursive: true });
  writeFileSync(resolve(plain, 'Gemfile'), 'source "https://rubygems.org"\n');
  writeFileSync(resolve(plain, 'double.rb'), 'def double(x)\n  x * 2\nend\n');
  writeFileSync(resolve(plain, 'test/check.rb'), 'require_relative "../double"\nraise "bad" unless double(2) == 4\n');
  run('git', ['init', '-q', '.'], { cwd: plain });
  const unrun = supercov(['--', 'ruby', 'test/check.rb'], environment, plain);
  assert.notEqual(unrun.status, 0, unrun.stderr);
  assert.match(unrun.stderr, /produced no test outcomes; Supercov measures Ruby through RSpec, Minitest/);
  assert.doesNotMatch(unrun.stderr, /Supercov bug/);

  if (probes) {
    const compound = query(['runs', 'latest', 'decision', 'lib/shapes.rb:8'], environment);
    assert.deepEqual(compound.decisions[0].meta.conditions, ['a', 'b', 'c']);
    const vectors = compound.decisions[0].vectors
      .map((vector) => `${vector.values.map((value) => (value === null ? '-' : value ? 'T' : 'F')).join('')}->${vector.outcome ? 'T' : 'F'}`)
      .sort();
    assert.deepEqual(vectors, ['F--->F', 'TFF->F', 'TFT->T'], 'MC/DC vectors from operand probes');

    // A recursive predicate can go past 64 open evaluations. Two fibers
    // can finish in the opposite order from a stack of nested calls.
    const nested = resolve(temporary, 'nested');
    mkdirSync(resolve(nested, 'lib'), { recursive: true });
    mkdirSync(resolve(nested, 'test'), { recursive: true });
    writeFileSync(resolve(nested, 'lib/nested.rb'), `module Nested
  def self.deep(n)
    if (n > 0 && deep(n - 1)) || n == 0
      true
    else
      false
    end
  end

  def self.interleaved(a, b)
    if (a && b) || Fiber.yield
      true
    else
      false
    end
  end
end
`);
    writeFileSync(resolve(nested, 'test/nested_test.rb'), `require 'minitest/autorun'
require 'nested'
class NestedTest < Minitest::Test
  def test_decisions
    assert Nested.deep(80)
    left = Fiber.new { Nested.interleaved(true, false) }
    right = Fiber.new { Nested.interleaved(false, true) }
    left.resume
    right.resume
    refute left.resume(false)
    assert right.resume(true)
  end
end
`);
    const deep = supercov(['--', 'ruby', '-Ilib', 'test/nested_test.rb'], environment, nested);
    assert.equal(deep.status, 0, deep.stdout + deep.stderr);
    assert.equal(query(['runs', 'latest'], environment, nested).measurement.complete, true);
    const nestedVectors = line => query(['runs', 'latest', 'decision', `lib/nested.rb:${line}`], environment, nested)
      .decisions[0].vectors.map(({ values, outcome }) => [...values, outcome]).sort();
    assert.deepEqual(nestedVectors(3), [[false, null, true, true], [true, true, null, true]]);
    assert.deepEqual(nestedVectors(11), [[false, null, true, true], [true, false, false, false]]);

    const child = query(['runs', 'latest', 'line', 'lib/shapes.rb:8'], environment);
    assert.match(JSON.stringify(child), /shapes_spec\.rb\[1:10\]/, 'IO.popen child inherits the exact example identity');

    const rescue = query(['runs', 'latest', 'line', 'lib/shapes.rb:66'], environment);
    assert.doesNotMatch(JSON.stringify(rescue), /not observed: body completed/, 'begin completion is observed through the probe');

    // Every test that runs a line is credited with it, not only the first:
    // Ruby's one-shot lines fire once per process, and the statement probes
    // are what give each test its own line set.
    writeFileSync(
      resolve(project, 'twice_spec.rb'),
      'require_relative "lib/shapes"\n' +
        'RSpec.describe Shapes do\n' +
        '  it("first") { expect(Shapes.classify(true, true, false)).to eq(:yes) }\n' +
        '  it("second") { expect(Shapes.classify(true, false, true)).to eq(:yes) }\n' +
        'end\n',
    );
    const twice = supercov(['--', 'rspec', 'twice_spec.rb'], environment);
    assert.equal(twice.status, 0, `${twice.stdout}\n${twice.stderr}`);
    const both = query(['runs', 'latest', 'line', 'lib/shapes.rb:9'], environment);
    assert.equal(both.totalTests, 2, `both examples ran :yes: ${JSON.stringify(both.tests)}`);
    rmSync(resolve(project, 'twice_spec.rb'));
  } else {
    const file = query(['runs', 'latest', 'file', 'lib/shapes.rb'], environment);
    assert.match(JSON.stringify(file), /ruby-probe-obligations-need-3\.4/, 'Ruby 3.3 declares probe obligations unmeasured');
  }

  if (probes) {
    // A file Supercov cannot instrument, or is asked to leave alone, still
    // loads and is still measured through Ruby's line events; what only a
    // probe would have proven is declared. Multi-line bodies keep their branches and
    // methods through the statement that starts them. This is the same path
    // a compile failure takes.
    const skipped = supercov(['--', 'rspec'], { ...environment, SUPERCOV_RUBY_SKIP_PROBES: 'lib/shapes.rb' });
    assert.equal(skipped.status, 0, `${skipped.stdout}\n${skipped.stderr}`);
    assert.match(skipped.stderr, /13 test\(s\) across 1 source file\(s\)/, 'the suite still runs unmodified');
    const stdlibOnly = query(['runs', 'latest'], environment);
    // Without probes Ruby's own line events decide, and 3.3 has none for one
    // of these lines (declared unmeasured, so it leaves the total).
    assert.deepEqual(
      [stdlibOnly.coverage.lines.covered, stdlibOnly.coverage.lines.total],
      version.major > 3 || version.minor >= 4 ? [72, 73] : [71, 72],
      JSON.stringify(stdlibOnly.coverage),
    );
    assert.deepEqual(
      [stdlibOnly.coverage.branches.covered, stdlibOnly.coverage.branches.total],
      [4, 4],
      JSON.stringify(stdlibOnly.coverage),
    );
    // A method whose body starts on a line with no line event (one here, a
    // second on 3.3) cannot be observed without probes, so it is declared
    // rather than left as a gap no test could close.
    assert.deepEqual(
      [stdlibOnly.coverage.functions.covered, stdlibOnly.coverage.functions.total],
      version.major > 3 || version.minor >= 4 ? [15, 15] : [14, 14],
      'methods whose body starts on a line of its own stay measured without probes',
    );
    const declared = query(['runs', 'latest', 'file', 'lib/shapes.rb'], environment);
    assert.ok(declared.totalLimitations > 0, 'probe-only obligations are declared, not reported as gaps');
    assert.match(JSON.stringify(declared), /ruby-file-not-instrumented/);
  }

  // Control flow Ruby raises through. An unmatched `case ... in` raises
  // NoMatchingPatternError naming the pattern it last tried, and code that
  // rescues it must see exactly that under Supercov; the instrumented case
  // still records that no pattern matched. The tests leave three outcomes
  // unexercised, and those are the only gaps.
  if (probes) {
    const flow = resolve(temporary, 'flow');
    cpSync(resolve(repository, 'tests/fixtures/ruby-flow'), flow, { recursive: true });
    run('git', ['init', '-q', '.'], { cwd: flow });
    const measured = supercov(['--', 'ruby', '-Ilib', '-Itest', 'test/flow_test.rb'], environment, flow);
    assert.equal(measured.status, 0, `${measured.stdout}\n${measured.stderr}`);
    assert.match(measured.stdout, /17 assertions, 0 failures, 0 errors/);
    const gaps = query(['runs', 'latest', 'file', 'lib/flow.rb'], environment, flow);
    assert.deepEqual(gaps.gapLines.map((line) => line.line), [21, 28, 38], JSON.stringify(gaps.gapLines));
    assert.deepEqual([gaps.counts.uncoveredLines, gaps.counts.missingBranches, gaps.totalLimitations], [0, 3, 0], JSON.stringify(gaps.counts));

    // More of what Ruby writes: `||=` and `&&=` on instance and class
    // variables, a negated `unless`, a block over an empty collection and an
    // empty block, `when ... then`, a rescue modifier, `while`, and a `return`
    // as one arm's value. The one gap is the `||=` whose variable starts set;
    // the empty block, which no call can enter, is not counted.
    const more = supercov(['--', 'ruby', '-Ilib', '-Itest', 'test/more_test.rb'], environment, flow);
    assert.equal(more.status, 0, `${more.stdout}\n${more.stderr}`);
    assert.match(more.stdout, /23 assertions, 0 failures, 0 errors/);
    const moreGaps = query(['runs', 'latest', 'file', 'lib/more.rb'], environment, flow);
    assert.deepEqual(moreGaps.gapLines.map((line) => line.line), [5], JSON.stringify(moreGaps.gapLines));

    // `||=` and `&&=` on locals, globals, attributes, indexes and constants,
    // and arms that leave through `return` or `break`. Two outcomes stay
    // open: a constant assigned once at load is never found already set, and
    // the rescue never sees an error it does not match.
    const writes = supercov(['--', 'ruby', '-Ilib', '-Itest', 'test/writes_test.rb'], environment, flow);
    assert.equal(writes.status, 0, `${writes.stdout}\n${writes.stderr}`);
    assert.match(writes.stdout, /27 assertions, 0 failures, 0 errors/);
    const writesGaps = query(['runs', 'latest', 'file', 'lib/writes.rb'], environment, flow);
    assert.deepEqual(writesGaps.gapLines.map((line) => line.line), [4, 64], JSON.stringify(writesGaps.gapLines));
    assert.deepEqual([writesGaps.counts.uncoveredLines, writesGaps.counts.missingBranches], [0, 2], JSON.stringify(writesGaps.counts));

    // The last statement of a begin body whose arms leave through `return`:
    // unless, case, case/in, a nested begin, an if/elsif chain and a
    // parenthesised ternary are probed arm by arm, and so is `return x
    // rescue y`. The last `unless` has no `else`. Its return, fall-through
    // and both ways of raising must leave no gaps or limitations.
    const jumps = supercov(['--', 'ruby', '-Ilib', '-Itest', 'test/jumps_test.rb'], environment, flow);
    assert.equal(jumps.status, 0, `${jumps.stdout}\n${jumps.stderr}`);
    assert.match(jumps.stdout, /31 assertions, 0 failures, 0 errors/);
    const jumpGaps = query(['runs', 'latest', 'file', 'lib/jumps.rb'], environment, flow);
    assert.deepEqual(jumpGaps.gapLines, [], JSON.stringify(jumpGaps.gapLines));
    assert.deepEqual(
      [jumpGaps.counts.uncoveredLines, jumpGaps.counts.missingBranches, jumpGaps.totalLimitations],
      [0, 0, 0],
      JSON.stringify(jumpGaps.counts),
    );
  }

  const minitest = supercov(['--', 'ruby', '-Itest', 'test/shapes_test.rb'], environment);
  assert.equal(minitest.status, 0, `${minitest.stdout}\n${minitest.stderr}`);
  assert.match(minitest.stderr, /3 test\(s\) across 1 source file\(s\)/);
  const runners = supercov(['runs', 'latest', 'runners'], environment);
  assert.match(runners.stdout, /minitest\s+3 test\(s\)/);
  const matcher = query(['runs', 'latest', 'line', 'lib/shapes.rb:51'], environment);
  assert.match(JSON.stringify(matcher), /ShapesTest#test_matcher/, 'Minitest identity reaches the line');

  // A test's coverage is a lower bound, and affected-test selection has to
  // treat it as one.
  //
  // Ruby's Coverage reports a line the first time it executes in the process
  // and never again -- that is what makes collecting it cheap -- so the first
  // test to reach a line is credited with it and every later test that runs
  // the same line is recorded against none of it. Reading that silence as "the
  // change missed this test" dropped tests that ran the changed code out of
  // the selection, with exit 0: three tests all exercising one method offered
  // two of them to a runner.
  //
  // What `--names` emits has to be the set that is safe to run, so it carries
  // the tests whose own record proves the change reached them and the tests
  // whose record cannot say.
  writeFileSync(
    resolve(project, 'test/shared_line_test.rb'),
    [
      'require "minitest/autorun"',
      'require_relative "../lib/shapes"',
      '',
      'class SharedLineTest < Minitest::Test',
      '  def test_first',
      '    assert_equal :yes, Shapes.classify(true, true, false)',
      '  end',
      '',
      '  def test_second',
      '    assert_equal :yes, Shapes.classify(true, true, false)',
      '  end',
      '',
      '  def test_third',
      '    assert_equal :yes, Shapes.classify(true, true, false)',
      '  end',
      'end',
      '',
    ].join('\n'),
  );
  const shared = supercov(['--', 'ruby', '-Itest', 'test/shared_line_test.rb'], environment);
  assert.equal(shared.status, 0, `${shared.stdout}\n${shared.stderr}`);
  assert.match(shared.stderr, /3 test\(s\)/, shared.stderr);

  // Change the body all three ran. Exactly one of them is credited with the
  // line; which one depends on Minitest's order, so the check is on the
  // selection rather than on any test's numbers.
  const shapes = resolve(project, 'lib/shapes.rb');
  const before = readFileSync(shapes, 'utf8');
  assert.ok(before.includes('      :yes\n'), 'the fixture still has the branch this rests on');
  writeFileSync(shapes, before.replace('      :yes\n', '      :indeed\n'));
  try {
    const names = supercov(['runs', 'latest', 'tests', 'affected', '--names'], environment);
    assert.equal(names.status, 0, names.stderr);
    const selected = names.stdout.split('\n').filter(Boolean);
    for (const test of [
      'SharedLineTest#test_first',
      'SharedLineTest#test_second',
      'SharedLineTest#test_third',
    ]) {
      assert.ok(
        selected.includes(test),
        `${test} ran the changed method, so a runner has to be offered it: ${selected.join(', ')}`,
      );
    }
  } finally {
    writeFileSync(shapes, before);
    rmSync(resolve(project, 'test/shared_line_test.rb'), { force: true });
  }

  const testUnit = supercov(['--', 'ruby', '-Itest', 'test/unit_style_test.rb'], environment);
  assert.equal(testUnit.status, 0, `${testUnit.stdout}\n${testUnit.stderr}`);
  assert.match(testUnit.stderr, /2 test\(s\) across 1 source file\(s\)/);
  const testUnitRunners = supercov(['runs', 'latest', 'runners'], environment);
  assert.match(testUnitRunners.stdout, /test-unit\s+2 test\(s\)/);
  const negation = query(['runs', 'latest', 'line', 'lib/shapes.rb:36'], environment);
  assert.match(JSON.stringify(negation), /UnitStyleTest#test_negation/, 'test-unit identity reaches the line');
  const testUnitFile = query(['runs', 'latest', 'file', 'lib/shapes.rb'], environment);
  assert.doesNotMatch(JSON.stringify(testUnitFile), /ruby-runner-adapter-failed/, 'the test-unit adapter installed completely');
  // test-unit required on the command line loads before Supercov's runtime
  // (a `-r` there comes before RUBYOPT's), as Rake's test task does with
  // `-rhelper`: its adapter installs anyway, and its autorun, which Ruby
  // then calls after Supercov's own `at_exit`, still writes its evidence.
  const preloaded = supercov(['--', 'ruby', '-rtest/unit', '-Itest', 'test/unit_style_test.rb'], environment);
  assert.equal(preloaded.status, 0, `${preloaded.stdout}\n${preloaded.stderr}`);
  assert.doesNotMatch(preloaded.stdout, /IOError/, preloaded.stdout);
  assert.match(preloaded.stderr, /2 test\(s\) across 1 source file\(s\)/, preloaded.stderr);
  if (probes) {
    assertStrongPass('test-unit', 'lib/shapes.rb:38:5-38:11:String:removed', 'UnitStyleTest#test_negation', environment);
  }

  // Thread-parallel Minitest: every statement has a probe, so each test
  // keeps its own.
  const parallel = supercov(['--', 'ruby', '-Itest', 'test/parallel_test.rb'], environment);
  assert.equal(parallel.status, 0, `${parallel.stdout}\n${parallel.stderr}`);
  assert.match(parallel.stderr, /4 test\(s\) across 1 source file\(s\)/);
  const parallelFile = query(['runs', 'latest', 'file', 'lib/shapes.rb'], environment);
  assert.doesNotMatch(JSON.stringify(parallelFile), /ruby-concurrent-test-phases/);
  const thirteen = JSON.stringify(query(['runs', 'latest', 'line', 'lib/shapes.rb:13'], environment));
  assert.match(thirteen, /test_classify_no/);
  assert.doesNotMatch(thirteen, /test_classify_yes|test_logical|test_countdown/);

  const cucumber = supercov(['--', 'cucumber', '--publish-quiet'], environment);
  assert.equal(cucumber.status, 0, `${cucumber.stdout}\n${cucumber.stderr}`);
  assert.match(cucumber.stderr, /2 test\(s\) across 1 source file\(s\)/);
  const cucumberRunners = supercov(['runs', 'latest', 'runners'], environment);
  assert.match(cucumberRunners.stdout, /cucumber\s+2 test\(s\)/);
  const countdown = query(['runs', 'latest', 'line', 'lib/shapes.rb:99'], environment);
  assert.match(JSON.stringify(countdown), /features\/shapes\.feature:7/, 'Cucumber scenario identity reaches the line');
  if (probes) {
    assertStrongPass('cucumber', 'lib/shapes.rb:49:10-49:15:NamedValue:nil', 'features/shapes.feature:2', environment);
  }

  // One failing test per runner, reported as one. Every leg above passes, so
  // a runner whose failure path was broken looked fine: the test-unit
  // adapter's result hooks never installed, and its failing tests were
  // reported as passed, until a run with a failing test was tried by hand.
  const failing = [
    ['minitest', ['ruby', '-Itest', 'test/failing/shapes_failing_test.rb']],
    ['test-unit', ['ruby', '-Itest', 'test/failing/unit_style_failing_test.rb']],
    ['rspec', ['rspec', 'spec_failing/shapes_failing_spec.rb']],
    ['cucumber', ['cucumber', '--publish-quiet', '-r', 'features', 'features_failing']],
  ];
  for (const [runner, command] of failing) {
    const result = supercov(['--', ...command], environment);
    assert.notEqual(result.status, 0, `${runner}: the failing test must fail the command\n${result.stdout}\n${result.stderr}`);
    const summary = query(['runs', 'latest'], environment);
    assert.deepEqual(
      [summary.testOutcomes.passed, summary.testOutcomes.failed],
      [1, 1],
      `${runner} must report one passing and one failing test: ${JSON.stringify(summary.testOutcomes)}`,
    );
    // Complete on 3.4+; 3.3 declares its interpreter boundaries here too.
    assert.equal(summary.measurement.complete, probes, `${runner}: ${JSON.stringify(summary.measurement)}`);
    const runners = supercov(['runs', 'latest', 'runners'], environment);
    assert.match(runners.stdout, new RegExp(`${runner}\\s+2 test\\(s\\)`), runners.stdout);
  }


  // A thread with no phase of its own (an Action Cable worker beside
  // Capybara's Puma) records under the process-wide phase while tests switch
  // it. It opened a second evidence file beside the test thread's, and read a
  // new phase before it was declared, so a run of Campfire's system tests
  // could not be published ("references undeclared context").
  const threadProject = resolve(temporary, 'threads');
  mkdirSync(resolve(threadProject, 'lib'), { recursive: true });
  mkdirSync(resolve(threadProject, 'test'), { recursive: true });
  writeFileSync(
    resolve(threadProject, 'lib/busy.rb'),
    [
      'module Busy',
      '  def self.spin(n)',
      '    total = 0',
      '    n.times do |i|',
      '      if i.even? && i % 3 == 0',
      '        total += 1',
      '      elsif i % 5 == 0 || i % 7 == 0',
      '        total += 2',
      '      end',
      '    end',
      '    total',
      '  end',
      'end',
      '',
    ].join('\n'),
  );
  writeFileSync(
    resolve(threadProject, 'test/busy_test.rb'),
    [
      'require "minitest/autorun"',
      'require "busy"',
      '',
      // It yields each round: a thread that never did held the interpreter
      // for whole time slices, and the suite crawled past CI's timeout on
      // Windows. Yielding interleaves more, and 4.9.0 failed every run.
      'Thread.new { loop { Busy.spin(40); Thread.pass } }',
      '',
      'class BusyTest < Minitest::Test',
      '  300.times do |index|',
      '    define_method("test_#{index}") do',
      '      assert_operator Busy.spin(5), :>=, 0',
      '    end',
      '  end',
      'end',
      '',
    ].join('\n'),
  );
  const threads = supercov(['--', 'ruby', '-Ilib', '-Itest', 'test/busy_test.rb'], environment, threadProject);
  assert.equal(threads.status, 0, `${threads.stdout}\n${threads.stderr}`);
  assert.equal(query(['runs', 'latest'], environment, threadProject).testOutcomes.passed, 300);

  // A suite stops a server it started by signalling it, and what a signalled
  // process keeps is not obvious: Ruby turns a terminating signal into
  // SignalException, which unwinds through the `at_exit` where Coverage's own
  // result is read, so the child keeps every line it measured. SIGKILL cannot
  // be caught in any language and loses that result, which is the documented
  // boundary. Both are asserted together, because a trap installed in the
  // runtime could quietly turn the first case into the second.
  const signalProject = resolve(temporary, 'signals');
  mkdirSync(resolve(signalProject, 'lib'), { recursive: true });
  mkdirSync(resolve(signalProject, 'test'), { recursive: true });
  writeFileSync(
    resolve(signalProject, 'lib/worker.rb'),
    [
      'module Worker',
      '  def self.handle(kind)',
      '    if kind == "termed"',
      '      first = kind.length',
      '      return "termed#{first}"',
      '    end',
      '    if kind == "killed"',
      '      second = kind.length',
      '      return "killed#{second}"',
      '    end',
      '    "other"',
      '  end',
      'end',
      '',
    ].join('\n'),
  );
  writeFileSync(
    resolve(signalProject, 'child.rb'),
    [
      'require "worker"',
      '$stdout.sync = true',
      'while (line = $stdin.gets)',
      '  $stdout.puts Worker.handle(line.strip)',
      'end',
      '',
    ].join('\n'),
  );
  writeFileSync(
    resolve(signalProject, 'test/signal_test.rb'),
    [
      'require "minitest/autorun"',
      'require "open3"',
      'require "rbconfig"',
      '',
      'class SignalTest < Minitest::Test',
      '  def drive(word, signal)',
      '    stdin, stdout, wait = Open3.popen2(RbConfig.ruby, "-Ilib", "child.rb")',
      '    stdin.puts word',
      '    assert_match(/#{word}/, stdout.gets.strip)',
      '    Process.kill(signal, wait.pid)',
      '    if Gem.win_platform?',
      '      # Windows has no signals: "KILL" is TerminateProcess, and Ruby then',
      '      # reports the child as exited -- with status 0, no less. Its stdin is',
      '      # still open, so nothing but the kill could have ended it.',
      '      assert wait.value.exited?, "the child must have ended, and only the kill could end it"',
      '    else',
      '      refute_nil wait.value.termsig, "the child must die from the signal"',
      '    end',
      '  end',
      '',
      '  def test_terminated',
      '    skip "Windows has no SIGTERM; every kill there is the hard case" if Gem.win_platform?',
      '    drive("termed", "TERM")',
      '  end',
      '',
      '  def test_hard_killed',
      '    drive("killed", "KILL")',
      '  end',
      'end',
      '',
    ].join('\n'),
  );
  const signals = supercov(
    ['--', 'ruby', '-Ilib', '-Itest', 'test/signal_test.rb'],
    environment,
    signalProject,
  );
  assert.equal(signals.status, 0, `${signals.stdout}\n${signals.stderr}`);
  if (!windows) {
    // Windows has no SIGTERM, so the fixture skips this case there.
    const terminated = query(['runs', 'latest', 'line', 'lib/worker.rb:4'], environment, signalProject);
    assert.match(
      JSON.stringify(terminated),
      /test_terminated/,
      'a child that took SIGTERM must keep the lines it covered',
    );
  }
  const hardKilled = query(['runs', 'latest', 'line', 'lib/worker.rb:8'], environment, signalProject);
  assert.doesNotMatch(
    JSON.stringify(hardKilled),
    /test_hard_killed/,
    'SIGKILL cannot be caught, so that result is gone and must not be claimed',
  );
  // Losing it is unavoidable; reporting those lines as merely uncovered is
  // not. The run says a process never reported, which blocks completeness, so
  // the number is read as the floor it is.
  const signalSummary = query(['runs', 'latest', 'summary'], environment, signalProject);
  assert.ok(
    signalSummary.measurement.limitations >= 1 && signalSummary.measurement.blocking >= 1,
    `a killed process must declare the gap it left: ${JSON.stringify(signalSummary.measurement)}`,
  );
  assert.equal(
    signalSummary.complete,
    false,
    'a run missing a process cannot call itself complete',
  );

  // Ruby 4 on Windows never finished a suite that started a Ractor, on ARM
  // or x64: the job hung at this case until CI cancelled it, while Ruby 3.4
  // on the same runners passed in minutes (addressable skips its own Ractor
  // spec on Ruby 4 Windows for the same reason). It runs everywhere else.
  const ractorsRun = !(windows && version.major >= 4);
  if (ractorsRun) {
    // Code a test runs inside a Ractor. A non-main Ractor cannot touch a
    // global, so a probe reaching for one raised Ractor::IsolationError in the
    // user's code and failed the test. The run must pass, keep what the main
    // Ractor ran, and say that what only the Ractor ran was not recorded.
    const ractorProject = resolve(temporary, 'ractors');
    mkdirSync(resolve(ractorProject, 'lib'), { recursive: true });
    mkdirSync(resolve(ractorProject, 'test'), { recursive: true });
    writeFileSync(
      resolve(ractorProject, 'lib/greet.rb'),
      [
        'module Greet',
        '  def self.hi(name)',
        '    if (name.empty? || name == "-") && name != "+"',
        '      "hi"',
        '    else',
        '      "hi #{name}"',
        '    end',
        '  end',
        'end',
        '',
      ].join('\n'),
    );
    writeFileSync(
      resolve(ractorProject, 'test/greet_test.rb'),
      [
        'require "minitest/autorun"',
        'require "greet"',
        '',
        'class GreetTest < Minitest::Test',
        '  def test_in_a_ractor',
        '    ractor = Ractor.new { Greet.hi("ann") }',
        '    assert_equal "hi ann", ractor.respond_to?(:value) ? ractor.value : ractor.take',
        '  end',
        '',
        '  def test_in_main',
        '    assert_equal "hi", Greet.hi("")',
        '  end',
        'end',
        '',
      ].join('\n'),
    );
    const ractors = supercov(
      ['--', 'ruby', '-W0', '-Ilib', '-Itest', 'test/greet_test.rb'],
      environment,
      ractorProject,
    );
    assert.equal(ractors.status, 0, `${ractors.stdout}\n${ractors.stderr}`);
    const inMain = query(['runs', 'latest', 'line', 'lib/greet.rb:4'], environment, ractorProject);
    assert.match(JSON.stringify(inMain), /test_in_main/, 'what the main Ractor ran is recorded');
    const ractorSummary = query(['runs', 'latest', 'summary'], environment, ractorProject);
    assert.ok(
      ractorSummary.measurement.limitations >= 1,
      `what only a Ractor ran must be declared unrecorded: ${JSON.stringify(ractorSummary.measurement)}`,
    );
  }

  // Probing a call or comparison must leave dispatch to the receiver,
  // even when it has none of Object's usual methods or redefines them.
  const values = resolve(temporary, 'values');
  mkdirSync(resolve(values, 'lib'), { recursive: true });
  mkdirSync(resolve(values, 'test'), { recursive: true });
  writeFileSync(resolve(values, 'lib/label.rb'), `class Label
  def tidy(s)
    s.strip
  end

  def small?(n)
    n < 10
  end
end
`);
  writeFileSync(resolve(values, 'test/label_test.rb'), `require "minitest/autorun"
require "label"

class Bare < BasicObject
  def strip = :tidy
  def <(n) = n == 10
end

class Proxy
  def class = raise("unexpected class lookup")
  def public_send(...) = raise("unexpected dispatch")
  def strip = :tidy
  def <(n) = n == 10
end

class LabelTest < Minitest::Test
  def test_bare
    assert_equal :tidy, Label.new.tidy(Bare.new)
    assert Label.new.small?(Bare.new)
  end

  def test_proxy
    assert_equal :tidy, Label.new.tidy(Proxy.new)
    assert Label.new.small?(Proxy.new)
  end

  def test_string_with_its_own_methods
    text = String.new(" x ")
    def text.class = raise("unexpected class lookup")
    def text.public_send(...) = raise("unexpected dispatch")
    assert_equal "x", Label.new.tidy(text)
  end

  def test_private_dispatch
    text = String.new(" x ")
    class << text
      private
      def public_send(...) = raise("unexpected dispatch")
    end
    assert_equal "x", Label.new.tidy(text)
  end

  def test_integer
    assert Label.new.small?(3)
  end
end
`);
  const measured = supercov(
    ['--', 'ruby', '-Ilib', 'test/label_test.rb'],
    { ...environment, SUPERCOV_MUTANTS: '1' },
    values,
  );
  assert.equal(measured.status, 0, `${measured.stdout}\n${measured.stderr}`);
  const { mutants } = query(['runs', 'latest', 'mutants', '--limit', '0'], environment, values);
  const infection = (id) => mutants.find((row) => row.id === id)?.weak.infection;
  assert.equal(infection('lib/label.rb:3:5-3:12:Send:s.lstrip'), 'unknown');
  assert.equal(infection('lib/label.rb:7:5-7:11:Send:n == 10'), 'infected');

  const signalled = windows
    ? 'a killed child declares what it took with it (Windows has no SIGTERM to keep coverage through)'
    : 'a signalled child keeps its coverage, and a killed one declares what it took with it';
  console.log(`[ruby-coverage] ${ruby} measured the fixture through RSpec, Minitest, test-unit, Cucumber and thread-parallel Minitest with exact totals, ${ractorsRun ? 'code run inside a Ractor passes and declares what it could not record' : 'the Ractor case skipped on Ruby 4 Windows ARM'}, and ${signalled}`);
} finally {
  rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 20 });
}
