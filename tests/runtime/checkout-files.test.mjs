import assert from "node:assert/strict";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";

// Each module says which file it is.
const MODULE = "export const file = import.meta.filename ?? new URL(import.meta.url).pathname;\n";
const COMMONJS = "exports.file = __filename;\n";
const LOAD = `
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
const require = createRequire(import.meta.url);
const found = [];
for (const file of process.argv.slice(2))
  found.push((file.endsWith(".cjs") ? require(file) : await import(pathToFileURL(file).href)).file);
console.log(JSON.stringify(found));
`;

/**
 * A repository in a directory of its own, `packages/own` of which is run in a
 * copy, or which is run in one itself; and what is there: in the checkout, in
 * both, or in the copy as a link.
 */
function repository(t, project, { only = [], both = [], linked = [] }) {
  const top = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-checkout-")));
  t.after(() => rmSync(top, { recursive: true, force: true }));
  const tree = resolve(top, "all");
  const root = resolve(tree, project);
  const around = resolve(root, ".supercov/workspaces/workspace/all");
  const copy = resolve(around, project);
  const write = (path, text) => {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
  };
  for (const [file, text = file.endsWith(".cjs") ? COMMONJS : MODULE] of [...only, ...both, ...linked].map((entry) => [entry].flat()))
    write(resolve(tree, file), text);
  for (const [file] of both.map((entry) => [entry].flat()))
    cpSync(resolve(tree, file), resolve(around, file), { recursive: true });
  for (const [file] of linked.map((entry) => [entry].flat())) {
    mkdirSync(resolve(around, dirname(dirname(file))), { recursive: true });
    symlinkSync(resolve(tree, dirname(file)), resolve(around, dirname(file)), "junction");
  }
  write(resolve(copy, "load.mjs"), LOAD);
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(copy, ".supercov/node_modules"), { recursive: true });
  const missing = resolve(top, "missing.jsonl");
  const load = (...files) => {
    const args = [`--import=${pathToFileURL(resolve(copy, ".supercov/node_modules/register.mjs")).href}`, resolve(copy, "load.mjs")];
    const ran = spawnSync(process.execPath, [...args, ...files.map((file) => resolve(tree, file))], {
      cwd: copy, encoding: "utf8", timeout: 30_000,
      env: { ...process.env, SUPERCOV_PROJECT_ROOT: copy, SUPERCOV_SOURCE_PROJECT_ROOT: root, SUPERCOV_MISSING_LOADS: missing },
    });
    assert.equal(ran.status, 0, ran.stdout + ran.stderr);
    return Object.fromEntries(JSON.parse(ran.stdout).map((found, at) => {
      const isCopy = found.startsWith(around + sep);
      return [files[at], `${isCopy ? "copy" : "checkout"} ${relative(isCopy ? around : tree, found).split(sep).join("/")}`];
    }));
  };
  const outside = () => existsSync(missing) ? readFileSync(missing, "utf8").trim().split("\n").map((line) => JSON.parse(line).outside).map((file) => relative(tree, file).split(sep).join("/")) : [];
  return { copy, load, outside, write };
}

test("a file of the checkout that the copy has is loaded from there", (t) => {
  // By a program that names the checkout: a configuration that the packages of
  // a repository share, what it sets up, or a link that leads there. It got a
  // second instance of the package, which nothing measured.
  const at = repository(t, "packages/own", {
    only: ["packages/own/dist/built.mjs", "packages/own/.supercov/cache/x.mjs"],
    both: ["packages/own/src/index.mjs", "packages/own/src/part.cjs", "packages/helper/index.mjs", "node_modules/third/index.mjs", "node_modules/third/part.cjs"],
    linked: [
      "packages/other/index.mjs",
      "node_modules/fourth/index.mjs",
      ["tools/setup.mjs", `export { file } from "../packages/own/src/index.mjs";\n`],
      ["shared/setup.cjs", `module.exports = require("../packages/own/src/part.cjs");\n`],
    ],
  });
  const files = [
    "packages/own/src/index.mjs", "packages/own/src/part.cjs", "packages/own/dist/built.mjs", "packages/own/.supercov/cache/x.mjs",
    "packages/helper/index.mjs", "packages/other/index.mjs",
    "tools/setup.mjs", "shared/setup.cjs",
    "node_modules/third/index.mjs", "node_modules/third/part.cjs", "node_modules/fourth/index.mjs",
  ];
  const found = {
    "packages/own/src/index.mjs": "copy packages/own/src/index.mjs",
    "packages/own/src/part.cjs": "copy packages/own/src/part.cjs",
    // The copy has no such build. The run says so.
    "packages/own/dist/built.mjs": "checkout packages/own/dist/built.mjs",
    "packages/own/.supercov/cache/x.mjs": "checkout packages/own/.supercov/cache/x.mjs",
    "packages/helper/index.mjs": "copy packages/helper/index.mjs",
    // The copy has a link to it.
    "packages/other/index.mjs": "checkout packages/other/index.mjs",
    "tools/setup.mjs": "copy packages/own/src/index.mjs",
    "shared/setup.cjs": "copy packages/own/src/part.cjs",
    // A dependency is not looked for, but one that the copy was given.
    "node_modules/third/index.mjs": "checkout node_modules/third/index.mjs",
    "node_modules/third/part.cjs": "checkout node_modules/third/part.cjs",
    "node_modules/fourth/index.mjs": "checkout node_modules/fourth/index.mjs",
  };
  assert.deepEqual(at.load(...files), found);
  assert.deepEqual(at.outside(), ["packages/own/dist/built.mjs"]);
  at.write(resolve(at.copy, ".supercov/own-dependents.json"), JSON.stringify({ packages: ["node_modules/third", "packages/helper"] }));
  found["node_modules/third/index.mjs"] = "copy node_modules/third/index.mjs";
  found["node_modules/third/part.cjs"] = "copy node_modules/third/part.cjs";
  assert.deepEqual(at.load(...files), found);
});

test("a file of a project that is no part of a repository is the copy's too", (t) => {
  const at = repository(t, "", {
    only: ["dist/built.mjs", "node_modules/third/index.mjs"],
    both: ["src/index.mjs", "packages/own/index.mjs"],
  });
  assert.deepEqual(at.load("src/index.mjs", "packages/own/index.mjs", "dist/built.mjs", "node_modules/third/index.mjs"), {
    "src/index.mjs": "copy src/index.mjs",
    "packages/own/index.mjs": "copy packages/own/index.mjs",
    "dist/built.mjs": "checkout dist/built.mjs",
    "node_modules/third/index.mjs": "checkout node_modules/third/index.mjs",
  });
  assert.deepEqual(at.outside(), ["dist/built.mjs"]);
});
