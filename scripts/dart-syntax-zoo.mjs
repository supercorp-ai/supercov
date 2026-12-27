// Every construct the Dart instrumenter rewrites, measured end to end.
//
//   node scripts/dart-syntax-zoo.mjs
//
// tests/fixtures/dart-syntax-zoo is a small library and a program that drives
// each of its constructs both ways: branches and loops without braces, labels,
// `switch` as a statement and as a value, patterns and guards, values with a
// fallback, chains with `?.`, cascades, every way out of a `try`, generators
// and streams, constructors, extension types, what Dart works out of a
// variable's type once it was looked at, and a file of a Dart without
// patterns. It prints what each call gives, which has to be the same with
// Supercov as without it, and each file is read back for what it showed: a
// construct measured wrongly reads as uncovered here.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync, readdirSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${windows ? '.exe' : ''}`);
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-dart-syntax-zoo-'));
const root = resolve(temporary, 'zoo');

const run = (command, args, shell = windows) => {
  const ran = spawnSync(command, args, { cwd: root, encoding: 'utf8', shell, env: { ...process.env, NO_COLOR: '1', CI: '1' }, maxBuffer: 1 << 26 });
  assert.equal(ran.error, undefined, `${command} did not start: ${ran.error}`);
  return ran;
};
const supercov = (...args) => run(binary, args, false);

// What no probe can stand in, and is said to be so.
const LIMITATIONS = { 'lib/limits.dart': 2 };
// Constants alone, which are there before anything runs.
const SILENT = ['lib/src/none.dart', 'lib/src/some.dart'];

try {
  cpSync(resolve(repository, 'tests/fixtures/dart-syntax-zoo'), root, { recursive: true });
  run('git', ['init', '-q'], false);
  const resolved = run('dart', ['pub', 'get']);
  assert.equal(resolved.status, 0, `dart-syntax-zoo needs Dart 3.13 or newer on PATH\n${resolved.stdout}${resolved.stderr}`);
  const command = ['dart', 'run', '--enable-asserts', 'tool/zoo.dart'];
  const plain = run(command[0], command.slice(1));
  assert.equal(plain.status, 0, `${plain.stdout}${plain.stderr}`);
  const measured = supercov('--', ...command);
  assert.equal(measured.status, 0, `${measured.stdout}${measured.stderr}`);
  const said = measured.stdout.slice(0, measured.stdout.indexOf('[coverage]'));
  assert.equal(said.trimEnd(), plain.stdout.trimEnd());

  const listed = JSON.parse(supercov('runs', 'latest', 'files', '--json', '--limit', '100').stdout).data.files;
  const report = listed.map(({ file, covered, totals, measurementLimitations }) => `${file}: lines ${covered.lines}/${totals.lines} branches ${covered.branches}/${totals.branches} MC/DC ${covered.mcdcConditions}/${totals.mcdcConditions} limits ${measurementLimitations}`).join('\n');
  if (process.env.ZOO_REPORT) console.log(report);
  // Each construct was driven both ways, so nothing is left uncovered.
  const failures = [];
  const sources = readdirSync(resolve(root, 'lib'), { recursive: true }).map((file) => `lib/${file.replaceAll('\\', '/')}`);
  for (const file of sources.filter((file) => file.endsWith('.dart') && !SILENT.includes(file))) {
    const entry = listed.find((entry) => entry.file === file);
    assert.ok(entry, `${file} was not measured\n${report}`);
    const limitations = LIMITATIONS[file] ?? 0;
    if (entry.measurementLimitations !== limitations) failures.push(`${file}: ${entry.measurementLimitations} limitations, not ${limitations}`);
    const short = ['lines', 'branches', 'mcdcConditions'].filter((metric) => entry.covered[metric] !== entry.totals[metric]);
    if (short.length > 0 && limitations === 0) failures.push(`${file}: ${short.join(', ')}\n${supercov('runs', 'latest', 'file', file).stdout}`);
  }
  assert.deepEqual(failures, [], `${report}\n${failures.join('\n')}`);
  console.log('[dart-syntax-zoo] every construct the Dart instrumenter rewrites does what it did, and reads as its program drove it');
} finally {
  if (process.env.KEEP) console.log(root);
  else rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 20 });
}
