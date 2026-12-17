// Reproduce a release between the test jobs and a bare "supercov merge".
// The two published Linux binaries are pinned by integrity in package-lock.json.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const candidate = resolve(process.argv[2]);
const published = (writer) => join(import.meta.dirname, 'node_modules', writer, 'bin', 'supercov');
const older = published('writer-522');
const newer = published('writer-523');
const root = mkdtempSync(join(tmpdir(), 'supercov-merge-'));
const project = join(root, 'suite');
const runs = join(project, '.supercov', 'runs');

function run(binary, args, expected = 0) {
  const { status, stdout, stderr } = spawnSync(binary, args, { cwd: project, encoding: 'utf8' });
  assert.equal(status, expected, [binary, ...args].join(' ') + '\n' + stdout + stderr);
  return stdout + stderr;
}
function measure(binary, ...filters) {
  run(binary, ['--', 'cargo', 'test', '--lib', '--', ...filters]);
  const ids = readdirSync(runs);
  assert.equal(ids.length, 1);
  // Shards start with empty stores, as they do on separate machines.
  renameSync(join(runs, ids[0]), join(root, ids[0]));
  return ids[0];
}
function restore(id) {
  renameSync(join(root, id), join(runs, id));
}
function metadata(id) {
  return JSON.parse(readFileSync(join(runs, id, 'run.json'), 'utf8'));
}
function query(id, ...args) {
  const result = spawnSync(candidate, ['runs', id, ...args, '--json'], { cwd: project, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout).data;
}

try {
  mkdirSync(join(project, 'src'), { recursive: true });
  writeFileSync(join(project, 'Cargo.toml'), '[package]\nname="parts"\nversion="0.1.0"\nedition="2021"\n');
  writeFileSync(join(project, 'src/lib.rs'), `pub fn choose(a: bool, b: bool) -> u32 {
    if a && b {
        11
    } else {
        22
    }
}
#[test]
fn positive() { assert_eq!(choose(true, true), 11); }
#[test]
fn negative() {
    assert_eq!(choose(false, true), 22);
    assert_eq!(choose(true, false), 22);
}
`);
  run('git', ['init', '-q']);
  run('cargo', ['generate-lockfile', '--offline']);
  const whole = measure(older);
  const a = measure(older, '--exact', 'positive');
  const b = measure(older, '--exact', 'negative');
  const other = measure(newer, '--exact', 'negative');
  restore(a);
  restore(other);
  assert.equal(metadata(a).recordedBy, '5.2.2');
  assert.equal(metadata(other).recordedBy, '5.2.3');
  for (const args of [['merge'], ['merge', a, other]]) {
    const refused = run(candidate, args, 2);
    for (const term of ['5.2.2', '5.2.3', 'incompatible instrumenter']) assert.ok(refused.includes(term), refused);
    assert.deepEqual(readdirSync(runs).sort(), [a, other].sort());
  }
  renameSync(join(runs, other), join(root, other));
  restore(b);
  // This is the original failure. It must not be a fixture that already passed.
  assert.match(run(newer, ['merge'], 2), /nothing to merge/);
  const result = run(candidate, ['merge']);
  const merged = result.match(/merged run (run_[0-9a-f]+)/)?.[1];
  assert.ok(merged, result);
  assert.deepEqual(metadata(merged).parents.sort(), [a, b].sort());
  assert.equal(metadata(merged).integrity.fingerprint.instrumenter, metadata(a).integrity.fingerprint.instrumenter);
  restore(whole);
  const expected = query(whole).coverage;
  assert.ok(expected.lines.total > 0 && expected.branches.total > 0 && expected.conditions > 0);
  assert.deepEqual(query(merged).coverage, expected);
  for (const [line, test] of [[3, 'positive'], [5, 'negative']]) {
    const owners = (id) => query(id, 'line', 'src/lib.rs:' + line).tests.map((entry) => entry.name);
    const recorded = owners(whole);
    assert.deepEqual(recorded, [`src/lib.rs::${test}`]);
    assert.deepEqual(owners(merged), recorded);
  }
  console.log('5.2.2 shards match the whole Rust suite, including per-test attribution. Incompatible 5.2.3 shard refused.', expected);
} finally {
  rmSync(root, { recursive: true, force: true });
}
