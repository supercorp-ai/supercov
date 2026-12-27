// A command that builds its TypeScript with `tsc` before its tests, or checks
// it with `tsc --noEmit`, prints and ends as it does without Supercov, and the
// build it makes is measured. With real releases of TypeScript: the oldest keep
// all of their code on one object, and from 7 on `tsc` starts a native program.
//
// Before this:
//   - a type error in a file Supercov measures went unseen, and the tests ran
//     where the command alone stops: the copy says `@ts-nocheck`;
//   - JavaScript checked by its JSDoc types (`checkJs`) had errors it has not:
//     the types of a parameter are lost in the copy;
//   - a declaration could name a type otherwise than the author's file does;
//   - a test that asks TypeScript itself for the sources' errors was given none.
//
// A build of the authors' files keeps notes that say nothing of the copy its
// output is in. They must not reach the project, whose next build would find
// nothing to do and write no output.
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { installFixture } from './install-fixture.mjs';

const repository = resolve(import.meta.dirname, '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`);
const temporary = mkdtempSync(resolve(tmpdir(), 'supercov-typescript-builds-'));
const project = resolve(temporary, 'project');
const VERSIONS = ['4.7.4', '5.4.5', '5.9.3', '6.0.3', '7.1.2'];

const write = (file, text) => {
  mkdirSync(dirname(resolve(project, file)), { recursive: true });
  writeFileSync(resolve(project, file), text);
};
const read = (file) => readFileSync(resolve(project, file), 'utf8');
const remove = (file) => rmSync(resolve(project, file), { recursive: true, force: true });
const options = (more) => JSON.stringify({
  compilerOptions: { target: 'es2020', module: 'commonjs', strict: true, types: [], skipLibCheck: true, ...more },
});

const RIGHT = [
  'export interface Order { sum: number; coupon?: string }',
  'export const enum Rate { None = 0, Half = 50 }',
  'export function fee(order: Order | null, limit = 100) {',
  '  const free = order !== null && order.sum > limit;',
  '  return free ? { rate: Rate.None, order } : { rate: Rate.Half, order };',
  '}',
  '',
].join('\n');
// Of a type another file gives, in a condition's narrowing: a probe around the
// condition would leave TypeScript with `Order | null`.
const WRONG = RIGHT.replace('  return free', '  const sum: string = order !== null && order.sum ? order.sum : "";\n  return free && sum');

try {
  write('package.json', JSON.stringify({ name: 'typescript-builds', private: true }));
  write('.gitignore', 'node_modules\n.supercov\ndist\n*.tsbuildinfo\n');
  write('src/fee.ts', RIGHT);
  write('src/total.ts', [
    'import { fee, Rate, type Order } from "./fee";',
    'export const total = (order: Order) => order.sum + (fee(order).rate === Rate.None ? 0 : 5);',
    'export const shown = (order: Order) => fee(order).order?.coupon ?? "none";',
    '',
  ].join('\n'));
  write('test/fee.test.js', [
    'const { test } = require("node:test");',
    'const { equal } = require("node:assert/strict");',
    'const { shown, total } = require("../dist/total.js");',
    'test("small orders pay", () => equal(total({ sum: 10 }), 15));',
    'test("big orders ship free", () => equal(total({ sum: 150 }), 150));',
    'test("no coupon", () => equal(shown({ sum: 1 }), "none"));',
    '',
  ].join('\n'));
  write('test/types.test.js', [
    'const { test } = require("node:test");',
    'const { equal } = require("node:assert/strict");',
    'const ts = require("typescript");',
    'test("the sources have no type errors", () => {',
    '  const { config } = ts.readConfigFile("tsconfig.json", ts.sys.readFile);',
    '  const { fileNames, options } = ts.parseJsonConfigFileContent(config, ts.sys, ".");',
    '  const errors = ts.getPreEmitDiagnostics(ts.createProgram(fileNames, options));',
    '  console.log(ts.formatDiagnostics(errors, { getCanonicalFileName: (name) => name, getCurrentDirectory: () => process.cwd(), getNewLine: () => "\\n" }));',
    '  equal(errors.length, 0);',
    '});',
    '',
  ].join('\n'));
  write('tsconfig.json', options({ outDir: 'dist', rootDir: 'src', declaration: true, sourceMap: true }).replace(/\}$/u, ', "include": ["src"] }'));
  write('tsconfig.kept.json', '{ "extends": "./tsconfig.json", "compilerOptions": { "composite": true } }');
  // Its notes beside what it says of: cleaned up with that, or not.
  write('tsconfig.inside.json', '{ "extends": "./tsconfig.json", "compilerOptions": { "composite": true, "tsBuildInfoFile": "dist/notes.tsbuildinfo" } }');
  // What makes a source before it is built.
  write('right.txt', RIGHT);
  write('make.js', 'require("node:fs").copyFileSync("right.txt", "src/fee.ts");\n');
  write('clean.js', 'for (const path of process.argv.slice(2)) require("node:fs").rmSync(path, { recursive: true, force: true });\n');
  // What someone writes in the project while the command runs in its copy.
  write('src/late.test.ts', 'export const late: number = 1;\n');
  write('late.js', 'require("node:fs").writeFileSync(`${process.env.SUPERCOV_SOURCE_PROJECT_ROOT}/src/late.test.ts`, "export const late: string = 1;\\n");\n');
  write('tsconfig.types.json', '{ "extends": "./tsconfig.json", "compilerOptions": { "noEmit": true, "declaration": false, "incremental": true } }');
  // What a parameter is, and that it may be left out, its JSDoc says.
  write('lib/half.js', '/** @param {number | null} [n] */\nexports.half = (n) => n && n > 1 ? n / 2 : 0;\n');
  write('tsconfig.js.json', options({ outDir: 'dist', rootDir: 'lib', allowJs: true, checkJs: true, declaration: true }).replace(/\}$/u, ', "include": ["lib"] }'));
  installFixture(project, VERSIONS.map((version) => `typescript-${version}@npm:typescript@${version}`));
  for (const args of [['init', '-q'], ['add', '-A'], ['-c', 'user.name=T', '-c', 'user.email=t@example.com', 'commit', '-q', '-m', 'a']])
    assert.equal(spawnSync('git', args, { cwd: project }).status, 0);

  // `tsc` finds itself in a package of its name, as every project has it.
  const compiler = (version) => {
    remove('node_modules/typescript');
    spawnSync(process.execPath, ['-e', `require("node:fs").cpSync("node_modules/typescript-${version}", "node_modules/typescript", { recursive: true })`], { cwd: project });
    return 'node_modules/typescript/bin/tsc';
  };
  const TESTS = ['--test', 'test/fee.test.js'];
  // What the command says of itself, and how it ends.
  const run = (command, supercov) => {
    const text = command.map((words) => ['node', ...words].join(' ')).join(' && ');
    const [program, args] = supercov
      ? [binary, ['--', 'npm', 'run', '--silent', 'given']]
      : [process.platform === 'win32' ? 'npm.cmd' : 'npm', ['run', '--silent', 'given']];
    write('package.json', JSON.stringify({ name: 'typescript-builds', private: true, scripts: { given: text } }));
    const result = spawnSync(program, args, {
      cwd: project,
      encoding: 'utf8',
      shell: process.platform === 'win32' && !supercov,
      env: { ...process.env, NO_COLOR: '1', FORCE_COLOR: '0', SUPERCOV_KEEP_WORKSPACE: '1' },
    });
    const all = `${result.stdout}${result.stderr}`;
    return {
      status: result.status,
      errors: all.split('\n').filter((line) => /error TS\d+/u.test(line)).map((line) => line.trim()),
      tests: /^\S+ tests (\d+)$/mu.exec(all)?.[1] ?? '0',
      all,
    };
  };
  const same = (name, command) => {
    const plain = run(command, false);
    // An older TypeScript writes nothing of a `--build` that has an error.
    const declared = plain.status === 0 && existsSync(resolve(project, 'dist'))
      ? readdirSync(resolve(project, 'dist')).filter((file) => file.endsWith('.d.ts')).map((file) => [file, read(`dist/${file}`)])
      : [];
    const notes = () => readdirSync(project).filter((file) => file.endsWith('.tsbuildinfo')).map((file) => [file, read(file)]);
    const kept = notes();
    const measured = run(command, true);
    assert.deepEqual([measured.status, measured.errors, measured.tests], [plain.status, plain.errors, plain.tests], `${name}\n--- without Supercov\n${plain.all}\n--- with it\n${measured.all}`);
    assert.deepEqual(notes(), kept, `${name}: the notes of the project's own build`);
    const copy = resolve(project, '.supercov/workspaces/workspace/project');
    for (const [file, text] of declared)
      assert.equal(readFileSync(resolve(copy, 'dist', file), 'utf8'), text, `${name}: ${file}`);
    return { plain, measured };
  };

  for (const version of VERSIONS) {
    const tsc = compiler(version);
    const clean = () => ['dist', 'tsconfig.kept.tsbuildinfo', 'tsconfig.types.tsbuildinfo'].forEach(remove);
    const covered = () => {
      const { stdout } = spawnSync(binary, ['runs', 'latest', 'file', 'src/fee.ts'], { cwd: project, encoding: 'utf8' });
      assert.match(stdout, /Lines not executed\s+0\b/u, `${version}: src/fee.ts is measured\n${stdout}`);
    };

    // A build, and what its files say of each other.
    clean();
    const built = same(`${version}: a build`, [[tsc, '-p', '.'], TESTS]);
    assert.deepEqual([built.plain.status, built.plain.tests], [0, '3'], built.plain.all);
    covered();
    // One that has notes: of the project's build, and then of the copy's.
    clean();
    for (const time of ['first', 'second'])
      assert.equal(same(`${version}: --build, the ${time} time`, [[tsc, '-b', 'tsconfig.kept.json'], TESTS]).plain.tests, '3');
    covered();
    clean();
    assert.deepEqual((({ status, tests }) => [status, tests])(run([[tsc, '-b', 'tsconfig.kept.json'], TESTS], true)), [0, '3']);
    assert.ok(!existsSync(resolve(project, 'tsconfig.kept.tsbuildinfo')), `${version}: the copy's notes in the project`);
    // One built again in a command, after the last output was removed: with
    // the notes on it everything is written again, and without them nothing.
    for (const [removed, tests] of [[[], '3'], [['dist', 'tsconfig.kept.tsbuildinfo'], '3'], [['dist'], undefined]]) {
      clean();
      const cleaned = removed.length ? [['clean.js', ...removed]] : [];
      const { plain } = same(`${version}: --build after removing ${removed.join(' and ') || 'nothing'}`, [[tsc, '-b', 'tsconfig.kept.json'], ...cleaned, [tsc, '-b', 'tsconfig.kept.json'], TESTS]);
      if (tests)
        assert.equal(plain.tests, tests, plain.all);
    }
    clean();
    assert.equal(same(`${version}: notes in the output`, [[tsc, '-b', 'tsconfig.inside.json'], ['clean.js', 'dist'], [tsc, '-b', 'tsconfig.inside.json'], TESTS]).plain.tests, '3');
    // JavaScript whose types are its comments'.
    clean();
    assert.equal(same(`${version}: checkJs`, [[tsc, '-p', 'tsconfig.js.json']]).plain.status, 0);

    // An error stops each before a test runs, and no longer does once mended.
    for (const [name, command] of [
      ['a build', [tsc, '-p', '.']],
      ['--noEmitOnError', [tsc, '-p', '.', '--noEmitOnError']],
      ['--build', [tsc, '-b', 'tsconfig.kept.json']],
      ['a check', [tsc, '-p', 'tsconfig.types.json']],
      ['--noEmit', [tsc, '-p', '.', '--noEmit']],
    ]) {
      clean();
      write('src/fee.ts', WRONG);
      const { plain } = same(`${version}: an error in ${name}`, [command, TESTS]);
      assert.ok(plain.status !== 0 && plain.errors.length === 1 && plain.tests === '0', plain.all);
      write('src/fee.ts', RIGHT);
      clean();
      assert.equal(same(`${version}: ${name}, mended`, [command]).plain.status, 0);
    }
    // A test that asks for the errors itself, of a TypeScript it can ask.
    for (const [text, errors] of version.startsWith('7') ? [] : [[WRONG, 1], [RIGHT, 0]]) {
      write('src/fee.ts', text);
      const { plain } = same(`${version}: a test of the types`, [['--test', 'test/types.test.js']]);
      assert.deepEqual([plain.status, plain.errors.length, plain.tests], [errors, errors, '1'], plain.all);
    }
    // A source that the command makes first is built as it is then.
    for (const supercov of [false, true]) {
      clean();
      write('src/fee.ts', WRONG);
      const made = run([['make.js'], [tsc, '-p', '.'], TESTS], supercov);
      assert.deepEqual([made.status, made.errors, made.tests], [0, [], '3'], made.all);
      write('src/fee.ts', RIGHT);
    }
    // A check's notes are kept for the next run's, apart from the project's.
    clean();
    run([[tsc, '-p', 'tsconfig.types.json']], true);
    const kept = version.startsWith('7') ? 'types/project' : 'workspace';
    assert.ok(existsSync(resolve(project, `.supercov/cache/typescript/${kept}/tsconfig.types.tsbuildinfo`)), `${version}: a check's notes`);
    assert.ok(!existsSync(resolve(project, 'tsconfig.types.tsbuildinfo')), `${version}: a check's notes in the project`);
    // They are from before what was written while that run went, whenever it
    // wrote them: the next one looks at it.
    remove('.supercov/cache/typescript');
    assert.equal(run([['late.js'], [tsc, '-b', 'tsconfig.types.json']], true).status, 0);
    const { plain } = same(`${version}: an error from while the last run went`, [[tsc, '-b', 'tsconfig.types.json']]);
    assert.ok(plain.status !== 0 && plain.errors.length === 1, plain.all);
    write('src/late.test.ts', 'export const late: number = 1;\n');
  }
  console.log(`[typescript-builds] TypeScript ${VERSIONS.join(', ')}: builds and checks end as without Supercov, and what they build is measured`);
  rmSync(temporary, { recursive: true, force: true });
} catch (error) {
  console.error(`[typescript-builds] retained ${project}`);
  throw error;
}
