// One small project under each Node whose module loader, built-ins or
// assertions work another way than the newest releases' do.
//
//   node scripts/node-version-matrix.mjs [version ...]
//
// CI's other jobs run the newest release of each line of Node, and a project
// runs the one it is pinned to. What the newest never showed: before 22.22.3,
// 24.11.1 and 25.1 every CommonJS test file failed as it loaded, before 22.19
// and 24.6 every `assert.match` that should pass failed, and before 22.3 a
// run recorded no coverage and said 0%.
//
// Under each version the project's programs and tests run as they are, and
// then measured. The two have to print the same, and the run has to hold the
// tests and the coverage it holds under the Node that runs this script.
// Each Node comes from npm's `node-<platform>-<arch>` packages.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join, resolve } from 'node:path';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const binary = process.env.SUPERCOV_RUST_BINARY ?? join(repository, 'target', 'debug', `supercov${windows ? '.exe' : ''}`);
const versions = process.argv.length > 2 ? process.argv.slice(2) : [
  // Hooks in a thread of their own, no `process.getBuiltinModule`.
  '18.20.8', '20.11.1', '22.0.0',
  // The same with `process.getBuiltinModule`.
  '20.20.2', '22.14.0',
  // Hooks in the loading thread, where a `load` hook changed how an imported
  // CommonJS file runs; without and with the `Assert` class.
  '22.15.0', '22.22.2', '23.11.1', '24.0.2', '24.11.0', '25.0.0',
];

const files = {
  'package.json': '{ "name": "node-versions", "private": true }\n',
  'src/pick.cjs': `function pick(a, b) {
  if (a && b) return "both";
  return a ? "a" : "none";
}
async function later(value) {
  await new Promise((done) => setTimeout(done, 1));
  return value > 1 ? pick(value, value) : pick(0, 1);
}
module.exports = { pick, later };
`,
  'src/sum.mjs': `import { pick } from "./pick.cjs";
export function sum(values) {
  let total = 0;
  for (const value of values) total += value ?? 1;
  return total > 9 ? pick(total) : total;
}
`,
  'programs/require.cjs': `const { execFileSync } = require("child_process");
console.log(typeof require.cache, typeof require.extensions, require.main === module, require("./data.json").a, require.resolve("./data.json").endsWith("data.json"));
console.log(execFileSync(process.execPath, ["-p", "1 + 1"], { encoding: "utf8" }).trim());
module.exports = { a: 1 };
`,
  'programs/data.json': '{ "a": 1 }\n',
  'programs/imports.mjs': `import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";
import { a } from "./require.cjs";
import all from "./require.cjs";
import cycle from "./cycle-a.cjs";
console.log(a, all.a, cycle.name, cycle.other.name, createRequire(import.meta.url)("./require.cjs") === all);
console.log(execFileSync(process.execPath, ["-p", "2 + 2"], { encoding: "utf8" }).trim());
`,
  'programs/cycle-a.cjs': 'exports.name = "a"; exports.other = require("./cycle-b.cjs");\n',
  'programs/cycle-b.cjs': 'exports.name = "b" + require("./cycle-a.cjs").name;\n',
  'programs/dynamic.cjs': `import("node:test").then(({ test }) => console.log(typeof test, typeof test.mock.fn))
  .then(() => import("./cycle-a.cjs")).then((module) => console.log(module.default.other.name));
`,
  'programs/worker.mjs': `import { Worker, isMainThread } from "node:worker_threads";
import { fileURLToPath } from "node:url";
if (isMainThread) new Worker(fileURLToPath(import.meta.url), { execArgv: [] }).on("exit", (code) => console.log("exit", code));
else console.log("in a worker");
`,
  'checks/common.test.cjs': `const { describe, it, test } = require("node:test");
const assert = require("node:assert");
const strict = require("assert/strict");
const { later, pick } = require("../src/pick.cjs");
test("both", () => { assert.equal(pick(1, 1), "both"); });
test("later", async () => { assert.match(await later(2), /both/); });
test("in turn", async (t) => { await t.test("inner", async () => { strict.match(await later(0), /none/); }); });
describe("a suite", () => { it("holds a test", () => { strict.doesNotMatch(pick(1), /both/); }); });
test("assertions of the context", (t) => { (t.assert ?? assert).match(pick(0), /none/); });
test("a rejection", async () => { await assert.rejects(Promise.reject(new Error("x")), (error) => { assert.match(error.message, /x/); return true; }); });
test("no rejection", async () => { await assert.rejects(Promise.resolve(1), TypeError, "of mine"); });
test("an unwanted rejection", async () => { await strict.doesNotReject(Promise.reject(new Error("boom")), "of mine"); });
test("no exception", () => { assert.throws(() => {}, TypeError, "of mine"); });
test("a wrong match", () => { assert.match("abc", /z/); });
test("an unwanted match", () => { strict.doesNotMatch("abc", /b/, "of mine"); });
`,
  'checks/modules.test.mjs': `import test, { describe, it, mock } from "node:test";
import assert, { match } from "node:assert/strict";
import { sum } from "../src/sum.mjs";
import common from "../src/pick.cjs";
test("a sum", () => { assert.equal(sum([1, null, 3]), 5); });
test("a large sum", () => { match(sum([5, 5]), /^a$/); });
describe("a suite of modules", () => { it("shares the module", () => { assert.equal(common.pick(0), "none"); }); });
test("a mock", () => { const twice = mock.fn((value) => value * 2); assert.equal(twice(2), 4); });
test("a wrong sum", () => { assert.equal(sum([1]), 2); });
`,
};
const programs = ['require.cjs', 'imports.mjs', 'dynamic.cjs', 'worker.mjs'].map((name) => `programs/${name}`);
const tests = ['checks/common.test.cjs', 'checks/modules.test.mjs'];

const work = mkdtempSync(join(realpathSync.native(tmpdir()), 'supercov-node-versions-'));
process.on('exit', () => {
  if (!process.env.KEEP) rmSync(work, { recursive: true, force: true });
});

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: 'utf8', timeout: 180_000, maxBuffer: 64 << 20, ...options });
  if (result.error) throw result.error;
  return result;
}

/** The directory that has this version's `node`. */
function installed(version) {
  if (version === process.versions.node) return dirname(process.execPath);
  const directory = join(work, `node-${version}`);
  const node = join(directory, 'package', 'bin');
  if (!existsSync(node)) {
    mkdirSync(directory);
    const name = `${process.platform === 'darwin' && process.arch === 'arm64' ? 'node-bin' : 'node'}-${windows ? 'win' : process.platform}-${process.arch}@${version}`;
    const packed = run('npm', ['pack', '--silent', name], { cwd: directory, shell: windows });
    assert.equal(packed.status, 0, `npm pack ${name}: ${packed.stderr}`);
    const archive = packed.stdout.trim().split('\n').at(-1);
    const unpacked = run('tar', ['-xzf', archive], { cwd: directory });
    assert.equal(unpacked.status, 0, `${archive}: ${unpacked.stderr}`);
  }
  return node;
}

/** What a run of the project under one Node prints, and what it holds if measured. */
function outcome(version, measured) {
  const bin = installed(version);
  const project = join(work, `project-${version}-${measured ? 'measured' : 'plain'}`);
  for (const [file, text] of Object.entries(files)) {
    mkdirSync(dirname(join(project, file)), { recursive: true });
    writeFileSync(join(project, file), text);
  }
  const env = { ...process.env, PATH: `${bin}${delimiter}${process.env.PATH}` };
  for (const name of Object.keys(env)) if (/^(?:SUPERCOV_|NODE_)/.test(name)) delete env[name];
  const node = (args) => measured
    ? run(binary, ['--', 'node', ...args], { cwd: project, env })
    : run('node', args, { cwd: project, env });
  const printed = {};
  for (const program of programs) {
    const { status, stdout } = node([program]);
    printed[program] = { status, lines: stdout.split(/\r?\n/).filter((line) => line && !/^\[(?:coverage|supercov)\]/.test(line)) };
  }
  for (const file of tests) {
    const { status, stdout, stderr } = node(['--test', '--test-reporter=tap', file]);
    // Each test's result and the first lines of what failed it.
    printed[file] = { status, lines: stdout.split(/\r?\n/).map((line) => line.trim())
      .filter((line) => /^(?:not )?ok \d|^error: |^(?:Missing expected|Got unwanted|Actual message|The input)/.test(line)) };
    if (measured) printed[file].run = held(project, env, stderr);
  }
  return printed;
}

/** The newest run's coverage and tests, but for what differs from run to run. */
function held(project, env, stderr) {
  const ask = (...args) => {
    const answer = run(binary, ['runs', 'latest', ...args, '--json'], { cwd: project, env });
    assert.equal(answer.status, 0, `runs latest ${args.join(' ')}: ${answer.stdout}${answer.stderr}\n${stderr}`);
    return JSON.parse(answer.stdout).data;
  };
  const { coverage, coverageByKind, testAttribution, testOutcomes, tests: count } = ask();
  const gaps = Object.keys(files).filter((file) => file.startsWith('src/')).map((file) => ask('file', file)).map(({ run: _run, ...rest }) => rest);
  // Next steps name the run.
  return JSON.parse(JSON.stringify({ count, coverage, coverageByKind, gaps, testAttribution, testOutcomes }).replace(/run_[0-9a-f]+/g, 'run'));
}

const reference = outcome(process.versions.node, true);
const failures = [];
for (const version of [process.versions.node, ...versions]) {
  const plain = outcome(version, false);
  const measured = version === process.versions.node ? reference : outcome(version, true);
  const wrong = [];
  for (const [file, { run: holds, ...printed }] of Object.entries(measured)) {
    for (const [what, actual, expected] of [['prints', printed, plain[file]], ['the run holds', holds, reference[file].run]]) {
      try {
        assert.deepEqual(actual, expected);
      } catch (error) {
        wrong.push(`${file}, ${what}: ${error.message}`);
      }
    }
  }
  console.log(`node ${version}: ${wrong.length ? 'DIFFERS' : 'as without Supercov, and the same coverage'}`);
  for (const difference of wrong) console.log(difference.split('\n', 80).map((line) => `  ${line}`).join('\n'));
  if (wrong.length) failures.push(version);
}
if (failures.length) {
  console.error(`failed on Node ${failures.join(', ')}`);
  process.exit(1);
}
