// What a pull request's Self Coverage measures beside the affected tests:
// every test written in a file the change touched, a test it added included,
// by the name libtest runs it by.
import assert from 'node:assert/strict';
import test from 'node:test';
import { plan, rustTests, sliceTests, testsInFiles } from '../../scripts/ci-affected.mjs';

test('a Rust file names its tests by their path in the test binary', () => {
  const source = [
    '// #[test] fn commented() {}',
    'const S: &str = "#[test] fn quoted() {}";',
    "fn helper<'a>(x: &'a str) -> char { '{' }",
    '#[test]',
    'fn top() {}',
    '#[cfg(test)]',
    'mod tests {',
    '    use super::*;',
    '    #[test]',
    '    fn added() { let r = r#"}"#; }',
    '    mod deeper {',
    '        #[tokio::test]',
    '        async fn awaits() {}',
    '        fn not_a_test() {}',
    '    }',
    '    #[test]',
    '    #[should_panic(expected = "no")]',
    '    fn panics() {}',
    '}',
    '/* #[test] fn hidden() { */',
    '#[test]',
    'fn after() {}',
  ].join('\n');
  assert.deepEqual(rustTests('crates/engine/src/run/mod.rs', source), [
    'run::top',
    'run::tests::added',
    'run::tests::deeper::awaits',
    'run::tests::panics',
    'run::after',
  ]);
  assert.deepEqual(rustTests('crates/cli/tests/cli.rs', '#[test]\nfn new_one() {}\n'), ['new_one']);
  assert.deepEqual(rustTests('crates/cli/src/main.rs', 'mod tests {\n#[test]\nfn t() {}\n}\n'), ['tests::t']);
  assert.deepEqual(rustTests('crates/cli/src/bin/tool.rs', '#[test]\nfn t() {}\n'), ['t']);
  assert.deepEqual(rustTests('crates/cli/tests/common/mod.rs', '#[test]\nfn t() {}\n'), ['common::t']);
  assert.deepEqual(rustTests('crates/engine/build.rs', '#[test]\nfn t() {}\n'), []);
});

test('the changed files give their tests, and a removed file none', () => {
  const files = {
    'crates/engine/src/plan.rs': 'pub fn plan() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn plans() {}\n}\n',
    'crates/cli/tests/cli.rs': '#[test]\nfn continues_after_a_failed_test() {}\n',
    'crates/supercov-cli/tests/e2e_gates.rs': 'gates! {\n    python => "scripts/python-integration.mjs",\n}\n',
  };
  const read = (file) => {
    if (!(file in files)) throw new Error('gone');
    return files[file];
  };
  assert.deepEqual(
    testsInFiles([...Object.keys(files), 'crates/engine/src/gone.rs', 'docs/cli.md'], read),
    ['plan::tests::plans', 'continues_after_a_failed_test', 'python'],
  );
});

test('only parts with Swift integration tests ask for the pinned compiler', async () => {
  const { nextestFilter } = await import('../../scripts/ci-affected.mjs');
  const listing = {
    'rust-suites': {
      'supercov::swift': { 'binary-name': 'swift', kind: 'test', cwd: '/repo/crates/supercov-cli', testcases: { package_build: {}, skip: { ignored: true } } },
      'supercov-engine': { 'binary-name': 'supercov_engine', kind: 'lib', cwd: '/repo/crates/supercov-engine', testcases: { 'swift::tests::unit': {} } },
    },
  };
  const selection = { names: ['swift::tests::unit', 'skip'], changed: [] };
  assert.equal(nextestFilter(selection, listing, '/repo').swift, false);
  const timing = new Map([['package_build', 500], ['swift::tests::unit', 500]]);
  const parts = [1, 2].map((part) => nextestFilter(selection, listing, '/repo', { all: true, part, parts: 2, timing }));
  assert.equal(parts.filter((p) => p.swift).length, 1);
  for (const p of parts) assert.equal(p.swift, p.expression.includes('binary_id(supercov::swift)'));
});

test('tests are dealt into parts of about equal seconds, the same way in every job', async () => {
  const { deal, nextestFilter, partsFor } = await import('../../scripts/ci-affected.mjs');
  const items = [5, 1, 9, 3, 3, 7, 2].map((cost, index) => ({ key: `t${index}`, cost }));
  const piles = deal(items, 3);
  assert.deepEqual(piles.map((pile) => pile.reduce((sum, item) => sum + item.cost, 0)), [10, 10, 10]);
  assert.deepEqual(deal([...items].reverse(), 3), piles);
  // The first part starts with what it runs besides: the doctests.
  assert.equal(deal(items, 2, 30)[0].length, 0);
  assert.deepEqual(deal(items, 1, 30), [[...items].sort((a, b) => b.cost - a.cost || (a.key < b.key ? -1 : 1))]);

  const timing = new Map([['slow', 2000], ['mid', 1200], ['quick', 2]]);
  assert.equal(partsFor(['quick'], timing), 1);
  assert.equal(partsFor(Array.from({ length: 2000 }, (_, index) => `untimed_${index}`), timing), 10);

  const listing = {
    'rust-suites': {
      'supercov::cli': { 'binary-name': 'cli', kind: 'test', cwd: '/repo/crates/supercov-cli', testcases: { slow: {}, mid: {}, quick: {}, off: { ignored: true } } },
      'supercov-engine': { 'binary-name': 'supercov_engine', kind: 'lib', cwd: '/repo/crates/supercov-engine', testcases: { 'run::tests::unit': {} } },
    },
  };
  const selection = { names: ['slow', 'mid', 'quick'], changed: [] };
  const one = nextestFilter(selection, listing, '/repo', { timing });
  assert.deepEqual([one.picked, one.expression], [3, 'binary_id(supercov::cli)']);
  const parts = [1, 2].map((part) => nextestFilter(selection, listing, '/repo', { part, parts: 2, timing }));
  assert.deepEqual(parts.map((part) => part.picked).sort(), [1, 2]);
  assert.equal(parts.reduce((sum, part) => sum + part.picked, 0), 3);
  const every = [1, 2, 3].map((part) => nextestFilter({ names: [], changed: [] }, listing, '/repo', { part, parts: 3, all: true, timing }));
  assert.equal(every.reduce((sum, part) => sum + part.picked, 0), 4);
  assert.ok(every.some((part) => part.expression.includes('binary_id(supercov-engine)')));
});

test('only full-ci asks a pull request for a second run; ready asks for nothing', async () => {
  const { triage } = await import('../../scripts/ci-affected.mjs');
  const labelled = (name) => ({ action: 'labeled', label: { name }, pull_request: { title: 'x', head: { ref: 'x' }, labels: [{ name }] } });
  for (const workflow of ['ci', 'self-coverage', 'compatibility', 'react', 'next']) {
    assert.equal(triage('pull_request', labelled('ready'), ['crates/x.rs'], workflow).mode, 'skip');
    assert.deepEqual(triage('pull_request', labelled('full-ci'), ['crates/x.rs'], workflow).mode, 'full');
  }
});

test('a workflow file runs in full only the workflows that run by it', async () => {
  const { triage } = await import('../../scripts/ci-affected.mjs');
  const push = { action: 'synchronize', pull_request: { title: 'x', head: { ref: 'x' }, labels: [] } };
  const mode = (changed, workflow) => triage('pull_request', push, changed, workflow).mode;
  // Another workflow's file, or the seconds the jobs deal by, leaves every tier to the map.
  for (const workflow of ['ci', 'self-coverage', 'compatibility', 'react', 'next']) {
    assert.equal(mode(['.github/workflows/mutation-jvm.yml', 'crates/x.rs'], workflow), 'map');
    assert.equal(mode(['.github/gate-seconds.tsv'], workflow), 'map');
    // What every workflow runs by still runs everything.
    assert.equal(mode(['.github/actions/affected/action.yml'], workflow), 'full');
    assert.equal(mode(['scripts/ci-affected.mjs'], workflow), 'full');
  }
  assert.equal(mode(['.github/workflows/ci.yml'], 'ci'), 'full');
  assert.equal(mode(['.github/workflows/ci.yml'], 'self-coverage'), 'map');
  assert.equal(mode(['.github/workflows/self-coverage.yml'], 'self-coverage'), 'full');
  assert.equal(mode(['.github/workflows/self-coverage.yml'], 'compatibility'), 'map');
  // The slow tier calls the other four: its file runs them all.
  for (const workflow of ['self-coverage', 'compatibility', 'react', 'next']) assert.equal(mode(['.github/workflows/slow-tier.yml'], workflow), 'full');
  assert.equal(mode(['.github/workflows/slow-tier.yml'], 'ci'), 'map');
  // Asked for no workflow, any workflow file still runs everything.
  assert.equal(mode(['.github/workflows/mutation-jvm.yml']), 'full');
});

test('a push to main runs every test on every platform', async () => {
  const { triage } = await import('../../scripts/ci-affected.mjs');
  for (const workflow of ['ci', 'self-coverage', 'compatibility', 'react', 'next']) {
    const mode = triage('push', { ref: 'refs/heads/main' }, ['crates/x.rs'], workflow);
    assert.deepEqual([mode.platforms, mode.mode], ['all', 'full']);
  }
});

test('a map a few merges old misses no test: the files changed since its commit have their tests picked', async () => {
  const { unmapped } = await import('../../scripts/ci-affected.mjs');
  // The pull request changes one file; main gained a test file after the map was measured.
  const pull = ['crates/engine/src/plan.rs'];
  const sinceMap = ['crates/engine/src/plan.rs', 'crates/cli/tests/added_on_main.rs', 'docs/cli.md'];
  assert.deepEqual(unmapped(pull, sinceMap), ['crates/engine/src/plan.rs', 'crates/cli/tests/added_on_main.rs', 'docs/cli.md']);
  // With a map of the base itself, only the pull request's files.
  assert.deepEqual(unmapped(pull, []), pull);
  const files = {
    'crates/engine/src/plan.rs': 'pub fn plan() {}\n',
    'crates/cli/tests/added_on_main.rs': '#[test]\nfn written_after_the_map() {}\n',
    'docs/cli.md': '# CLI\n',
  };
  const read = (file) => files[file];
  // The map cannot name the test written on main after it; its file does.
  assert.deepEqual(testsInFiles(pull, read), []);
  assert.deepEqual(testsInFiles(unmapped(pull, sinceMap), read), ['written_after_the_map']);
});

test("a push to main reusing its pull request's pass in full skips every fast-tier job", async () => {
  const { triage, plan } = await import('../../scripts/ci-affected.mjs');
  const release = { title: 'Release 4.30.3', head: { ref: 'release/4.30.3' }, labels: [] };
  const mode = triage('push', { ref: 'refs/heads/main' }, ['Cargo.toml'], 'ci', '44cc49b6f0e1d2c3');
  assert.deepEqual([mode.mode, mode.reused, mode.platforms], ['reused', '44cc49b6f0e1d2c3', 'linux']);
  assert.match(mode.reason, /head 44cc49b6f0e1, which passed in full/u);
  // Without a head to reuse it runs in full, as a release does; a pull request event is never reused.
  assert.equal(triage('push', { ref: 'refs/heads/main' }, ['Cargo.toml'], 'ci', '').mode, 'full');
  assert.equal(triage('pull_request', { action: 'synchronize', pull_request: release }, ['Cargo.toml'], 'ci', 'abc').mode, 'full');
  const { jobs } = plan('ci', {}, mode, ['Cargo.toml']);
  assert.ok(Object.keys(jobs).length > 5);
  for (const [name, job] of Object.entries(jobs)) {
    assert.deepEqual([job.run, job.mode], [false, 'skip'], name);
    assert.match(job.why, /passed in full/u, name);
  }
});

test('full and affected Self Coverage divide the tests among only the slices they start', () => {
  const full = plan('self-coverage', undefined, { platforms: 'all', mode: 'full', reason: 'main' }, []).jobs.measure;
  const affected = (names) => plan('self-coverage', {
    json: { summary: { tests: 5000 } }, names, files: [],
  }, { platforms: 'linux', mode: 'map' }, []);
  const names = Array.from({ length: 5000 }, (_, i) => `synthetic_test_${i}`);
  const { jobs: { measure }, selection } = affected(names);
  assert.equal(full.mode, 'full');
  assert.equal(measure.mode, 'partial');
  for (const job of [full, measure]) {
    assert.equal(job.slices, 12);
    assert.deepEqual(job.matrix.slice, Array.from({ length: job.slices }, (_, i) => i));
  }
  const picked = measure.matrix.slice.flatMap((i) => sliceTests(selection, i, measure.slices));
  assert.deepEqual(picked.sort(), [...names].sort());
  const small = affected(names.slice(0, 2)).jobs.measure;
  assert.equal(small.slices, 1);
  assert.deepEqual(small.matrix.slice, [0]);
  assert.equal(affected([]).jobs.measure.run, false);
});
