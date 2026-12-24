import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";

// Jest's runtime down to how it loads a module: read through `transformFile`
// and run in the test file's own context, one per test file.
const RUNTIME = `
const { readFileSync } = require("fs");
const { dirname, resolve } = require("path");
const vm = require("vm");
exports.default = class Runtime {
  constructor() { this.context = vm.createContext({}); this.modules = new Map(); }
  transformFile(filename, options) { return readFileSync(filename, "utf8"); }
  load(filename, options) {
    if (!this.modules.has(filename)) {
      const module = { exports: {} };
      this.modules.set(filename, module);
      const local = (request) => request.startsWith(".")
        ? this.load(resolve(dirname(filename), request.endsWith(".js") ? request : request + ".js"), options)
        : require(request);
      const wrapper = "(function (module, exports, require) {" + this.transformFile(filename, options) + "\\n})";
      vm.runInContext(wrapper, this.context, { filename })(module, module.exports, local);
    }
    return this.modules.get(filename).exports;
  }
};
`;

// Two test files of one worker, each asking its own source-map library where
// a position of two files is, and what of the answers they share.
const ENTRY = `
const { default: Runtime } = require("jest-runtime/build/index.js");
const library = require.resolve("source-map/lib/source-map-consumer.js");
const map = (count, name) => ({
  version: 3, names: [], sources: [name],
  // A segment a line, each one column and one line further.
  mappings: "AAAA;" + "CACC;".repeat(count - 1),
});
const ask = (options, content) => {
  const { SourceMapConsumer } = new Runtime().load(library, options);
  const consumer = new SourceMapConsumer(content);
  const places = [1, 2, 5].map((line) => consumer.originalPositionFor({ line, column: 9 }));
  const back = consumer.generatedPositionFor({ source: content.sources[0], line: 3, column: 2 });
  return { places, back, mappings: consumer._generatedMappings, consumer };
};
const internal = { isInternalModule: true };
const first = ask(internal, map(9, "a.js")), again = ask(internal, map(9, "a.js"));
const other = ask(internal, map(7, "b.js"));
const imported = ask({ isInternalModule: false }, map(9, "a.js"));
const answers = ({ places, back }) => ({ places, back });
// More than a worker keeps: the first file's goes.
const large = Array.from({ length: 5 }, (_, at) => ask(internal, map(120000 + at, "large.js")));
const after = ask(internal, map(9, "a.js"));
let broken;
try { ask(internal, { version: 3, names: [], sources: ["a.js"], mappings: "AA" }); } catch (error) { broken = error.message; }
console.log(JSON.stringify({
  first: answers(first), again: answers(again), other: answers(other), imported: answers(imported), after: answers(after),
  shared: first.mappings === again.mappings,
  apart: first.mappings !== other.mappings && first.mappings !== imported.mappings,
  ours: first.mappings instanceof Array,
  theirs: imported.mappings instanceof Array,
  dropped: after.mappings !== first.mappings,
  large: large.map(({ mappings }) => mappings.length),
  broken,
}));
`;

test("the test files of a Jest worker share what a source map parses to", t => {
  // Each parsed every measured file's map again as soon as `toThrow` read an
  // error's stack.
  const root = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-jest-maps-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const write = (file, contents) => {
    mkdirSync(dirname(resolve(root, file)), { recursive: true });
    writeFileSync(resolve(root, file), contents);
  };
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(root, ".supercov/node_modules"), { recursive: true });
  cpSync(resolve(import.meta.dirname, "../../node_modules/source-map"), resolve(root, "node_modules/source-map"), { recursive: true });
  write("node_modules/jest-runtime/build/index.js", RUNTIME);
  write("entry.cjs", ENTRY);
  const run = (options) => {
    const result = spawnSync(process.execPath, [...options, resolve(root, "entry.cjs")], { cwd: root, encoding: "utf8", timeout: 60000 });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    return JSON.parse(result.stdout);
  };
  const plain = run([]);
  const kept = run([`--import=${pathToFileURL(resolve(root, ".supercov/node_modules/register.mjs")).href}`]);
  for (const answer of ["first", "again", "other", "imported", "after", "large", "broken"])
    assert.deepEqual(kept[answer], plain[answer], answer);
  assert.equal(plain.shared, false);
  assert.equal(kept.shared, true);
  assert.equal(kept.apart, true);
  // Held out of the test files' contexts, except for a library a test imports.
  assert.equal(kept.ours, true);
  assert.equal(kept.theirs, false);
  assert.equal(kept.dropped, true);
  assert.equal(plain.first.places[2].line, 5);
  assert.match(plain.broken, /no line and column/);
});
