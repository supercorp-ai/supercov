// A project's own coverage tools report under Supercov exactly what they
// report without it, item for item, on every shape of code.
//
//   node scripts/coverage-report-parity.mjs [shape ...]
//
// Supercov runs the tests on an instrumented copy whose source maps point
// back at what the author wrote. Each tool reads the copy through those maps:
// Node's own coverage (`--experimental-test-coverage`, its lcov report), c8
// (V8's ranges through v8-to-istanbul), Jest (babel-plugin-istanbul) and
// Vitest with either provider. A probe the map leaves a node of, or a range
// V8 draws differently around a probe, moved a statement's count, a branch's
// arms or a function's name. Every shape below is run by each tool with and
// without Supercov, and the full reports are compared: statements, branches
// and functions with their locations and counts, not the summary.
//
// Every difference is collected before the gate fails, so one run lists all
// of them by tool, file and item.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync, writeSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const repository = resolve(import.meta.dirname, '..');
// DIAGNOSTIC, not for merge: the gate against the published 4.32.0 binary.
const released = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-4320-'));
assert.equal(spawnSync('npm', ['pack', '--silent', '@supercov/cli-linux-x64-gnu@4.32.0'], { cwd: released, encoding: 'utf8' }).status, 0);
assert.equal(spawnSync('sh', ['-c', 'tar xzf *.tgz'], { cwd: released }).status, 0);
const binary = spawnSync('sh', ['-c', 'find package -type f -name supercov | head -1'], { cwd: released, encoding: 'utf8' }).stdout.trim().replace(/^/, `${released}/`);
spawnSync('chmod', ['+x', binary]);
console.log(`[diag] measuring with ${binary}: ${spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim()}`);
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-report-parity-'));
const project = resolve(temporary, 'shapes');
const requireFromRepository = createRequire(resolve(repository, 'package.json'));

// Each shape: the functions of one file, and how the tests drive them. Some
// run more than once and some not at all, so counts and misses both show.
const shapes = {
  early: {
    source: `function guard(x) {
  if (!x) return 'none';
  const parts = [x];
  parts.push(x);
  return parts.join(',');
}
function thrower(x) {
  if (x) throw new Error('boom');
  return 'ok';
}
function chain(n) {
  if (n < 0) {
    return 'negative';
  } else if (n === 0) {
    return 'zero';
  }
  const half = n / 2;
  return half > 1 ? 'big' : 'small';
}
function nestedReturn(list) {
  for (const item of list) {
    if (item === 'stop') return 'stopped';
  }
  return 'done';
}
`,
    exports: ['guard', 'thrower', 'chain', 'nestedReturn'],
    drive: `assert.equal(lib.guard(0), 'none');
assert.equal(lib.guard('a'), 'a,a');
assert.equal(lib.guard('b'), 'b,b');
assert.throws(() => lib.thrower(1));
assert.equal(lib.thrower(0), 'ok');
assert.equal(lib.chain(-1), 'negative');
assert.equal(lib.chain(8), 'big');
assert.equal(lib.chain(8), 'big');
assert.equal(lib.nestedReturn(['a', 'stop']), 'stopped');
assert.equal(lib.nestedReturn([]), 'done');`,
  },
  loops: {
    source: `function sum(list) {
  let total = 0;
  for (let i = 0; i < list.length; i++) {
    if (list[i] < 0) continue;
    total += list[i];
  }
  const after = total;
  return after;
}
function keys(object) {
  const names = [];
  for (const key in object) names.push(key);
  return names.length;
}
function countdown(n) {
  let steps = 0;
  while (n > 0) {
    n -= 1;
    steps += 1;
  }
  do {
    steps += 1;
  } while (steps < 3);
  return steps;
}
function find(grid, value) {
  outer: for (const row of grid) {
    for (const cell of row) {
      if (cell === value) break outer;
      if (cell < 0) continue outer;
    }
  }
  return value;
}
function firstEven(list) {
  for (const item of list) {
    if (item % 2 === 0) {
      return item;
    }
  }
  return -1;
}
`,
    exports: ['sum', 'keys', 'countdown', 'find', 'firstEven'],
    drive: `assert.equal(lib.sum([1, -2, 3]), 4);
assert.equal(lib.sum([]), 0);
assert.equal(lib.keys({ a: 1, b: 2 }), 2);
assert.equal(lib.countdown(2), 3);
assert.equal(lib.countdown(0), 3);
assert.equal(lib.find([[1, 2], [-1, 3]], 2), 2);
assert.equal(lib.firstEven([1, 3, 4]), 4);
assert.equal(lib.firstEven([1]), -1);`,
  },
  functions: {
    source: `function one() { return 1; }
const arrow = (x) => x * 2;
const block = (x) => { const y = x + 1; return y; };
function outer(n) {
  function inner(k) { return k + n; }
  const twice = (k) => inner(k) * 2;
  return twice(1) + inner(2);
}
function defaults(a = 1, { b = 2 } = {}, ...rest) {
  return a + b + rest.length;
}
const iife = (function () {
  const hidden = 3;
  return () => hidden;
})();
function never(z) {
  const q = z * 3;
  return q;
}
const object = {
  method(a) { return a ? 'yes' : 'no'; },
  property: function (b) { const c = b || 0; return c; },
  arrow: (c) => c ?? 'none',
};
`,
    exports: ['one', 'arrow', 'block', 'outer', 'defaults', 'iife', 'never', 'object'],
    drive: `assert.equal(lib.one(), 1);
assert.equal(lib.arrow(2), 4);
assert.equal(lib.arrow(3), 6);
assert.equal(lib.block(1), 2);
assert.equal(lib.outer(1), 7);
assert.equal(lib.defaults(), 3);
assert.equal(lib.defaults(2, { b: 0 }, 1, 2), 4);
assert.equal(lib.iife(), 3);
assert.equal(lib.object.method(1), 'yes');
assert.equal(lib.object.property(), 0);
assert.equal(lib.object.arrow(null), 'none');`,
  },
  classes: {
    source: `class Shape {
  static count = 0;
  label = 'shape';
  #secret = 1;
  static {
    Shape.ready = true;
  }
  constructor(w, h) {
    this.w = w;
    this.h = h ?? w;
    Shape.count += 1;
  }
  get area() { return this.w * this.h; }
  set width(v) { this.w = v; }
  static unit() { return new Shape(1, 1); }
  #hidden() { return this.#secret; }
  reveal() { return this.#hidden(); }
  scaled(k) {
    if (k === 1) return this;
    return new Shape(this.w * k, this.h * k);
  }
}
class Square extends Shape {
  constructor(side) {
    super(side, side);
  }
  describe() { return 'square ' + this.area; }
}
`,
    exports: ['Shape', 'Square'],
    drive: `const s = lib.Shape.unit();
s.width = 3;
assert.equal(s.area, 3);
assert.equal(s.scaled(1), s);
assert.equal(s.reveal(), 1);
assert.equal(new lib.Square(2).describe(), 'square 4');`,
  },
  asynchronous: {
    source: `async function later(x) {
  const value = await Promise.resolve(x);
  if (value > 1) return 'big';
  return 'small';
}
function* count(n) {
  for (let i = 0; i < n; i++) yield i;
  return n;
}
async function* stream(n) {
  for (let i = 0; i < n; i++) yield await Promise.resolve(i);
}
function chained(x) {
  return Promise.resolve(x)
    .then((v) => v + 1)
    .catch(() => -1);
}
`,
    exports: ['later', 'count', 'stream', 'chained'],
    drive: `assert.equal(await lib.later(2), 'big');
assert.equal([...lib.count(3)].length, 3);
const seen = [];
for await (const value of lib.stream(2)) seen.push(value);
assert.equal(seen.length, 2);
assert.equal(await lib.chained(1), 2);`,
  },
  logic: {
    source: `function pick(a, b, c) {
  const first = a || b;
  const both = a && b;
  const known = a ?? c;
  const nested = a ? (b ? 'ab' : 'a') : c ? 'c' : 'none';
  return [first, both, known, nested];
}
function assign(options) {
  options.seen ||= 1;
  options.count &&= options.count + 1;
  options.tag ??= 'none';
  return options;
}
function optional(value) {
  const length = value?.items?.length;
  const called = value?.call?.();
  return [length, called];
}
function voided(x) {
  void x;
  const y = (x, 2);
  return void 0 === undefined ? y : x;
}
function compound(a, b, c) {
  if ((a && b) || c) return 'yes';
  if (!(a || b) && !c) return 'none';
  return 'no';
}
`,
    exports: ['pick', 'assign', 'optional', 'voided', 'compound'],
    drive: `assert.deepEqual(lib.pick(1, 2, 3), [1, 2, 1, 'ab']);
assert.deepEqual(lib.pick(0, 0, 3), [0, 0, 0, 'c']);
assert.deepEqual(lib.assign({ count: 1 }), { count: 2, seen: 1, tag: 'none' });
assert.deepEqual(lib.optional({ items: [1] }), [1, undefined]);
assert.deepEqual(lib.optional(null), [undefined, undefined]);
assert.equal(lib.voided(1), 2);
assert.equal(lib.compound(1, 1, 0), 'yes');
assert.equal(lib.compound(0, 0, 0), 'none');`,
  },
  branches: {
    source: `function kind(value) {
  switch (typeof value) {
    case 'number':
      if (value < 0) return 'negative';
      // falls through
    case 'bigint':
      return 'numeric';
    case 'string':
      break;
    default:
      return 'other';
  }
  return 'text';
}
function attempt(fn) {
  try {
    return fn();
  } catch (error) {
    if (error instanceof TypeError) throw error;
    return 'caught';
  } finally {
    attempt.calls = (attempt.calls ?? 0) + 1;
  }
}
`,
    exports: ['kind', 'attempt'],
    drive: `assert.equal(lib.kind(1), 'numeric');
assert.equal(lib.kind(-1), 'negative');
assert.equal(lib.kind('a'), 'text');
assert.equal(lib.attempt(() => 1), 1);
assert.equal(lib.attempt(() => { throw new Error('x'); }), 'caught');`,
  },
};
const chosen = process.argv.slice(2);
for (const name of chosen) assert.ok(shapes[name], `no shape named ${name}`);
const names = chosen.length ? chosen : Object.keys(shapes);

function write(path, text) {
  mkdirSync(resolve(project, path, '..'), { recursive: true });
  writeFileSync(resolve(project, path), text);
}

function run(command, args, env = {}) {
  const result = spawnSync(command, args, {
    cwd: project,
    encoding: 'utf8',
    env: { ...process.env, CI: '1', NO_COLOR: '1', ...env },
    timeout: 300_000,
  });
  if (result.error) throw result.error;
  return { status: result.status, output: `${result.stdout}\n${result.stderr}`, stdout: result.stdout };
}

const supercov = (command, args, env) => run(binary, ['--', command, ...args], { SUPERCOV_KEEP_WORKSPACE: '1', ...env });
// The workspace an earlier run under Supercov kept, for c8 to read its
// scripts, holds a copy of the project: Jest found its tests there too.
const plain = (command, args, env) => {
  rmSync(resolve(project, '.supercov'), { recursive: true, force: true });
  return run(command, args, env);
};

// The fixture: each shape as CommonJS for Node, c8 and Jest, and as an ES
// module for Vitest, line for line the same but for the export line.
mkdirSync(resolve(project, 'node_modules/@vitest'), { recursive: true });
for (const name of ['jest', 'jest-config', 'vite', 'vitest', '@vitest/coverage-v8', '@vitest/coverage-istanbul'])
  symlinkSync(resolve(repository, 'node_modules', name), resolve(project, 'node_modules', name), 'junction');
write('package.json', `${JSON.stringify({
  name: 'report-parity-shapes',
  private: true,
  jest: { testEnvironment: 'node', testMatch: ['**/test/jest.test.js'], collectCoverageFrom: ['src/cjs/**'] },
}, null, 2)}\n`);
write('vitest.config.mjs', `export default {
  test: {
    include: ['test/vitest.test.mjs'],
    coverage: {
      provider: process.env.PARITY_PROVIDER,
      include: ['src/esm/**'],
      reporter: ['json'],
      reportsDirectory: process.env.PARITY_OUT,
    },
  },
};
`);
for (const name of names) {
  const { source, exports } = shapes[name];
  write(`src/cjs/${name}.js`, `${source}module.exports = { ${exports.join(', ')} };\n`);
  write(`src/esm/${name}.mjs`, `${source}export { ${exports.join(', ')} };\n`);
}
const driver = names.map((name) => `  await (async (lib) => {\n${shapes[name].drive.replace(/^/gm, '    ')}\n  })(load(${JSON.stringify(name)}));`).join('\n');
write('test/node.test.js', `const test = require('node:test');
const assert = require('node:assert/strict');
const load = (name) => require('../src/cjs/' + name + '.js');
test('shapes', async () => {
${driver}
});
`);
write('test/jest.test.js', `const assert = require('node:assert/strict');
const load = (name) => require('../src/cjs/' + name + '.js');
test('shapes', async () => {
${driver}
});
`);
write('test/vitest.test.mjs', `import assert from 'node:assert/strict';
import { test } from 'vitest';
${names.map((name) => `import * as ${name} from '../src/esm/${name}.mjs';`).join('\n')}
const modules = { ${names.join(', ')} };
const load = (name) => modules[name];
test('shapes', async () => {
${driver}
});
`);
assert.equal(spawnSync('git', ['init', '-q'], { cwd: project }).status, 0);

// Istanbul's JSON, file by file, as every istanbul-based report has it: what
// it measured and where, with the path cut to the file's name.
function istanbulFiles(coverage) {
  const files = {};
  for (const [path, file] of Object.entries(coverage)) {
    files[basename(path)] = {
      statementMap: file.statementMap,
      s: file.s,
      fnMap: file.fnMap,
      f: file.f,
      branchMap: file.branchMap,
      b: file.b,
    };
  }
  return files;
}

function readJson(path) {
  return JSON.parse(readFileSync(path, 'utf8'));
}

// What Node's lcov reporter says of each file: its functions, lines and
// branches with their counts.
function lcovFiles(output) {
  const files = {};
  let current;
  for (const line of output.split('\n')) {
    if (line.startsWith('SF:')) {
      current = basename(line.slice(3).trim());
      files[current] = [];
    } else if (line === 'end_of_record') {
      current = undefined;
    } else if (current && /^(FN|FNDA|FNF|FNH|DA|LF|LH|BRDA|BRF|BRH):/.test(line)) {
      files[current].push(line);
    }
  }
  return files;
}

// c8's report: V8's ranges of each script through v8-to-istanbul, which
// reads the script's own source map, as c8 does.
async function v8Files(directory) {
  const v8ToIstanbul = requireFromRepository('v8-to-istanbul');
  const files = {};
  for (const name of readdirSync(directory)) {
    for (const script of readJson(resolve(directory, name)).result) {
      if (!/\/src\/cjs\/[a-z]+\.js$/.test(script.url)) continue;
      const converter = v8ToIstanbul(fileURLToPath(script.url));
      await converter.load();
      converter.applyCoverage(script.functions);
      Object.assign(files, istanbulFiles(converter.toIstanbul()));
    }
  }
  return files;
}

const tools = {
  async node(variant) {
    // The lcov report on stdout, and what failed, if anything, on stderr.
    const result = variant(process.execPath, ['--test', '--experimental-test-coverage', '--test-coverage-include=src/cjs/**',
      '--test-reporter=lcov', '--test-reporter-destination=stdout', '--test-reporter=spec', '--test-reporter-destination=stderr', 'test/node.test.js']);
    assert.equal(result.status, 0, result.output);
    return lcovFiles(result.stdout);
  },
  async c8(variant, out) {
    const result = variant(process.execPath, ['--test', 'test/node.test.js'], { NODE_V8_COVERAGE: out });
    assert.equal(result.status, 0, result.output);
    return v8Files(out);
  },
  async jest(variant, out) {
    const result = variant(process.execPath, ['node_modules/jest/bin/jest.js', '--coverage', '--coverageReporters=json', `--coverageDirectory=${out}`]);
    assert.equal(result.status, 0, result.output);
    return istanbulFiles(readJson(resolve(out, 'coverage-final.json')));
  },
  async 'vitest-v8'(variant, out) {
    const result = variant(process.execPath, ['node_modules/vitest/vitest.mjs', 'run', '--coverage'], { PARITY_PROVIDER: 'v8', PARITY_OUT: out });
    assert.equal(result.status, 0, result.output);
    return istanbulFiles(readJson(resolve(out, 'coverage-final.json')));
  },
  async 'vitest-istanbul'(variant, out) {
    const result = variant(process.execPath, ['node_modules/vitest/vitest.mjs', 'run', '--coverage'], { PARITY_PROVIDER: 'istanbul', PARITY_OUT: out });
    assert.equal(result.status, 0, result.output);
    return istanbulFiles(readJson(resolve(out, 'coverage-final.json')));
  },
};

// Each item that differs, by its key: `s.3`, `branchMap.2.locations`, an
// lcov line.
function differences(expected, actual) {
  const found = [];
  if (Array.isArray(expected) || Array.isArray(actual)) {
    const plainLines = new Set(expected ?? []);
    const measuredLines = new Set(actual ?? []);
    for (const line of expected ?? []) if (!measuredLines.has(line)) found.push(`- ${line}`);
    for (const line of actual ?? []) if (!plainLines.has(line)) found.push(`+ ${line}`);
    return found;
  }
  for (const part of new Set([...Object.keys(expected ?? {}), ...Object.keys(actual ?? {})])) {
    const left = expected?.[part] ?? {};
    const right = actual?.[part] ?? {};
    for (const key of new Set([...Object.keys(left), ...Object.keys(right)])) {
      if (JSON.stringify(left[key]) !== JSON.stringify(right[key]))
        found.push(`${part}.${key}: plain ${JSON.stringify(left[key])} | supercov ${JSON.stringify(right[key])}`);
    }
  }
  return found;
}

const report = [];
try {
  for (const [tool, measure] of Object.entries(tools)) {
    const out = (variant) => {
      const directory = resolve(temporary, `${tool}-${variant}`);
      mkdirSync(directory, { recursive: true });
      return directory;
    };
    const expected = await measure(plain, out('plain'));
    const actual = await measure(supercov, out('supercov'));
    assert.deepEqual(Object.keys(expected).sort(), names.map((name) => `${name}.${tool.startsWith('vitest') ? 'mjs' : 'js'}`).sort(), `${tool} reports every shape without Supercov`);
    const before = report.length;
    for (const file of Object.keys(expected).sort()) {
      const found = differences(expected[file], actual[file]);
      if (found.length) report.push(`${tool} ${file}: ${found.length} item(s)\n  ${found.join('\n  ')}`);
    }
    for (const file of Object.keys(actual).filter((file) => !(file in expected)))
      report.push(`${tool} ${file}: reported only under Supercov`);
    // Each tool's differences as it finishes, so a later tool's failure
    // does not hide them, written at once: a long message on a pipe was cut
    // short when the process exited.
    writeSync(1, `${report.length === before ? `${tool}: as without Supercov` : report.slice(before).join('\n')}\n`);
  }
  const counts = report.map((entry) => entry.split('\n')[0]);
  assert.equal(report.length, 0, `coverage reports differ under Supercov (each listed above):\n${counts.join('\n')}`);
  console.log(`every coverage tool reports ${names.length} shapes as it does without Supercov`);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
