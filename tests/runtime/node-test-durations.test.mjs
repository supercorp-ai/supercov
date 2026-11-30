import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import test from "node:test";

// A strong pass tries a mutant's cheapest test file first and sets a job's
// limits from its tests' times. node:test's records said none, so every
// node:test test counted 1 s: a file of ten 20 s end-to-end tests ranked
// with ten 1 ms unit tests. Each record now says how long its test took,
// its t.after callbacks included, as Jest's and Mocha's do.
test("a node:test test's record says how long it took", (t) => {
    const directory = mkdtempSync(resolve(tmpdir(), "supercov-node-test-durations-"));
    t.after(() => rmSync(directory, { recursive: true, force: true }));
    const env = { ...process.env, SUPERCOV_EVIDENCE_DIR: directory, SUPERCOV_RUN_ID: "durations" };
    delete env.NODE_TEST_CONTEXT;
    const result = spawnSync(process.execPath, ["--test", "--test-reporter=tap", resolve(import.meta.dirname, "fixtures/node-test-durations.mjs")], { env, encoding: "utf8", timeout: 15_000 });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    const records = readdirSync(directory).filter((name) => name.startsWith("node_test-") && name.endsWith(".mcdc.jsonl")).flatMap((name) =>
        readFileSync(resolve(directory, name), "utf8").trimEnd().split("\n").map((line) => JSON.parse(line)));
    const took = Object.fromEntries(records.map((record) => [record.test, record.durationMs]));
    assert.equal(typeof took.quick, "number", JSON.stringify(records.map(({ test, durationMs }) => ({ test, durationMs }))));
    assert.ok(took.quick < 100, `quick took ${took.quick} ms`);
    assert.ok(took.slow >= 290 && took.slow < 2_000, `slow took ${took.slow} ms`);
});
