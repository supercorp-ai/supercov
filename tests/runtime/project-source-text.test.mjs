import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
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

const run = (copy, args) => spawnSync(process.execPath, [`--import=${resolve(copy, ".supercov/node_modules/register.mjs")}`, ...args], {
  cwd: copy, encoding: "utf8", timeout: 15000,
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
