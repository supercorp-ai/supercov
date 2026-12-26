import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";
import { createHash } from "node:crypto";
import { sha256Hex } from "../../runtime/javascript/atomic.cjs";
import { recordedTestId } from "../../runtime/javascript/runnerEvidence.cjs";

const EVIDENCE = ".supercov/evidence";
// Lists what Node loaded, and leaves the process as it was.
const LISTED = `require("node:fs").writeFileSync("loaded.json", JSON.stringify(process.moduleLoadList));`;
const UNSTUBBED = /^node:test:[0-9a-f]{24}$/;

function project(t, files) {
  const root = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-own-crypto-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(root, ".supercov/node_modules"), { recursive: true });
  // One measured file, as a run has.
  mkdirSync(resolve(root, ".supercov/node_modules/.authored"));
  writeFileSync(resolve(root, ".supercov/node_modules/.authored/a.js"), "1;\n");
  writeFileSync(resolve(root, ".supercov/node_modules/authored-sources.json"), JSON.stringify(["a.js"]));
  mkdirSync(resolve(root, EVIDENCE), { recursive: true });
  for (const [name, text] of Object.entries(files)) writeFileSync(resolve(root, name), text);
  return root;
}

const run = (root, file, { flags = [], env = {} } = {}) => {
  const result = spawnSync(process.execPath, [...flags, `--import=${pathToFileURL(resolve(root, ".supercov/node_modules/register.mjs")).href}`, file], {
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
      ...env,
    },
  });
  assert.equal(result.status, 0, result.stderr);
};
const processTimes = (root) => readFileSync(resolve(root, EVIDENCE, "node-test-processes.jsonl"), "utf8").trimEnd().split("\n").map((line) => JSON.parse(line));
const records = (root) => readdirSync(resolve(root, EVIDENCE)).filter((name) => name.endsWith(".mcdc.jsonl"))
  .flatMap((name) => readFileSync(resolve(root, EVIDENCE, name), "utf8").trim().split("\n").map(JSON.parse));

test("a program a test starts loads no module of Node's that Supercov alone would use", t => {
  const root = project(t, { "program.cjs": LISTED });
  // The first process of a run fills its compile cache; the rest read it.
  for (let at = 0; at < 2; at++) run(root, "program.cjs");
  const loaded = JSON.parse(readFileSync(resolve(root, "loaded.json"), "utf8"));
  assert.ok(loaded.includes("NativeModule fs"), "the list names what is loaded");
  assert.deepEqual(loaded.filter((name) => /\bcrypto\b/.test(name) && name.startsWith("NativeModule")), []);
  assert.deepEqual(loaded.filter((name) => /^NativeModule (?:child_process|worker_threads|perf_hooks)$/.test(name)), []);
  // Its time is recorded all the same.
  assert.equal(new Set(processTimes(root).map(({ worker }) => worker)).size, 2);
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
  assert.match(recordedTestId(record), UNSTUBBED);
  assert.ok(readdirSync(resolve(root, EVIDENCE)).every((name) => !name.includes("stubbed")));
});

test("a file of tests loads neither Node's cryptography nor its timers' module", t => {
  const root = project(t, {
    "tests.cjs": `
      const test = require("node:test");
      test("one", () => {});
      test("two", () => {});
      process.once("exit", () => { ${LISTED} });
    `,
  });
  run(root, "tests.cjs");
  const loaded = JSON.parse(readFileSync(resolve(root, "loaded.json"), "utf8"));
  assert.deepEqual(loaded.filter((name) => /^NativeModule (?:crypto|perf_hooks)$/.test(name)), []);
  const found = records(root);
  assert.deepEqual(found.map((record) => record.test), ["one", "two"]);
  assert.equal(new Set(found.map(recordedTestId)).size, 2);
  for (const record of found) {
    assert.match(recordedTestId(record), UNSTUBBED);
    assert.ok(Number.isInteger(record.durationMs));
  }
});

test("a process is named by as many characters whatever number it draws", t => {
  const root = project(t, { "small.cjs": "Math.random = () => 0;", "program.cjs": "" });
  run(root, "program.cjs", { flags: [`--require=${resolve(root, "small.cjs")}`] });
  const [{ worker, file }] = processTimes(root);
  assert.match(worker, /^node:test-\d+-0{6}[0-9a-z]{5}$/);
  assert.equal(file, "program.cjs");
});

test("a container's processes, and a guest's, each have files of their own", t => {
  const root = project(t, { "program.cjs": "" });
  for (const env of [{ SUPERCOV_CONTAINER: "1" }, { SUPERCOV_EXECUTION_LOG_SHARD: "guest" }]) run(root, "program.cjs", { env });
  const logs = readdirSync(root).filter((name) => name.startsWith("execution.")).sort();
  assert.equal(logs.length, 2);
  assert.match(logs[0], /^execution\.guest\.\d+-[0-9a-z]{11}\.jsonl$/);
  assert.match(logs[1], /^execution\.host\.\d+-[0-9a-z]{11}\.jsonl$/);
  const times = readdirSync(resolve(root, EVIDENCE)).filter((name) => name.startsWith("node-test-process"));
  assert.equal(times.length, 2);
  for (const name of times) {
    const { worker } = JSON.parse(readFileSync(resolve(root, EVIDENCE, name), "utf8"));
    assert.equal(name, `${worker.replace("node:test-", "node-test-process-")}.jsonl`);
  }
});

test("a text is hashed as Node hashes it", () => {
  // Every length around a block's end, and characters of one to four bytes.
  for (const text of ["", "a\0b", "\ud800", "é漢😀".repeat(50)])
    assert.equal(sha256Hex(text), createHash("sha256").update(text).digest("hex"));
  for (let length = 0; length < 200; length += 1) {
    const text = "x".repeat(length);
    assert.equal(sha256Hex(text), createHash("sha256").update(text).digest("hex"));
  }
});
