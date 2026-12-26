import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import test from "node:test";

const env = { ...process.env, SUPERCOV_RUN_ID: "outcomes" };
delete env.NODE_TEST_CONTEXT;

// The records a process left of its tests, in the order it wrote them.
function recordsOf(t, args) {
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-node-test-outcomes-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const result = spawnSync(process.execPath, args, { env: { ...env, SUPERCOV_EVIDENCE_DIR: directory }, encoding: "utf8", timeout: 30_000 });
  assert.equal(result.error, undefined);
  const records = readdirSync(directory).filter((name) => name.endsWith(".mcdc.jsonl")).flatMap((name) =>
    readFileSync(resolve(directory, name), "utf8").trimEnd().split("\n").map((line) => JSON.parse(line)));
  return { ...result, records };
}

// What Node's report says of each test: `not ok 3 - name # TODO`.
const reported = (tap) => [...tap.matchAll(/^ *(not )?ok \d+ - (.*?)(?: # (SKIP|TODO|EXPECTED FAILURE)\b.*)?$/gm)]
  .filter(([, , name]) => !name.startsWith("a suite "))
  .map(([, not, name, directive]) => [name, directive === "TODO" ? "todo" : not ? "failed" : directive === "SKIP" ? "skipped" : "passed"]);

// A test can fail after its body has passed: for a hook, a subtest, a plan
// or its time. Such a one was recorded as passed, or not at all, and one that
// was to fail as failed.
test("a test's record says of it what Node reports", (t) => {
  const fixture = resolve(import.meta.dirname, "fixtures/node-test-outcomes.mjs");
  const plain = readFileSync(fixture, "utf8").replace("../../../runtime/javascript/nodeTest.mjs", "node:test");
  const native = spawnSync(process.execPath, ["--input-type=module", "--test-reporter=tap", "--eval", plain], { env, encoding: "utf8", timeout: 30_000 });
  const measured = recordsOf(t, ["--test-reporter=tap", fixture]);
  const expected = reported(native.stdout);
  assert.ok(expected.length > 25, native.stdout + native.stderr);
  assert.deepEqual(reported(measured.stdout), expected);
  assert.equal(measured.status, native.status);
  const recorded = new Map();
  for (const { role, test, status } of measured.records) {
    const name = test.split(" > ").at(-1);
    if (role !== "setup")
      recorded.set(name, [...(recorded.get(name) ?? []), status]);
  }
  for (const [name, status] of expected) {
    // One that is to do and has a body is recorded before it runs too.
    assert.ok(recorded.has(name), `${name} has no record`);
    assert.deepEqual([...new Set(recorded.get(name))], [status], name);
  }
  assert.equal(recorded.size, expected.length);
});

// A finished test's record waits for the next one's start or the end of the
// turn: what Node reports of it is known by then.
test("tests are recorded in the order they end, and before their process does", (t) => {
  const url = JSON.stringify(new URL("../../runtime/javascript/nodeTest.mjs", import.meta.url).href);
  const names = (source) => recordsOf(t, ["--input-type=module", "--eval", `import { describe, test } from ${url};\n${source}`]).records.map(({ test }) => test);
  assert.deepEqual(names(`
    describe("s", { concurrency: true }, () => {
      for (const milliseconds of [60, 1, 30])
        test(String(milliseconds), () => new Promise((done) => setTimeout(done, milliseconds)));
    });`), ["s > 1", "s > 30", "s > 60"]);
  assert.deepEqual(names(`
    test("first", () => {});
    test("last", () => { queueMicrotask(() => process.exit()); });`), ["first", "last"]);
  assert.deepEqual(names(`
    test("first", () => {});
    test("does not end", async () => { await null; process.kill(process.pid, "SIGKILL"); });`), ["first"]);
});

// Node's `fs.appendFileSync` writes by whatever `fs.writeFileSync` is then: a
// test whose stand-in for that was still there as it ended lost its record,
// or failed for the call it had not made.
test("a test that has a stand-in for each function of fs that writes is recorded, and sees no call of Supercov's", (t) => {
  const url = JSON.stringify(new URL("../../runtime/javascript/nodeTest.mjs", import.meta.url).href);
  const { records, stdout } = recordsOf(t, ["--input-type=module", "--test-reporter=tap", "--eval", `
    import fs from "node:fs";
    import { mock, test } from ${url};
    const names = ["appendFileSync", "writeFileSync", "openSync", "writeSync", "closeSync", "mkdirSync"];
    let stands;
    test("stands in", () => { stands = names.map((name) => mock.method(fs, name, () => {})); });
    test("counts", (t) => { t.diagnostic("calls " + stands.map(({ mock }) => mock.callCount()).join()); mock.restoreAll(); });`]);
  assert.deepEqual(records.map(({ test }) => test), ["stands in", "counts"]);
  assert.match(stdout, /# calls 0,0,0,0,0,0\n/);
});
