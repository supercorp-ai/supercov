import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";

// `send`, as Express uses it, down to its check for a hidden file: a name in
// the path that starts with a dot.
const SEND = [
  '"use strict";',
  "const { normalize, sep } = require('path');",
  "module.exports = (path) => containsDotFile(normalize(path).split(sep)) ? 404 : 200;",
  "function containsDotFile (parts) {",
  "  for (const part of parts) if (part.length > 1 && part[0] === '.') return true;",
  "  return false;",
  "}",
  "// the last line has no end",
].join("\n");

// What Jest's runtime does with a module: reads it through `transformFile`
// and compiles that itself. Written as Jest 29 exports it, and as Jest 26 did.
const jestRuntime = (exported) => [
  "const { readFileSync } = require('fs');",
  "class Runtime {",
  "  transformFile(filename, options) { return options.raw ? '' : readFileSync(filename, 'utf8'); }",
  "  requireModule(filename) {",
  "    const module = { exports: {} };",
  "    new Function('module', 'require', this.transformFile(filename, {}))(module, require);",
  "    return module.exports;",
  "  }",
  "}",
  exported,
].join("\n");

// From 30.4 it reads through a cache of its own, of a class it does not export.
const cachedJestRuntime = [
  "const { readFileSync } = require('fs');",
  "class TransformCache { transform(filename, options) { return readFileSync(filename, 'utf8'); } }",
  "class Runtime {",
  "  constructor() { this.transformCache = new TransformCache(); }",
  "  requireInternalModule(filename) { return this.requireModule(filename); }",
  "  requireModule(filename) {",
  "    const module = { exports: {} };",
  "    new Function('module', 'require', this.transformCache.transform(filename, {}))(module, require);",
  "    return module.exports;",
  "  }",
  "  async unstable_importModule(filename) { return this.requireModule(filename); }",
  "}",
  "exports.default = Runtime;",
].join("\n");

function project(t, name = "app") {
  const top = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-send-")));
  t.after(() => rmSync(top, { recursive: true, force: true }));
  const root = resolve(top, name);
  const copy = resolve(root, ".supercov/workspaces/workspace/app");
  const write = (file, contents) => {
    mkdirSync(dirname(resolve(copy, file)), { recursive: true });
    writeFileSync(resolve(copy, file), contents);
  };
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(copy, ".supercov/node_modules"), { recursive: true });
  write("node_modules/send/index.js", SEND);
  write("node_modules/jest-runtime/build/index.js", jestRuntime("exports.default = Runtime;"));
  write("node_modules/jest-runtime-26/node_modules/jest-runtime/build/index.js", jestRuntime("module.exports = Runtime;"));
  write("node_modules/jest-runtime-30/node_modules/jest-runtime/build/index.js", cachedJestRuntime);
  const loaders = {
    "require.cjs": "const send = require('send');",
    "import.mjs": "import send from 'send';",
    "jest.cjs": "const send = new (require('jest-runtime/build/index.js').default)().requireModule(require.resolve('send'));",
    "jest-26.cjs": "const send = new (require('jest-runtime-26/node_modules/jest-runtime/build/index.js'))().requireModule(require.resolve('send'));",
    // The second runtime of a worker, and one whose first module is internal.
    "jest-30.cjs": "const Runtime = require('jest-runtime-30/node_modules/jest-runtime/build/index.js').default; new Runtime().requireInternalModule(require.resolve('send')); const send = new Runtime().requireModule(require.resolve('send'));",
  };
  for (const [file, load] of Object.entries(loaders))
    write(file, `${load}\nconsole.log(JSON.stringify(process.argv.slice(2).map((path) => send(path))));\n`);
  return { top, root, copy, files: Object.keys(loaders) };
}

function sent({ root, copy }, file, paths, environment) {
  const result = spawnSync(process.execPath, [
    `--import=${pathToFileURL(resolve(copy, ".supercov/node_modules/register.mjs")).href}`,
    resolve(copy, file),
    ...paths,
  ], {
    cwd: copy, encoding: "utf8", timeout: 15000,
    env: { ...process.env, SUPERCOV_PROJECT_ROOT: copy, SUPERCOV_SOURCE_PROJECT_ROOT: root, ...environment },
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  return JSON.parse(result.stdout);
}

test("a file of the copy is sent as the project's own is", t => {
  // Every `res.sendFile(path.join(__dirname, ...))` was a 404: 55 of
  // Express's own tests failed under Supercov.
  const at = project(t);
  const paths = [
    resolve(at.copy, "public/index.html"),
    resolve(at.copy, "public/.env"),
    resolve(at.copy, ".git/config"),
    resolve(at.top, "elsewhere.txt"),
    resolve(at.top, ".elsewhere/file.txt"),
    "public/index.html",
    "public/.env",
  ];
  for (const file of at.files)
    assert.deepEqual(sent(at, file, paths), [200, 404, 404, 200, 404, 200, 404], file);
});

test("a project that lies in a hidden directory is refused as it is without Supercov", t => {
  const at = project(t, ".hidden");
  for (const file of at.files)
    assert.deepEqual(sent(at, file, [resolve(at.copy, "public/index.html")]), [404], file);
});

test("a process that runs in no copy loads send as it is", t => {
  const at = project(t);
  const paths = [resolve(at.copy, "public/index.html"), resolve(at.root, "public/index.html")];
  assert.deepEqual(sent(at, "require.cjs", paths, { SUPERCOV_PROJECT_ROOT: at.root }), [404, 200]);
});
