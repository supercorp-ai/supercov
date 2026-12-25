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
const { composed, createTransformer, withLineEnds } = require(transformPath);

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
  // Windows removes no directory a process is in.
  const cwd = process.cwd();
  t.after(() => {
    process.chdir(cwd);
    rmSync(project, { recursive: true, force: true });
  });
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
  // The key carries a digest of Supercov's own transformer code.
  assert.match(plain.getCacheKey('s', 'p', {}), /^supercov-copy-map:[0-9a-f]{16}:k:\{"tag":"x"\}$/);
  assert.match(await plain.getCacheKeyAsync('s', 'p', {}), /^supercov-copy-map:[0-9a-f]{16}:ak$/);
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
  process.chdir(project);
  assert.equal(createTransformer({ delegate: './plain.cjs' }).process('b;', 'b.js', {}).code, 'b;//undefined');
});

// A transformer's map of the copy, composed with the copy's own: the author's
// text maps into the source, with columns inside a token; Supercov's
// statements map to nothing; text Supercov opened around the author's keeps
// the place the copy's map gives it; a statement's end at an output line's
// end maps just past the author's text.
test("a transformer's map of the copy goes into the source through the copy's", () => {
  const source = 'f(a);\n';
  const copy = 'S();(g(f(a)));\n';
  //           0   4 5 7 9
  const inner = {
    version: 3,
    sources: ['a.js'],
    sourcesContent: [source],
    names: [],
    // 0:0 Supercov's statement (nothing); 0:4 `(` opening → 0:0; 0:7 `f` →
    // 0:0; 0:8 `(` → 0:1; 0:9 `a` → 0:2; 0:10 `)` → 0:3; 0:11 `)` closing →
    // 0:3 (the author's last character)
    mappings: 'A,IAAA,GAAA,CAAC,CAAC,CAAC,CAAA',
  };
  // The transformer's output, one line per input position it maps.
  const output = 'S();\n(g(f(a)));\nf(a)';
  const outer = {
    version: 3,
    sources: ['a.js'],
    names: [],
    // 0:0 → copy 0:1 (inside Supercov's statement); 1:0 → copy 0:4 (opening);
    // 2:0 → copy 0:7 (`f`); 2:2 → copy 0:9 (`a`, inside nothing longer);
    // 2:3 → copy 0:11 (closing `)`)
    mappings: 'AAAC;AAAG;AAAG,EAAE,CAAE',
  };
  const lines = composed(outer, inner, copy, output).mappings.split(';');
  assert.equal(lines[0], 'A', "Supercov's statement maps to nothing");
  assert.equal(lines[1], 'AAAA', 'opening text at where the author\'s begins');
  assert.equal(lines[2], 'AAAA,EAAE,CAAC', 'the author\'s text, then the closing text at its last character');
  // A closing brace of Supercov's after the author's `f(a)`: at the end of
  // an output line it is a statement's end, just past the author's text;
  // anywhere else, the author's last character.
  const closing = { version: 3, sources: ['a.js'], sourcesContent: ['f(a)\n'], names: [], mappings: 'AAAA,CAAC,CAAC,CAAC,CAAA' };
  const ends = (output) => composed({ version: 3, sources: ['a.js'], names: [], mappings: 'AAAI' }, closing, 'f(a)}\n', output).mappings;
  assert.equal(ends(''), 'AAAI', 'a statement\'s end just past the author\'s text');
  assert.equal(ends('}'), 'AAAG', 'Supercov\'s brace at the author\'s last character');
  // No map of the copy, or a segment with no source, stays without one.
  assert.equal(composed({ version: 3, mappings: 'A;' }, inner, copy).mappings, 'A;');
  assert.equal(composed({ version: 3, mappings: 'AAKA' }, inner, copy).mappings, 'A');
});

test("each transformer gets the copy plain Jest would read it through", async (t) => {
  const project = mkdtempSync(resolve(tmpdir(), 'supercov-jest-compose-'));
  t.after(() => rmSync(project, { recursive: true, force: true }));
  writeFileSync(resolve(project, 'package.json'), '{"name":"app","private":true}');
  const source = 'f(a);\n';
  const copyMap = { version: 3, sources: ['a.js'], sourcesContent: [source], names: [], mappings: 'A,IAAA,GAAA,CAAC,CAAC,CAAC,CAAA' };
  const copy = `S();(g(f(a)));${inline(copyMap)}`;
  // A compiler that returns its map: as an object, as JSON, inline in its
  // code, as a bare string; one that already read the copy's map into the
  // source; and one that returns no map.
  const outer = { version: 3, sources: ['a.js'], sourcesContent: ['S();(g(f(a)));'], names: [], mappings: 'AAAO' };
  writeFileSync(resolve(project, 'object.cjs'), `module.exports = { process: () => ({ code: 'x', map: ${JSON.stringify(outer)} }) };`);
  writeFileSync(resolve(project, 'json.cjs'), `module.exports = { process: () => ({ code: 'x', map: ${JSON.stringify(JSON.stringify(outer))} }) };`);
  writeFileSync(resolve(project, 'inline.cjs'), `module.exports = { process: () => ({ code: 'x' + ${JSON.stringify(inline(outer))} }) };`);
  writeFileSync(resolve(project, 'string.cjs'), `module.exports = { process: () => 'x' + ${JSON.stringify(inline(outer))} };`);
  writeFileSync(resolve(project, 'composed.cjs'), `module.exports = { process: () => ({ code: 'x', map: ${JSON.stringify({ ...outer, sourcesContent: [source] })} }) };`);
  writeFileSync(resolve(project, 'none.cjs'), "module.exports = { process: (source) => ({ code: source + '// kept' }) };");
  writeFileSync(resolve(project, 'broken.cjs'), "module.exports = { process: () => ({ code: 'x', map: '{' }) };");
  writeFileSync(resolve(project, 'plain.cjs'), "module.exports = { process: () => ({ code: 'x' }) };");
  const run = (name) => createTransformer({ delegate: `./${name}.cjs`, rootDir: project }).process(copy, 'a.js', {});
  // copy 0:7 (`f`) → source 0:0
  assert.equal(run('object').map.mappings, 'AAAA');
  assert.equal(run('json').map.mappings, 'AAAA');
  assert.equal(mapOf(run('inline').code).mappings, 'AAAA');
  assert.equal(mapOf(run('string')).mappings, 'AAAA');
  assert.equal(run('composed').map.mappings, 'AAAO');
  assert.equal(run('broken').map, '{');
  assert.deepEqual(run('plain'), { code: 'x' });
  // Passed through without a map: the copy's, with each line's end.
  const none = run('none').code;
  assert.ok(none.endsWith('// kept'));
  assert.equal(mapOf(none.slice(0, -'// kept'.length)).mappings, 'A,IAAA,GAAA,CAAC,CAAC,CAAC,CAAA,IAAE');
  // A copy with no map of Supercov's goes through as it is.
  assert.equal(createTransformer({ delegate: './object.cjs', rootDir: project }).process('y;', 'a.js', {}).map.mappings, 'AAAO');
  assert.equal(createTransformer({ delegate: './none.cjs', rootDir: project }).process('y;', 'a.js', {}).code, 'y;// kept');
  const asyncOne = mkdtempSync(resolve(tmpdir(), 'supercov-jest-compose-async-'));
  t.after(() => rmSync(asyncOne, { recursive: true, force: true }));
  writeFileSync(resolve(asyncOne, 'package.json'), '{"name":"app","private":true}');
  writeFileSync(resolve(asyncOne, 'later.cjs'), `module.exports = { processAsync: async () => ({ code: 'x', map: ${JSON.stringify(outer)} }) };`);
  assert.equal((await createTransformer({ delegate: './later.cjs', rootDir: asyncOne }).processAsync(copy, 'a.js', {})).map.mappings, 'AAAA');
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
