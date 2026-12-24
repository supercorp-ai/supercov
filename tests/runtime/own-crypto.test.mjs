import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { spawnSync } from "node:child_process";
import test from "node:test";

const EVIDENCE = ".supercov/evidence";
// Lists what Node loaded, and leaves the process as it was.
const LISTED = `require("node:fs").writeFileSync("loaded.json", JSON.stringify(process.moduleLoadList));`;
const UNSTUBBED = /^node:test:[0-9a-f]{24}$/;

function project(t, files) {
  const root = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-own-crypto-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(root, ".supercov/node_modules"), { recursive: true });
  // One measured file, so the process looks for the lengths of the run's.
  mkdirSync(resolve(root, ".supercov/node_modules/.authored"));
  writeFileSync(resolve(root, ".supercov/node_modules/.authored/a.js"), "1;\n");
  writeFileSync(resolve(root, ".supercov/node_modules/authored-sources.json"), JSON.stringify(["a.js"]));
  mkdirSync(resolve(root, EVIDENCE), { recursive: true });
  for (const [name, text] of Object.entries(files)) writeFileSync(resolve(root, name), text);
  return root;
}

const run = (root, file) => {
  const result = spawnSync(process.execPath, [`--import=${resolve(root, ".supercov/node_modules/register.mjs")}`, file], {
    cwd: root, encoding: "utf8", timeout: 15000, env: {
      ...process.env,
      NODE_OPTIONS: "",
      // As `node --test` starts a file, and the programs its tests start.
      NODE_TEST_CONTEXT: "child-v8",
      SUPERCOV_RUN_ID: "run_test",
      SUPERCOV_EVIDENCE_DIR: resolve(root, EVIDENCE),
      SUPERCOV_COMPILE_CACHE: resolve(root, EVIDENCE, "compile-cache-run_test"),
      SUPERCOV_EXECUTION_LOG: resolve(root, "execution.jsonl"),
      SUPERCOV_EXECUTION_LOG_SHARD: undefined,
      SUPERCOV_PROJECT_ROOT: root,
      SUPERCOV_CJS_INTERCEPT: "1",
    },
  });
  assert.equal(result.status, 0, result.stderr);
};
const records = (root) => readdirSync(resolve(root, EVIDENCE)).filter((name) => name.endsWith(".mcdc.jsonl"))
  .flatMap((name) => readFileSync(resolve(root, EVIDENCE, name), "utf8").trim().split("\n").map(JSON.parse));

test("a program a test starts loads none of Node's cryptography", t => {
  const root = project(t, { "program.cjs": LISTED });
  // The first process of a run finds the measured files' lengths and names a
  // temporary file for them; the rest read them.
  for (let at = 0; at < 2; at++) run(root, "program.cjs");
  const loaded = JSON.parse(readFileSync(resolve(root, "loaded.json"), "utf8"));
  assert.ok(loaded.includes("NativeModule child_process"), "the list names what is loaded");
  assert.deepEqual(loaded.filter((name) => /\bcrypto\b/.test(name) && name.startsWith("NativeModule")), []);
  // Its time is recorded all the same.
  assert.equal(readdirSync(resolve(root, EVIDENCE)).filter((name) => name.startsWith("node-test-process-")).length, 2);
});

test("a test file whose top level stubs Node's cryptography is recorded as itself", t => {
  const root = project(t, {
    "stub.cjs": `
      const crypto = require("node:crypto");
      crypto.createHash = () => ({ update() { return this; }, digest: () => "stubbed" });
      crypto.randomUUID = () => "stubbed";
      crypto.randomBytes = () => Buffer.from("stubbed");
      require("node:assert").equal(1, 1);
    `,
  });
  run(root, "stub.cjs");
  const [record] = records(root);
  assert.match(record.testId ?? record.scope?.testId, UNSTUBBED);
  assert.ok(readdirSync(resolve(root, EVIDENCE)).every((name) => !name.includes("stubbed")));
});
