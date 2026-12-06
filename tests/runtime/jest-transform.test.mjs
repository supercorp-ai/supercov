import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { spawnSync } from 'node:child_process';
import test from 'node:test';

const require = createRequire(import.meta.url);
const transformPath = resolve(import.meta.dirname, '../../runtime/javascript/jestTransform.cjs');
const { createTransformer, withLineEnds } = require(transformPath);

const MARKER = '\n//# sourceMappingURL=data:application/json;base64,';
const inline = (map) => `${MARKER}${Buffer.from(JSON.stringify(map)).toString('base64')}\n`;
const mapOf = (code) => JSON.parse(Buffer.from(code.slice(code.lastIndexOf(MARKER) + MARKER.length).trim(), 'base64').toString());

// Each line of the copy that maps to a line of the source also maps, one
// column past its end, to that source line's end; a line with no mapping of
// its own gets none.
test("Jest's map of the copy maps each line's end to its source line's end", () => {
  const source = 'let a = 1;\nfoo(a);\n';
  // `__h();` before the second line: Supercov's, mapped to nothing.
  const copy = 'let a = 1;\n__h();foo(a);\n\n';
  const map = {
    version: 3,
    sources: ['a.js'],
    sourcesContent: [source],
    names: [],
    // 0:0→0:0, 0:4→0:4; 1:0 unmapped, 1:6→1:0, 1:10→1:4 (a name too)
    mappings: 'AAAA,IAAI;A,MACJ,IAAIA',
  };
  const out = withLineEnds(copy + inline(map).slice(1));
  assert.ok(out.startsWith(copy));
  const mappings = mapOf(out).mappings;
  assert.equal(mappings, 'AAAA,IAAI,OAAM;A,MACV,IAAIA,IAAG');
  // Text without Supercov's map, or with one it cannot read, is left alone.
  assert.equal(withLineEnds('const a = 1;\n'), undefined);
  assert.equal(withLineEnds(`a;${MARKER}%%%\n`), undefined);
  assert.equal(withLineEnds(`a;${inline({ version: 3, mappings: 'AAAA' })}`), undefined);
  // A mapping into a line the source does not have adds nothing.
  assert.equal(
    mapOf(withLineEnds(`a;${inline({ version: 3, sources: ['a.js'], sourcesContent: ['a;'], mappings: 'AAKA' })}`)).mappings,
    'AAKA',
  );
});

test('the project transformer gets the copy with its line ends, and keys its cache apart', async (t) => {
  const project = mkdtempSync(resolve(tmpdir(), 'supercov-jest-transform-'));
  t.after(() => rmSync(project, { recursive: true, force: true }));
  writeFileSync(resolve(project, 'package.json'), '{"name":"app","private":true}');
  writeFileSync(resolve(project, 'plain.cjs'), `
    module.exports = {
      canInstrument: true,
      getCacheKey: (source, path, options) => 'k:' + JSON.stringify(options.transformerConfig),
      getCacheKeyAsync: async () => 'ak',
      process: (source, path, options) => ({ code: source + '//' + options.transformerConfig.tag }),
      processAsync: async (source) => ({ code: source + '//async' }),
    };`);
  writeFileSync(resolve(project, 'factory.cjs'), `
    exports.default = { createTransformer: (options) => ({ process: (source) => ({ code: options.tag + ':' + source }) }) };`);
  const copy = `a;${inline({ version: 3, sources: ['a.js'], sourcesContent: ['a;'], mappings: 'AAAA' })}`;

  const plain = createTransformer({ delegate: './plain.cjs', options: { tag: 'x' }, rootDir: project });
  assert.equal(plain.canInstrument, true);
  assert.equal(plain.getCacheKey('s', 'p', {}), 'supercov-line-ends:k:{"tag":"x"}');
  assert.equal(await plain.getCacheKeyAsync('s', 'p', {}), 'supercov-line-ends:ak');
  const processed = plain.process(copy, 'a.js', {}).code;
  assert.match(processed, /\/\/x$/);
  assert.equal(mapOf(processed.replace(/\/\/x$/, '')).mappings, 'AAAA,GAAE');
  assert.equal(plain.process('b;', 'b.js', {}).code, 'b;//x');
  assert.equal((await plain.processAsync('b;', 'b.js', {})).code, 'b;//async');

  // A transformer made by `createTransformer`, behind a default export, and
  // found from Jest's own packages when the root does not have it.
  const elsewhere = mkdtempSync(resolve(tmpdir(), 'supercov-jest-config-path-'));
  t.after(() => rmSync(elsewhere, { recursive: true, force: true }));
  mkdirSync(resolve(elsewhere, 'node_modules/made'), { recursive: true });
  writeFileSync(resolve(elsewhere, 'node_modules/made/index.js'), `
    module.exports = { createTransformer: (options) => ({ process: (source) => ({ code: options.tag + ':' + source }) }) };`);
  const made = createTransformer({
    delegate: 'made', options: { tag: 'm' }, rootDir: project, jestConfigPath: resolve(elsewhere, 'index.js'),
  });
  assert.deepEqual(Object.keys(made), ['process']);
  assert.equal(made.process('b;', 'b.js', {}).code, 'm:b;');
  const factory = createTransformer({ delegate: './factory.cjs', options: { tag: 'f' }, rootDir: project });
  assert.equal(factory.process('b;', 'b.js', {}).code, 'f:b;');

  // A transformer that cannot be loaded fails as Jest's own would.
  assert.throws(() => createTransformer({ delegate: './missing.cjs', rootDir: project }), /Cannot find module/);
  const cwd = process.cwd();
  process.chdir(project);
  t.after(() => process.chdir(cwd));
  assert.equal(createTransformer({ delegate: './plain.cjs' }).process('b;', 'b.js', {}).code, 'b;//undefined');
});

// The configuration puts Supercov's transformer in front of each of the
// project's, and of Jest's default when the project names none.
test("each of the project's Jest transformers gets Supercov's in front", (t) => {
  const project = realpathSync(mkdtempSync(resolve(tmpdir(), 'supercov-jest-transforms-')));
  t.after(() => rmSync(project, { recursive: true, force: true }));
  writeFileSync(resolve(project, 'package.json'), '{"name":"app","private":true}');
  mkdirSync(resolve(project, 'node_modules/jest-config'), { recursive: true });
  writeFileSync(resolve(project, 'node_modules/jest-config/package.json'), '{"name":"jest-config","main":"index.js"}');
  writeFileSync(
    resolve(project, 'node_modules/jest-config/index.js'),
    'exports.readInitialOptions = async (original) => ({ config: JSON.parse(original), configPath: null });',
  );
  const config = pathToFileURL(resolve(import.meta.dirname, '../../runtime/javascript/jest.config.mjs')).href;
  const read = (original) => {
    const script = `
      const { default: read } = await import(${JSON.stringify(config)});
      console.log(JSON.stringify((await read()).transform));
    `;
    const ran = spawnSync(process.execPath, ['--input-type=module', '-e', script], {
      cwd: project,
      encoding: 'utf8',
      env: { ...process.env, SUPERCOV_ORIGINAL_JEST_CONFIG: JSON.stringify(original) },
    });
    assert.equal(ran.status, 0, ran.stderr);
    return JSON.parse(ran.stdout.trim());
  };
  const wrapped = (delegate, options) => [transformPath, {
    delegate, options, rootDir: project,
  }];
  const strip = (transform) => Object.fromEntries(Object.entries(transform)
    .map(([pattern, [path, { jestConfigPath, ...rest }]]) => {
      assert.equal(jestConfigPath, resolve(project, 'node_modules/jest-config/index.js'));
      return [pattern, [path, rest]];
    }));
  assert.deepEqual(strip(read({ rootDir: project })), { '\\.[jt]sx?$': wrapped('babel-jest', {}) });
  assert.deepEqual(
    strip(read({ rootDir: project, transform: { '\\.ts$': ['<rootDir>/t.cjs', { a: 1 }], '\\.js$': 'babel-jest' } })),
    { '\\.ts$': wrapped(`${project}/t.cjs`, { a: 1 }), '\\.js$': wrapped('babel-jest', {}) },
  );
  assert.deepEqual(read({ rootDir: project, transform: {} }), {});
});
