import assert from "node:assert/strict";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";
import { recordedTestId, registrationOf, runnerTestId, runnerExecutionScope } from "../../runtime/javascript/runnerEvidence.cjs";
import { decodeCoverageScope, encodeCoverageScope } from "../../runtime/javascript/transport.cjs";

test("registration identity preserves unique tests and keeps retries separate", () => {
  const identity = { runner: "node:test", file: import.meta.filename, line: 1, column: 1, name: "same" };
  assert.equal(runnerTestId(identity), runnerTestId({ ...identity, registrationOrdinal: 0 }));
  const variants = [identity, { ...identity, registrationOrdinal: 1 },
    { ...identity, parent: { testId: "a", testKey: "a" } }, { ...identity, parent: { testId: "b", testKey: "b" } }];
  assert.equal(new Set(variants.map(runnerTestId)).size, variants.length);
  assert.equal(new Set(variants.map((variant) => runnerExecutionScope(variant).attemptId)).size, variants.length);
  assert.notEqual(runnerTestId({ ...identity, registrationOrdinal: 1 }),
    runnerTestId({ ...identity, name: "same\u0000registration\u00001" }));
  assert.notEqual(runnerTestId({ ...identity, parent: { testId: "a" } }),
    runnerTestId({ ...identity, name: "same\u0000parent\u0000a" }));
  const first = runnerExecutionScope(identity);
  const retry = runnerExecutionScope({ ...identity, retry: 1 });
  assert.equal(first.testId, retry.testId);
  assert.notEqual(first.attemptId, retry.attemptId);
  assert.equal(runnerExecutionScope(identity).attemptId, first.attemptId);
  assert.deepEqual(decodeCoverageScope(encodeCoverageScope(first)), first.toJSON());
  assert.deepEqual(JSON.parse(JSON.stringify(first)), first.toJSON());
});

// A record says what names its test, and who reads it works the id out: the
// engine (registration.rs) gives the same for these.
test("a test's id is worked out of its record", () => {
  const shared = JSON.parse(readFileSync(resolve(import.meta.dirname, "fixtures/registrations.json"), "utf8"));
  for (const { id, record } of shared) {
    const { registration, test: name, testFile, role, provenance } = record;
    const { line, column, parent, ordinal } = registration;
    const identity = {
      runner: provenance.runner, name, file: testFile && resolve(testFile), line, column, role,
      registrationOrdinal: ordinal, ...(parent ? { parent: { testId: parent } } : {}),
    };
    assert.equal(recordedTestId(record), id);
    assert.equal(runnerTestId(identity), id);
    assert.deepEqual(JSON.parse(JSON.stringify(registrationOf(identity))), registration);
  }
  assert.equal(recordedTestId({ testId: "given", registration: {} }), "given");
});

// Names whose short keys are the same: 32 bits tell few apart.
test("tests whose names have one short key are attempts of their own", () => {
  const identity = (name) => ({ runner: "node:test", file: import.meta.filename, line: 1, column: 1, name });
  const names = new Map();
  let same;
  for (let at = 0; same === undefined; at++) {
    const { testKey } = runnerExecutionScope(identity(`test ${at}`));
    // A key that is longer than the rest was another's.
    if (testKey.length > 7) same = [names.get(testKey.slice(0, 7)), `test ${at}`];
    names.set(testKey, `test ${at}`);
  }
  const [first, second] = same.map((name) => runnerExecutionScope(identity(name)));
  assert.equal(second.testKey, `${first.testKey}0`);
  assert.notEqual(first.attemptId, second.attemptId);
  assert.notEqual(first.testId, second.testId);
});

test("duplicate and nested registrations retain separate witnesses across executions", t => {
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-registration-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const fixture = resolve(import.meta.dirname, "fixtures/duplicate-registrations.mjs");
  const env = { ...process.env, SUPERCOV_EVIDENCE_DIR: directory, SUPERCOV_RUN_ID: "registrations" };
  delete env.NODE_TEST_CONTEXT;
  const nativeSource = readFileSync(fixture, "utf8")
    .replace("../../../runtime/javascript/nodeTest.mjs", "node:test")
    .replace("../../../runtime/javascript/nodeAssertStrict.mjs", "node:assert/strict");
  const native = spawnSync(process.execPath, ["--input-type=module", "--test-reporter=tap", "--eval", nativeSource], { env, encoding: "utf8", timeout: 15000 });
  assert.equal(native.status, 1, native.stdout + native.stderr);
  assert.match(native.stdout, /# tests 10\b/);
  assert.match(native.stdout, /# pass 9\b/);
  assert.match(native.stdout, /# fail 1\b/);
  const read = () => readdirSync(directory).filter(name => name.startsWith("node_test-") && name.endsWith(".mcdc.jsonl")).flatMap(name =>
    readFileSync(resolve(directory, name), "utf8").trimEnd().split("\n").map(line => JSON.parse(line)));
  let first;
  for (let run = 1; run <= 2; run++) {
    const result = spawnSync(process.execPath, ["--test", "--test-reporter=tap", fixture], { env, encoding: "utf8", timeout: 15000 });
    assert.equal(result.error, undefined);
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stdout, /# tests 10\b/);
    assert.match(result.stdout, /# pass 9\b/);
    assert.match(result.stdout, /# fail 1\b/);
    const records = read();
    assert.equal(records.length, 10 * run);
    assert.equal(new Set(records.map(r => r.scope.attemptId)).size, records.length);
    const groups = Map.groupBy(records, r => r.scope.workerId);
    assert.equal(groups.size, run);
    for (const rows of groups.values()) {
      assert.equal(new Set(rows.map(recordedTestId)).size, 10);
      const duplicates = rows.filter(r => r.test === "duplicate registration");
      assert.deepEqual(duplicates.map(r => r.status).sort(), ["failed", "passed"]);
      for (const row of duplicates) {
        assert.equal(row.phases.length, 1);
        assert.equal(row.phases[0].status, row.status);
        assert.ok(row.phases[0].id.startsWith(row.scope.attemptId + ":"));
      }
      assert.equal(rows.filter(r => r.test === "same child").length, 4);
      assert.equal(rows.filter(r => r.test === "done callback").length, 2);
      const ids = rows.map(recordedTestId).sort();
      if (!first) first = ids;
      else assert.deepEqual(ids, first, "test IDs stay stable across process executions");
    }
  }
});

test("worker threads with a shared pid cannot overwrite one another's attempts", t => {
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-registration-workers-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const fixture = pathToFileURL(resolve(import.meta.dirname, "fixtures/duplicate-registrations.mjs")).href;
  const env = { ...process.env, SUPERCOV_EVIDENCE_DIR: directory, SUPERCOV_RUN_ID: "workers" };
  delete env.NODE_TEST_CONTEXT;
  const result = spawnSync(process.execPath, ["--input-type=module", "--eval", `
    import { Worker } from 'node:worker_threads';
    import assert from 'node:assert/strict';
    const codes = await Promise.all([0, 1].map(() => new Promise((resolve, reject) => {
      const worker = new Worker(new URL(${JSON.stringify(fixture)}), { execArgv: [] });
      worker.once('error', reject);
      worker.once('exit', resolve);
    })));
    assert.deepEqual(codes, [1, 1]);
  `], { env, encoding: "utf8", timeout: 15000 });
  assert.equal(result.error, undefined);
  assert.equal(result.status, 0, result.stdout + result.stderr);
  const records = readdirSync(directory).filter(name => name.startsWith("node_test-") && name.endsWith(".mcdc.jsonl")).flatMap(name =>
    readFileSync(resolve(directory, name), "utf8").trimEnd().split("\n").map(line => JSON.parse(line)));
  assert.equal(records.length, 20);
  assert.equal(new Set(records.map(r => r.scope.attemptId)).size, 20);
  const groups = [...Map.groupBy(records, r => r.scope.workerId).values()];
  assert.deepEqual(groups.map(rows => rows.length), [10, 10]);
  assert.deepEqual(groups[0].map(recordedTestId).sort(), groups[1].map(recordedTestId).sort());
});
