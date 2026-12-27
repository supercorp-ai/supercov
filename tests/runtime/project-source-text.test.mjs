import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";

// A copy as a run lays it out: a measured browser script rewritten with its
// runtime loader, the text its author wrote beside the runtime, and readers
// of it in a test, in measured application code and in a tool.
function project(t) {
  const root = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-source-text-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const copy = resolve(root, ".supercov/workspaces/workspace/app");
  const write = (file, contents) => {
    mkdirSync(dirname(resolve(copy, file)), { recursive: true });
    writeFileSync(resolve(copy, file), contents);
  };
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(copy, ".supercov/node_modules"), { recursive: true });
  const authored = "window.label = 'authored';\n";
  write("assets/widget.js", "var __supercovRegisterProbeV2_x = globalThis.__SUPERCOV_DIRECT_RUNTIME__.registerProbeV2;\nwindow.label = 'instrumented';\n");
  write(".supercov/node_modules/.authored/assets/widget.js", authored);
  write(".supercov/node_modules/authored-sources.json", JSON.stringify(["assets/widget.js"]));
  // Measured application code that serves the script.
  write("src/server.cjs", "var __supercovRegisterProbeV2_y;\nconst fs = require('node:fs');\nmodule.exports = (file) => fs.readFileSync(file, 'utf8');\n");
  write("node_modules/bundler/index.cjs", "const fs = require('node:fs');\nmodule.exports = (file) => fs.readFileSync(file, 'utf8');\n");
  // A server of the project's own, outside any test directory.
  write("server.cjs", "const fs = require('node:fs');\nmodule.exports = (file) => fs.readFileSync(file, 'utf8');\n");
  // A helper that runs the script in a sandbox, for a test.
  write("scripts/harness.cjs", "const fs = require('node:fs');\nconst vm = require('node:vm');\nmodule.exports = (file) => { const window = {}; vm.runInNewContext(fs.readFileSync(file, 'utf8'), { window }); return window.label; };\n");
  write("test/read.cjs", `
    const fs = require("node:fs");
    const vm = require("node:vm");
    const file = require("node:path").resolve(__dirname, "../assets/widget.js");
    (async () => {
      const text = fs.readFileSync(file, "utf8");
      const window = {};
      const runtime = { registerProbeV2: () => "probe" };
      globalThis.__SUPERCOV_DIRECT_RUNTIME__ = runtime;
      vm.runInNewContext(text, { window });
      process.stdout.write(JSON.stringify({
        test: text,
        promised: await fs.promises.readFile(file, "utf8"),
        callback: await new Promise((done) => fs.readFile(file, "utf8", (_, value) => done(value))),
        served: require("../src/server.cjs")(file),
        ownServer: require("../server.cjs")(file),
        harnessed: require("../scripts/harness.cjs")(file),
        bundled: require("../node_modules/bundler/index.cjs")(file),
        sandboxed: window.label,
      }));
    })();
  `);
  return { copy, authored };
}

const run = (copy, args, env = {}) => spawnSync(process.execPath, [`--import=${pathToFileURL(resolve(copy, ".supercov/node_modules/register.mjs")).href}`, ...args], {
  cwd: copy, encoding: "utf8", timeout: 15000, env: { ...process.env, ...env },
});

test("a test file reads a measured file as written; servers, helpers and tools read the copy", t => {
  const { copy, authored } = project(t);
  const result = run(copy, ["test/read.cjs"]);
  assert.equal(result.status, 0, result.stderr);
  const seen = JSON.parse(result.stdout);
  assert.equal(seen.test, authored);
  assert.equal(seen.promised, authored);
  assert.equal(seen.callback, authored);
  assert.match(seen.served, /instrumented/);
  assert.match(seen.ownServer, /instrumented/);
  // A helper reads the copy and runs it in a sandbox with the runtime there.
  assert.equal(seen.harnessed, "instrumented");
  assert.match(seen.bundled, /instrumented/);
  // The file's text run in a sandbox runs as the copy, with the runtime.
  assert.equal(seen.sandboxed, "instrumented");
});

// TypeScript reads for whoever calls it: a test that compiles the project's
// sources, whose errors it asks for, or a tool that runs the code it makes. A
// file lies as deep in its stack as files import each other.
test("TypeScript reads a measured file as written for a test that calls it, and the copy for anyone else", t => {
  const { copy, authored } = project(t);
  const files = {
    "node_modules/typescript/lib/typescript.js": `
      const { readFileSync } = require("node:fs");
      exports.sys = { readFile: (file) => readFileSync(file, "utf8") };
      exports.read = (file, host = exports.sys, depth = 0) => depth === 0 ? host.readFile(file) : exports.read(file, host, depth - 1);
      exports.load = (file) => require(file);
    `,
    "node_modules/typescript/package.json": '{"main":"lib/typescript.js"}',
    "node_modules/bundler/typed.cjs": `
      const ts = require("typescript");
      exports.read = (file, depth) => ts.read(file, ts.sys, depth);
      exports.host = { readFile: (file) => ts.sys.readFile(file) };
    `,
    "scripts/typed.cjs": 'const ts = require("typescript");\nmodule.exports = (file) => ts.read(file, ts.sys, 300);\n',
    "test/typed.cjs": `
      const ts = require("typescript");
      const { host, read } = require("../node_modules/bundler/typed.cjs");
      const file = require("node:path").resolve(__dirname, "../assets/widget.js");
      global.window = {};
      global.__SUPERCOV_DIRECT_RUNTIME__ = { registerProbeV2: () => "probe" };
      ts.load(file);
      process.stdout.write(JSON.stringify({
        test: [ts.read(file), ts.read(file, ts.sys, 3), ts.read(file, ts.sys, 300)],
        others: [read(file), read(file, 300), ts.read(file, host, 300), require("../scripts/typed.cjs")(file), new Function("ts", "file", "return ts.read(file)")(ts, file)],
        loaded: window.label,
      }));
    `,
  };
  for (const [file, text] of Object.entries(files)) {
    mkdirSync(dirname(resolve(copy, file)), { recursive: true });
    writeFileSync(resolve(copy, file), text);
  }
  const result = run(copy, ["test/typed.cjs"]);
  assert.equal(result.status, 0, result.stderr);
  const seen = JSON.parse(result.stdout);
  assert.deepEqual(seen.test, [authored, authored, authored]);
  assert.equal(seen.others.length, 5);
  for (const text of seen.others)
    assert.match(text, /instrumented/);
  assert.equal(seen.loaded, "instrumented");
});

// Node's module loader reads what a test requires a few frames below the test:
// taken for the test's own read, the file ran as its author wrote it and
// nothing of it was measured.
test("what a test file requires or imports is the copy", t => {
  const { copy } = project(t);
  const written = { "src/value.cjs": "module.exports = 'WHICH';\n", "src/value.mjs": "export default 'WHICH';\n" };
  for (const [file, text] of Object.entries(written)) {
    writeFileSync(resolve(copy, file), text.replace("WHICH", "instrumented"));
    mkdirSync(resolve(copy, ".supercov/node_modules/.authored/src"), { recursive: true });
    writeFileSync(resolve(copy, ".supercov/node_modules/.authored", file), text.replace("WHICH", "authored"));
  }
  writeFileSync(resolve(copy, ".supercov/node_modules/authored-sources.json"), JSON.stringify(Object.keys(written)));
  writeFileSync(resolve(copy, "test/load.cjs"), `
    const { readFileSync } = require("node:fs");
    const required = require("../src/value.cjs");
    const text = readFileSync(require.resolve("../src/value.cjs"), "utf8");
    import("../src/value.mjs").then((module) => process.stdout.write(JSON.stringify({ required, text, imported: module.default })));
  `);
  const result = run(copy, ["test/load.cjs"]);
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(JSON.parse(result.stdout), { required: "instrumented", text: "module.exports = 'authored';\n", imported: "instrumented" });
});

test("a syntax check of a file with an inline map passes with source maps on", t => {
  const { copy } = project(t);
  const map = Buffer.from(JSON.stringify({ version: 3, sources: ["a.js"], names: [], mappings: "AAAA" })).toString("base64");
  writeFileSync(resolve(copy, "assets/mapped.js"), `var x = 1;\n//# sourceMappingURL=data:application/json;base64,${map}\n`);
  const result = run(copy, ["--enable-source-maps", "--check", "assets/mapped.js"]);
  assert.equal(result.status, 0, result.stderr);
});

// The lengths of the measured files' text are worked out by the first
// process that runs text in a sandbox and kept beside the run's compiled
// code; the processes after it read them there.
test("the measured files' lengths are worked out once a run and read by later processes", t => {
  const { copy, authored } = project(t);
  const cache = resolve(copy, ".supercov/evidence/compile-cache-run_test");
  const first = run(copy, ["test/read.cjs"], { SUPERCOV_COMPILE_CACHE: cache });
  assert.equal(first.status, 0, first.stderr);
  assert.equal(JSON.parse(first.stdout).sandboxed, "instrumented");
  const kept = readdirSync(cache).filter((name) => name.startsWith("authored-lengths-"));
  assert.equal(kept.length, 1);
  assert.deepEqual(JSON.parse(readFileSync(resolve(cache, kept[0]), "utf8")), [Buffer.byteLength(authored)]);
  // A later process takes the kept lengths: with none that match, the text
  // runs as it was given.
  writeFileSync(resolve(cache, kept[0]), "[]");
  const later = run(copy, ["test/read.cjs"], { SUPERCOV_COMPILE_CACHE: cache });
  assert.equal(later.status, 0, later.stderr);
  assert.equal(JSON.parse(later.stdout).sandboxed, "authored");
  // Kept lengths that cannot be read are worked out again.
  writeFileSync(resolve(cache, kept[0]), "not json");
  const unreadable = run(copy, ["test/read.cjs"], { SUPERCOV_COMPILE_CACHE: cache });
  assert.equal(unreadable.status, 0, unreadable.stderr);
  assert.equal(JSON.parse(unreadable.stdout).sandboxed, "instrumented");
});

test("a source the command made again is what a test reads, and one it removed is gone", t => {
  const { copy, authored } = project(t);
  const file = resolve(copy, "assets/widget.js");
  const { length } = readFileSync(file);
  writeFileSync(resolve(copy, ".supercov/node_modules/authored-sizes.json"), JSON.stringify([length, length]));
  const seen = () => {
    const result = run(copy, ["test/read.cjs"]);
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout);
  };
  assert.equal(seen().test, authored);
  const made = "window.label = 'made again';\n";
  writeFileSync(file, made);
  const { harnessed, sandboxed, ...texts } = seen();
  assert.deepEqual(texts, { test: made, promised: made, callback: made, served: made, ownServer: made, bundled: made });
  assert.deepEqual([harnessed, sandboxed], ["made again", "made again"]);
  rmSync(file);
  assert.match(run(copy, ["test/read.cjs"]).stderr, /ENOENT/);
});

test("a file a tool of the command wrote to is looked at as it is now", t => {
  const { copy } = project(t);
  const cache = resolve(copy, ".supercov/evidence/compile-cache-run_test");
  assert.equal(run(copy, ["test/read.cjs"], { SUPERCOV_COMPILE_CACHE: cache }).status, 0);
  const [kept] = readdirSync(cache).filter((name) => name.startsWith("authored-lengths-"));
  // Kept lengths say nothing of a file written since.
  writeFileSync(resolve(cache, kept), "[]");
  const changed = "window.label = 'changed by a tool';\n";
  mkdirSync(resolve(copy, ".supercov/node_modules/.changed/assets"), { recursive: true });
  writeFileSync(resolve(copy, ".supercov/node_modules/.changed/assets/widget.js"), changed);
  const result = run(copy, ["test/read.cjs"], { SUPERCOV_COMPILE_CACHE: cache });
  assert.equal(result.status, 0, result.stderr);
  const seen = JSON.parse(result.stdout);
  assert.equal(seen.test, changed);
  assert.equal(seen.sandboxed, "instrumented");
  assert.deepEqual(readdirSync(cache).filter((name) => name.startsWith("authored-lengths-")), [kept]);
  assert.equal(readFileSync(resolve(cache, kept), "utf8"), "[]");
});

test("without a compile cache the lengths are worked out in each process", t => {
  const { copy } = project(t);
  const result = run(copy, ["test/read.cjs"], { SUPERCOV_COMPILE_CACHE: "" });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(JSON.parse(result.stdout).sandboxed, "instrumented");
});

test("a package's read maps no stack, and a test compiled into node_modules is known by its map", t => {
  const { copy, authored } = project(t);
  mkdirSync(resolve(copy, "node_modules/.cache/tool"), { recursive: true });
  // What a tool compiled test/read.cjs to, mapped back to it as source-map-support does.
  writeFileSync(resolve(copy, "node_modules/.cache/tool/out.cjs"), "const fs = require('node:fs');\nmodule.exports = (file) => fs.readFileSync(file, 'utf8');\n");
  writeFileSync(resolve(copy, "count.cjs"), `
    const { join, resolve } = require("node:path");
    const file = resolve(__dirname, "assets/widget.js");
    const bundler = require("./node_modules/bundler/index.cjs");
    const compiled = require("./node_modules/.cache/tool/out.cjs");
    let formatted = 0;
    const mapped = (error, frames) => {
      formatted += 1;
      return [error, ...frames.map((frame) => "    at " + String(frame).replace(join("node_modules/.cache/tool/out.cjs"), join("test/read.cjs")))].join("\\n");
    };
    Error.prepareStackTrace = mapped;
    const read = (reader, path) => { formatted = 0; const text = reader(path); return { text, formatted }; };
    const seen = {
      bundled: read(bundler, file),
      dotted: read(bundler, resolve(__dirname, "assets") + "/../assets/widget.js"),
      compiled: read(compiled, file),
      evaluated: read((path) => eval("require('node:fs').readFileSync(path, 'utf8')"), file),
      kept: Error.prepareStackTrace === mapped,
    };
    delete Error.prepareStackTrace;
    const own = Object.hasOwn(Error, "prepareStackTrace");
    bundler(file);
    seen.absent = Object.hasOwn(Error, "prepareStackTrace") === own;
    process.stdout.write(JSON.stringify(seen));
  `);
  const result = run(copy, ["count.cjs"]);
  assert.equal(result.status, 0, result.stderr);
  const seen = JSON.parse(result.stdout);
  assert.match(seen.bundled.text, /instrumented/);
  assert.equal(seen.bundled.formatted, 0);
  assert.match(seen.dotted.text, /instrumented/);
  assert.equal(seen.compiled.text, authored);
  assert.match(seen.evaluated.text, /instrumented/);
  assert.equal(seen.kept, true);
  assert.equal(seen.absent, true);
});
