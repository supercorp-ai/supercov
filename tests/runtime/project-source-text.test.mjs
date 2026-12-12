import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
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

const run = (copy, args, env = {}) => spawnSync(process.execPath, [`--import=${resolve(copy, ".supercov/node_modules/register.mjs")}`, ...args], {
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

test("a file a tool of the command wrote to is looked at as it is now", t => {
  const { copy } = project(t);
  const cache = resolve(copy, ".supercov/evidence/compile-cache-run_test");
  mkdirSync(cache, { recursive: true });
  // Kept lengths say nothing of a file written since.
  const kept = `authored-lengths-${createHash("sha256").update(JSON.stringify(["assets/widget.js"])).digest("hex").slice(0, 32)}.json`;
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

test("sandbox lookup reads only same-size candidates and compares their full text", t => {
  const { copy, authored } = project(t);
  const modules = resolve(copy, ".supercov/node_modules");
  const files = ["assets/missing.js", "assets/widget.js", "assets/other.js", "assets/large.js"];
  writeFileSync(resolve(modules, "authored-sources.json"), JSON.stringify(files));
  const other = authored.replace("authored", "café123");
  assert.equal(Buffer.byteLength(other), Buffer.byteLength(authored));
  writeFileSync(resolve(modules, ".authored/assets/other.js"), other);
  writeFileSync(resolve(modules, ".authored/assets/large.js"), authored.repeat(3));
  writeFileSync(resolve(copy, "assets/other.js"), "void globalThis.__SUPERCOV_DIRECT_RUNTIME__; window.label = 'other';");
  writeFileSync(resolve(copy, "trace.cjs"), `
    const fs = require("node:fs");
    const path = require("node:path");
    const read = fs.readFileSync;
    globalThis.reads = [];
    fs.readFileSync = function (file, ...args) {
      if (String(file).includes(".authored")) reads.push(path.basename(file));
      return read.call(this, file, ...args);
    };
    require("node:module").syncBuiltinESMExports();
  `);
  const code = `
    globalThis.__SUPERCOV_DIRECT_RUNTIME__ = { registerProbeV2: () => "probe" };
    const vm = require("node:vm");
    const labels = ${JSON.stringify([other, authored, authored.replace("authored", "unlisted"), other])}.map(text => {
      const window = {};
      vm.runInNewContext(text, { window });
      return window.label;
    });
    process.stdout.write(JSON.stringify({ labels, reads }));
  `;
  const env = { SUPERCOV_COMPILE_CACHE: resolve(copy, ".supercov/evidence/compile-cache-test") };
  for (let attempt = 0; attempt < 2; attempt++) {
    const result = run(copy, ["--require=./trace.cjs", "-e", code], env);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout), {
      labels: ["other", "instrumented", "unlisted", "other"],
      reads: ["widget.js", "other.js"],
    });
  }
});
