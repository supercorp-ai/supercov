import assert from "node:assert/strict";
import { mkdtempSync, realpathSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import test from "node:test";

import { loadSync } from "../../runtime/javascript/resolve-loader.mjs";

// A server's runtime rescans the CommonJS module cache for modules it has not
// seen only when the load hook's count moved. Built-ins never enter that cache,
// so they must not move the count; every other load must.
test("only a load that can add to the module cache moves the count", () => {
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-loads-"));
  const file = resolve(directory, "a.cjs");
  writeFileSync(file, "module.exports = 1;\n");
  const require = createRequire(import.meta.url);
  require("node:path");
  require("node:fs");
  assert.ok(
    Object.keys(require.cache).every((key) => !key.startsWith("node:") && key !== "path" && key !== "fs"),
    "a built-in is never an entry of the CommonJS cache",
  );
  const next = (url) => ({ format: url.startsWith("node:") ? "builtin" : "commonjs", source: url.startsWith("node:") ? null : "module.exports = 1;\n", shortCircuit: true });
  const require_ = { conditions: ["require"] };
  delete globalThis.__SUPERCOV_MODULE_LOADS__;
  loadSync("node:path", require_, next);
  loadSync("node:fs", require_, next);
  assert.equal(globalThis.__SUPERCOV_MODULE_LOADS__, undefined);
  loadSync(pathToFileURL(file).href, require_, next);
  assert.equal(globalThis.__SUPERCOV_MODULE_LOADS__, 1);
  loadSync(pathToFileURL(file).href, { conditions: ["import"] }, next);
  assert.equal(globalThis.__SUPERCOV_MODULE_LOADS__, 2);
  loadSync("node:url", require_, next);
  assert.equal(globalThis.__SUPERCOV_MODULE_LOADS__, 2);
  delete globalThis.__SUPERCOV_MODULE_LOADS__;
});

test("a required module sees the import redirects and later loaders in registration order", async () => {
  const { registerHooks } = await import("node:module");
  if (typeof registerHooks !== "function") return;
  const { spawnSync } = await import("node:child_process");
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-loads-"));
  const register = new URL("../../runtime/javascript/register.mjs", import.meta.url);
  writeFileSync(resolve(directory, "child.cjs"), "module.exports = globalThis.__SUPERCOV_MODULE_LOADS__;");
  writeFileSync(resolve(directory, "esm.js"), "import assert from 'node:assert'; export default assert;");
  writeFileSync(resolve(directory, "package.json"), '{"type":"module"}');
  writeFileSync(resolve(directory, "bridge.cjs"), "module.exports = import('node:assert');");
  writeFileSync(resolve(directory, "fail.cjs"), "throw Error('load failed');");
  writeFileSync(resolve(directory, "main.cjs"), `
    const { registerHooks, createRequire } = require("node:module");
    const native = createRequire(__dirname + "/node_modules/dependency/index.js")("node:assert");
    const check = native.strict;
    const start = globalThis.__SUPERCOV_MODULE_LOADS__ ?? 0;
    const imported = require("./bridge.cjs");
    check.ok(globalThis.__SUPERCOV_MODULE_LOADS__ > start);
    check.throws(() => require("./fail.cjs"), /load failed/);
    if (process.features.require_module) check.notEqual(require("./esm.js").default, native);
    const events = [];
    registerHooks({load(url, context, next) {
      if (url.endsWith("child.cjs")) events.push("outer");
      return next(url, context);
    }});
    registerHooks({load(url, context, next) {
      if (url.endsWith("child.cjs")) events.push("inner");
      return next(url, context);
    }});
    require("./child.cjs");
    check.deepEqual(events, ["inner","outer"]);
    imported.then(m => check.notEqual(m.default, native));
  `);
  const result = spawnSync(process.execPath, ["--import=" + register, "main.cjs"], {
    cwd: directory, encoding: "utf8", timeout: 15000,
    env: { ...process.env, SUPERCOV_CJS_INTERCEPT: "1", SUPERCOV_PROJECT_ROOT: realpathSync(directory) },
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
});
