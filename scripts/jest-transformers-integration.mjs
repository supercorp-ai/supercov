// Jest under Supercov runs each of a project's transformers behind Supercov's
// (runtime/javascript/jestTransform.cjs), which hands it the instrumented copy
// with its line ends mapped. That must be invisible to the project: each
// setup below runs without Supercov and under it: the tests' outcomes and the
// type errors reported must be the same, and Jest's coverage summary per file the same but for the known
// differences pinned in `differences`.
//
//   babel        babel-jest with the project's own babel config
//   ts-jest      TypeScript compiled by ts-jest
//   preset       `preset: 'ts-jest'` and nothing else, ts-jest's usual setup
//   types        type errors, which ts-jest fails a suite for: one in a source
//                file whose cause is the type another file gives, one in a
//                test file, beside a suite with none
//   own-preset   the project's own preset: its transform beside one of the
//                project's, its reporter and its coverageThreshold
//   projects     `projects`: folders by a pattern, each with its own
//                configuration and one with a preset, and two inline projects
//                that run the same file
//   swc          @swc/jest
//   custom       the project's own transformer, which returns code without a
//                map and keys its cache by its own option, in a CommonJS
//                project
//   ignore       transformIgnorePatterns letting one package in node_modules
//                through the transform and keeping another out
//   esm          native ESM TypeScript (ts-jest's ESM preset,
//                extensionsToTreatAsEsm) under --experimental-vm-modules
//
// Each setup also runs with one cache directory shared by every run, plain
// and Supercov's alternately: a result cached by one must not be served to
// the other.
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { babelCore, installFixture } from './install-fixture.mjs';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${windows ? '.exe' : ''}`);
const temporary = mkdtempSync(resolve(tmpdir(), 'supercov-jest-transformers-'));
const dependencies = resolve(temporary, 'dependencies');

function write(root, path, text) {
  mkdirSync(resolve(root, path, '..'), { recursive: true });
  writeFileSync(resolve(root, path), text);
}

// The code under test: branches and statements that end at their line's end,
// a function no test calls, in each setup's own syntax.
const javascript = `function grade(score) {
  if (score > 90) return 'a';
  const passed = score >= 50;
  return passed ? 'pass' : 'fail';
}
function unused(x) {
  return x && x.length;
}
module.exports = { grade, unused };
`;
const typescript = `export function grade(score: number): string {
  if (score > 90) return 'a';
  const passed: boolean = score >= 50;
  return passed ? 'pass' : 'fail';
}
export function unused(x?: string): number | undefined {
  return x && x.length;
}
`;
const tests = (from) => `${from}
test('a', () => { expect(grade(95)).toBe('a'); });
test('pass', () => { expect(grade(60)).toBe('pass'); });
test('fails as written', () => { expect(grade(10)).toBe('pass'); });
`;

const setups = {
  babel: {
    files: {
      'babel.config.js': "module.exports = { plugins: ['@babel/plugin-transform-modules-commonjs', './rename.js'] };\n",
      // The project's own plugin: renames `passed` to `ok`, so a run that
      // skipped the project's babel config would show.
      'rename.js': "module.exports = () => ({ visitor: { Identifier(path) { if (path.node.name === 'passed') path.node.name = 'ok'; } } });\n",
      'src/grade.js': javascript.replace('module.exports = { grade, unused };', 'export { grade, unused };'),
      'test/grade.test.js': tests("import { grade } from '../src/grade.js';"),
    },
    config: { testEnvironment: 'node' },
  },
  'ts-jest': {
    files: {
      'tsconfig.json': JSON.stringify({ compilerOptions: { target: 'es2019', module: 'commonjs', strict: true, esModuleInterop: true } }),
      'src/grade.ts': typescript,
      'test/grade.test.ts': tests("import { grade } from '../src/grade';"),
    },
    config: { testEnvironment: 'node', transform: { '^.+\\.ts$': ['ts-jest', { diagnostics: false }] } },
  },
  preset: {
    files: {
      'tsconfig.json': JSON.stringify({ compilerOptions: { target: 'es2019', module: 'commonjs', strict: true, esModuleInterop: true, types: [] } }),
      // ts-jest checks types here, so the types are right.
      'src/grade.ts': typescript.replace('number | undefined {', "number | '' | undefined {"),
      'test/grade.test.ts': tests("declare const test: any, expect: any;\nimport { grade } from '../src/grade';"),
    },
    config: { preset: 'ts-jest' },
  },
  types: {
    files: {
      'tsconfig.json': JSON.stringify({ compilerOptions: { target: 'es2019', module: 'commonjs', strict: true, esModuleInterop: true, types: [] } }),
      'src/grade.ts': typescript.replace('number | undefined {', "number | '' | undefined {"),
      'src/rate.ts': `import { unused } from './grade';
export function rate(name: string): number {
  const length = unused(name);
  return length || 0;
}
export function length(name: string): number {
  return name ? unused(name) : 0;
}
`,
      'test/grade.test.ts': tests("declare const test: any, expect: any;\nimport { grade } from '../src/grade';"),
      'test/rate.test.ts': `declare const test: any, expect: any;
import { rate } from '../src/rate';
test('rate', () => { expect(rate('ab')).toBe(2); });
`,
      'test/wrong.test.ts': `declare const test: any, expect: any;
import { grade } from '../src/grade';
test('wrong', () => { const score: number = grade(95); expect(score).toBe('a'); });
`,
    },
    config: { preset: 'ts-jest' },
    typeErrors: 2,
  },
  'own-preset': {
    files: {
      'tsconfig.json': JSON.stringify({ compilerOptions: { target: 'es2019', module: 'commonjs', strict: true, esModuleInterop: true } }),
      'preset/jest-preset.js': `module.exports = {
  transform: { '^.+\\\\.ts$': ['ts-jest', { diagnostics: false }], '\\\\.txt$': '<rootDir>/missing.js' },
  reporters: ['default', '<rootDir>/preset/reporter.js'],
  coverageThreshold: { global: { lines: 100 } },
};
`,
      'preset/reporter.js': "module.exports = class { onRunComplete() { console.error('the preset reporter ran'); } };\n",
      // The project's own for a pattern its preset has too.
      'text.js': "module.exports = { process: (text) => ({ code: 'module.exports = ' + JSON.stringify(text.trim()) + ';' }) };\n",
      'test/note.txt': 'noted\n',
      'src/grade.ts': typescript,
      'test/grade.test.ts': `${tests("import { grade } from '../src/grade';")}
test('note', () => { expect(require('./note.txt')).toBe('noted'); });
`,
    },
    config: { preset: './preset/jest-preset.js', testEnvironment: 'node', transform: { '\\.txt$': '<rootDir>/text.js' } },
    prints: 'the preset reporter ran',
    // A preset's threshold is left unchecked, as a project's is.
    skipsThreshold: true,
  },
  projects: {
    files: {
      'package.json': JSON.stringify({ name: 'projects-setup', private: true, workspaces: ['packages/*', 'twice'] }),
      ...Object.fromEntries(['packages/plain', 'packages/typed', 'twice']
        .map((folder) => [`${folder}/package.json`, JSON.stringify({ name: folder.split('/').at(-1), private: true })])),
      'packages/plain/jest.config.js': "module.exports = { displayName: 'plain', testEnvironment: 'node' };\n",
      'packages/plain/src/grade.js': javascript,
      'packages/plain/test/grade.test.js': tests("const { grade } = require('../src/grade.js');"),
      'packages/typed/jest.config.json': JSON.stringify({ preset: 'ts-jest', testEnvironment: 'node' }),
      'packages/typed/tsconfig.json': JSON.stringify({ compilerOptions: { target: 'es2019', module: 'commonjs', strict: true, esModuleInterop: true, types: [] } }),
      'packages/typed/src/grade.ts': typescript.replace('number | undefined {', "number | '' | undefined {"),
      'packages/typed/test/grade.test.ts': tests("declare const test: any, expect: any;\nimport { grade } from '../src/grade';"),
      'twice/src/grade.js': javascript,
      'twice/test/grade.test.js': tests("const { grade } = require('../src/grade.js');"),
    },
    config: {
      projects: [
        '<rootDir>/packages/*',
        { displayName: 'unit', rootDir: '<rootDir>/twice', testEnvironment: 'node' },
        { displayName: 'integration', rootDir: '<rootDir>/twice', testEnvironment: 'node' },
      ],
    },
    // Each project's tests are its own, named by it (the second folder's
    // names none: by its place), and its mutants run in it.
    projects: { plain: 3, 'project 2': 3, unit: 3, integration: 3 },
  },
  swc: {
    files: {
      'src/grade.ts': typescript,
      'test/grade.test.ts': tests("import { grade } from '../src/grade';"),
    },
    config: {
      testEnvironment: 'node',
      transform: { '^.+\\.(t|j)s$': ['@swc/jest', { jsc: { parser: { syntax: 'typescript' } }, module: { type: 'commonjs' } }] },
    },
  },
  custom: {
    files: {
      // The project's own transformer, for a CommonJS project: marks the code
      // it is given, returns it with no map, and keys its cache by its option.
      'transform.js': `module.exports = {
  getCacheKey: (source, path, options) => require('crypto').createHash('sha1')
    .update(source).update(path).update(JSON.stringify(options.transformerConfig)).digest('hex'),
  process: (source, path, options) => ({ code: source + '\\n// ' + options.transformerConfig.mark + '\\n' }),
};
`,
      'src/grade.js': javascript,
      'test/grade.test.js': tests("const { grade } = require('../src/grade.js');"),
    },
    config: { testEnvironment: 'node', transform: { '\\.js$': ['<rootDir>/transform.js', { mark: 'custom' }] } },
  },
  ignore: {
    files: {
      'babel.config.js': "module.exports = { plugins: ['@babel/plugin-transform-modules-commonjs'] };\n",
      // An ESM package only the transform makes loadable, and a CommonJS one
      // the default ignore keeps out of it.
      'node_modules/esm-only/package.json': JSON.stringify({ name: 'esm-only', main: 'index.js' }),
      'node_modules/esm-only/index.js': 'export const twice = (n) => n * 2;\n',
      'node_modules/plain-cjs/package.json': JSON.stringify({ name: 'plain-cjs', main: 'index.js' }),
      'node_modules/plain-cjs/index.js': 'module.exports = { half: (n) => n / 2 };\n',
      'src/grade.js': javascript.replace('module.exports = { grade, unused };', 'export { grade, unused };'),
      'test/grade.test.js': `${tests("import { grade } from '../src/grade.js';")}
import { twice } from 'esm-only';
import { half } from 'plain-cjs';
test('packages', () => { expect(twice(half(4))).toBe(4); });
`,
    },
    config: { testEnvironment: 'node', transformIgnorePatterns: ['/node_modules/(?!esm-only/)'] },
  },
  esm: {
    files: {
      'package.json': JSON.stringify({ name: 'esm-setup', private: true, type: 'module' }),
      'tsconfig.json': JSON.stringify({ compilerOptions: { target: 'es2022', module: 'esnext', moduleResolution: 'bundler', strict: true } }),
      'src/grade.ts': typescript,
      'test/grade.test.ts': tests("import { grade } from '../src/grade';"),
    },
    config: {
      testEnvironment: 'node',
      extensionsToTreatAsEsm: ['.ts'],
      transform: { '^.+\\.ts$': ['ts-jest', { useESM: true, diagnostics: false }] },
    },
    nodeOptions: '--experimental-vm-modules',
  },
};

// What Jest's coverage still reports differently under Supercov, per setup:
// counts added to plain's (total, covered). Each is a known gap, pinned so a
// change shows either way; a fix removes its line.
//   - An `if` without `else` loses its empty "else" location where Jest
//     instruments a transformer's output itself (one with no
//     `canInstrument`): istanbul's remap drops a location it cannot map, and
//     only a file with a source map is remapped (plain projects here have
//     none, the copy has one). babel-jest instruments the author's file too
//     and reads as plain.
//   - @swc/jest's own map has no positions where nodes end; through the
//     copy's it reads one line and one statement fewer.
const differences = {
  swc: { lines: [-1, 0], statements: [-1, 0] },
  custom: { branches: [-1, -1] },
};

// Plain's coverage with a setup's known differences applied, as totals and
// covered counts (percentages follow from them).
function expectedUnderSupercov(name, coverage) {
  return Object.fromEntries(Object.entries(coverage).map(([file, counts]) => [file, Object.fromEntries(
    Object.entries(counts).map(([metric, { total, covered }]) => {
      const [moreTotal, moreCovered] = differences[name]?.[metric] ?? [0, 0];
      return [metric, { total: total + moreTotal, covered: covered + moreCovered }];
    }),
  )]));
}

// Totals and covered counts of a summary.
function counts(coverage) {
  return Object.fromEntries(Object.entries(coverage).map(([file, metrics]) => [file, Object.fromEntries(
    Object.entries(metrics).map(([metric, { total, covered }]) => [metric, { total, covered }]),
  )]));
}

// Each test's outcome and each source file's coverage summary, from Jest's
// own JSON results and json-summary report.
function jest(root, name, underSupercov, cacheDirectory) {
  const out = resolve(temporary, `out-${name}-${underSupercov ? 'supercov' : 'plain'}-${Math.random().toString(36).slice(2)}`);
  mkdirSync(out, { recursive: true });
  const command = [
    process.execPath, resolve(root, 'node_modules/jest/bin/jest.js'),
    '--coverage', '--coverageReporters=json-summary', `--coverageDirectory=${out}`,
    '--json', `--outputFile=${resolve(out, 'results.json')}`,
    `--cacheDirectory=${cacheDirectory}`, '--collectCoverageFrom=src/**',
  ];
  rmSync(resolve(root, '.supercov'), { recursive: true, force: true });
  const env = { ...process.env, CI: '1', NO_COLOR: '1' };
  if (setups[name].nodeOptions)
    env.NODE_OPTIONS = [process.env.NODE_OPTIONS, setups[name].nodeOptions].filter(Boolean).join(' ');
  const ran = underSupercov
    ? spawnSync(binary, ['--', ...command], { cwd: root, encoding: 'utf8', env })
    : spawnSync(command[0], command.slice(1), { cwd: root, encoding: 'utf8', env });
  const output = `${ran.stdout}\n${ran.stderr}`;
  // The failing test fails the command, under Supercov as without it.
  assert.equal(ran.status, 1, `${name} ${underSupercov ? 'under Supercov' : 'plain'}: exit ${ran.status}\n${output}`);
  if (setups[name].prints)
    assert.ok(output.includes(setups[name].prints), `${name}: ${setups[name].prints}\n${output}`);
  if (setups[name].skipsThreshold)
    assert.equal(/coverage threshold for lines \(100%\) not met/.test(output), !underSupercov, `${name}: the threshold\n${output}`);
  assert.ok(existsSync(resolve(out, 'results.json')), output);
  const results = JSON.parse(readFileSync(resolve(out, 'results.json'), 'utf8'));
  const outcomes = results.testResults
    .flatMap((file) => file.assertionResults.map((test) => `${test.fullName}: ${test.status}`))
    .sort();
  const summary = JSON.parse(readFileSync(resolve(out, 'coverage-summary.json'), 'utf8'));
  // Keyed by the path under the project, which under Supercov is the
  // workspace's copy of it.
  const coverage = Object.fromEntries(Object.entries(summary)
    .filter(([file]) => file !== 'total')
    .map(([file, counts]) => [file.slice(file.lastIndexOf('/src/') + 1), counts])
    .sort(([a], [b]) => a.localeCompare(b)));
  const typeErrors = [...new Set(output.replace(/\u001b\[[0-9;]*m/g, '').match(/\S+:\d+:\d+ - error TS\d+: .*/g))].sort();
  return { outcomes, coverage, typeErrors, output };
}

// The run's tests by project, and a mutation pass that settles every mutant
// (the resident Jest reads the projects too).
function checkProjects(root, name, expected) {
  const supercov = (...args) => {
    const ran = spawnSync(binary, args, { cwd: root, encoding: 'utf8', env: { ...process.env, CI: '1', NO_COLOR: '1' }, maxBuffer: 1 << 26 });
    assert.equal(ran.stderr.includes('panicked'), false, ran.stderr);
    return ran.stdout;
  };
  const { tests: ran } = JSON.parse(supercov('runs', 'latest', 'test', '', '--json', '--limit', '1000')).data;
  const found = {};
  for (const test of ran.filter(({ id }) => !id.endsWith(':setup')))
    found[test.provenance.project] = (found[test.provenance.project] ?? 0) + 1;
  assert.deepEqual(found, expected, `${name}: tests by project`);
  assert.equal(new Set(ran.map(({ id }) => id)).size, ran.length, `${name}: one id a test`);
  supercov('runs', 'latest', 'mutants', 'test');
  const { strong } = JSON.parse(supercov('runs', 'latest', 'mutants', '--json')).data.summary;
  assert.ok(strong.killed > 0 && !strong.error, `${name}: ${JSON.stringify(strong)}`);
}

try {
  write(dependencies, 'package.json', JSON.stringify({ name: 'jest-transformers-dependencies', private: true }));
  installFixture(dependencies, [
    // Exact versions: the differences pinned below are counts.
    'jest@29.7.0', 'babel-jest@29.7.0', `@babel/core@${babelCore}`, '@babel/plugin-transform-modules-commonjs@7.29.17',
    'ts-jest@29.4.15', 'typescript@5.9.3', '@swc/jest@0.2.39', '@swc/core@1.16.30',
  ]);

  for (const [name, setup] of Object.entries(setups)) {
    const root = resolve(temporary, name);
    write(root, 'package.json', JSON.stringify({ name: `${name}-setup`, private: true }));
    for (const [path, text] of Object.entries(setup.files))
      write(root, path, text);
    write(root, 'jest.config.json', JSON.stringify({ ...setup.config, rootDir: '.' }));
    // The installed packages, beside the setup's own (`ignore` has some).
    mkdirSync(resolve(root, 'node_modules'), { recursive: true });
    for (const entry of ['.bin', 'jest', 'babel-jest', '@babel', 'ts-jest', 'typescript', '@swc', '@jest'])
      symlinkSync(resolve(dependencies, 'node_modules', entry), resolve(root, 'node_modules', entry), 'junction');
    // Whatever else they depend on resolves from the dependencies' folder.
    const plain = jest(root, name, false, resolve(temporary, `cache-${name}-fresh-plain`));
    const measured = jest(root, name, true, resolve(temporary, `cache-${name}-fresh-supercov`));
    assert.deepEqual(measured.outcomes, plain.outcomes, `${name}: test outcomes\n${measured.output}`);
    assert.deepEqual(measured.typeErrors, plain.typeErrors, `${name}: type errors\n${measured.output}`);
    assert.equal(plain.typeErrors.length, setup.typeErrors ?? 0, `${name}: type errors without Supercov\n${plain.output}`);
    assert.deepEqual(
      counts(measured.coverage),
      expectedUnderSupercov(name, plain.coverage),
      `${name}: Jest's coverage summary, beside its known differences\n${measured.output}`,
    );
    assert.ok(Object.keys(plain.coverage).length > 0, `${name}: Jest reported coverage\n${plain.output}`);
    if (setup.projects)
      checkProjects(root, name, setup.projects);
    // One cache for every run: plain, Supercov's, Supercov's again, plain
    // again, each as a fresh cache gave it.
    const shared = resolve(temporary, `cache-${name}-shared`);
    for (const underSupercov of [false, true, true, false]) {
      const again = jest(root, name, underSupercov, shared);
      const expected = underSupercov ? measured : plain;
      assert.deepEqual(again.outcomes, expected.outcomes, `${name}: outcomes with a shared cache\n${again.output}`);
      assert.deepEqual(again.typeErrors, expected.typeErrors, `${name}: type errors with a shared cache\n${again.output}`);
      assert.deepEqual(again.coverage, expected.coverage, `${name}: coverage with a shared cache\n${again.output}`);
    }
    console.log(`[jest-transformers] ${name}: ${plain.outcomes.length} tests as without Supercov; coverage of ${Object.keys(plain.coverage).join(', ')} as pinned`);
  }
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
