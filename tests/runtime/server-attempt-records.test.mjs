// A server's records of a test's requests (`server/attempts/<attempt>.jsonl`):
// the first hits of each request's phase, a log for each turn of the event
// loop, written through a descriptor kept open.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import test from "node:test";
import { attemptEvents, journalEvents } from "./fixtures/attempt-events.mjs";

const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;

// Runs `body` in a child with the runtime as `runtime`, a handler wrapped as
// a server's request handler (`serve(attempt, phase, work)` serves one request
// whose cookies name both and runs `work` in it), a clock of its own,
// and a probe file of eight points as `file`.
function child(root, body, env = {}) {
  const result = spawnSync(
    process.execPath,
    [
      "--input-type=module",
      "--eval",
      `let tick = 1700000000000;
       Date.now = () => tick++;
       const runtime = await import(${JSON.stringify(runtime)});
       const fs = process.getBuiltinModule("node:fs");
       const file = runtime.registerProbeV2({ key: "00000000000000aa", points: 8, decisionWidths: [2], defaultCount: 0, selectionPoints: [8, 0], selectionTrees: [] });
       const handler = runtime.withRequestPhase(async (request, work) => { await null; work(); await null; }, "request");
       const cookie = (attempt, phase, worker = "worker") => {
         const scope = new URLSearchParams({ v: "1", r: "run-records", w: worker, t: "test-" + attempt, k: "key", a: "0", i: attempt });
         return "__supercov_scope=" + encodeURIComponent(scope.toString()) + (phase === undefined ? "" : "; __supercov_phase=" + encodeURIComponent(attempt + ":phase:" + phase));
       };
       const serve = (attempt, phase, work, worker) => handler({ headers: { cookie: cookie(attempt, phase, worker) } }, work);
       const turn = () => new Promise((settle) => setImmediate(settle));
       ${body}`,
    ],
    {
      cwd: process.cwd(),
      env: { ...process.env, SUPERCOV_RUN_ID: "run-records", SUPERCOV_SERVER_EVIDENCE_ROOT: root, ...env },
      encoding: "utf8",
    },
  );
  assert.equal(result.status, 0, result.stderr);
  return result.stdout;
}

const attemptFile = (root, attempt) => resolve(root, "run-records", "attempts", `${attempt}.jsonl`);

test("an attempt's journal is its scope and a log for each turn", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-attempt-records-"));
  try {
    child(
      root,
      `await serve("a1", 1, () => { file.hit(0); file.hit(1); file.hit(0); runtime.mcdcEndV2(file, 0, 1 + 1 + 3, true); });
       await serve("a1", 1, () => { file.hit(1); file.hit(2); });
       await serve("a1", 2, () => { file.hit(0); runtime.coverageHit("plain-id"); runtime.coverageHit("plain-id"); });
       await turn();`,
    );
    const scope = { version: 1, runId: "run-records", workerId: "worker", testId: "test-a1", testKey: "key", retry: 0, attemptId: "a1" };
    const modules = "00000000000000aa 0 8 0 1";
    const [first, second] = [[{ phaseId: "a1:phase:1" }], [{ phaseId: "a1:phase:2" }]];
    // Each phase's first hits once, its decision vector once, the scope said
    // once at the top of the file. The vector's true and false are 2 and 1 in
    // base three under a leading 1, and its outcome is the last bit. A point
    // is written as how far it is from the last, in base 32 from `#` on: 0 of
    // four times it, 1 of eight, and the vector's decision and its key.
    assert.deepEqual(readFileSync(attemptFile(root, "a1"), "utf8").trimEnd().split("\n").map((line) => JSON.parse(line)), [
      { type: "values", scope },
      { log: { modules, probes: [], contexts: first, marks: [[0, 0, 1700000000000], [1, 0, 1], [2, 0, 1]], ids: "#+%@" } },
      { log: { modules, probes: [], contexts: first, marks: [[0, 0, 1700000000003]], ids: "3" } },
      { log: { modules, probes: [{ type: "hit", id: "plain-id" }], contexts: second, marks: [[0, 0, 1700000000004], [1, 0, 1]], ids: "#&" } },
    ]);
    // What they say is what each record was a line for.
    assert.deepEqual(journalEvents(attemptFile(root, "a1")), [
      { type: "values" },
      { type: "hit", id: "~p00000000000000aa.0", timestampMs: 1700000000000, phaseId: "a1:phase:1" },
      { type: "hit", id: "~p00000000000000aa.1", timestampMs: 1700000000001, phaseId: "a1:phase:1" },
      { type: "decision", id: "~d00000000000000aa.0", vector: { values: [true, false], outcome: true }, timestampMs: 1700000000002, phaseId: "a1:phase:1" },
      { type: "hit", id: "~p00000000000000aa.2", timestampMs: 1700000000003, phaseId: "a1:phase:1" },
      { type: "hit", id: "~p00000000000000aa.0", timestampMs: 1700000000004, phaseId: "a1:phase:2" },
      { type: "hit", id: "plain-id", timestampMs: 1700000000005, phaseId: "a1:phase:2" },
    ].map((record) => ({ ...record, scope })));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("an attempt's work in no phase says each time it came back to a probe, and a phase's the first", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-attempt-times-"));
  try {
    child(
      root,
      `for (const phase of [undefined, 1, undefined, undefined, 1]) await serve("a1", phase, () => { file.hit(0); file.end(0, 2); });
       await turn();`,
    );
    const [, ...records] = journalEvents(attemptFile(root, "a1"));
    assert.deepEqual(records.map(({ type, phaseId, timestampMs }) => [type, phaseId, timestampMs - 1700000000000]), [
      ["hit", undefined, 0], ["decision", undefined, 1], ["hit", "a1:phase:1", 2], ["decision", "a1:phase:1", 3], ["hit", undefined, 4], ["decision", undefined, 5],
    ]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a node:test test's work in no phase says the first time, in its log and in the journal of a process it starts", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-attempt-times-"));
  try {
    const own = JSON.parse(child(
      root,
      `const work = () => { file.hit(0); file.end(0, 2); };
       const again = async (attempt) => {
         for (const phase of [undefined, 1, undefined, 2, undefined]) await serve(attempt, phase, work, "node:test-1");
         await serve(attempt, undefined, () => { work(); file.hit(1); }, "node:test-1");
       };
       const scope = { version: 1, runId: "run-records", workerId: "node:test-1", testId: "test-own", testKey: "key", retry: 0, attemptId: "own" };
       runtime.beginBufferedServerEvidence(scope);
       await again("own");
       process.stdout.write(JSON.stringify(runtime.flushBufferedServerEvidence(scope, true)));
       await again("child");
       await turn();`,
    ));
    const said = (records) => records.map(({ type, id, phaseId }) => `${type}${id.slice(-2)} ${phaseId?.split(":").at(-1) ?? "none"}`);
    const once = ["hit.0 none", "decision.0 none", "hit.0 1", "decision.0 1", "hit.0 2", "decision.0 2", "hit.1 none"];
    assert.deepEqual(said(attemptEvents(own)), once);
    assert.deepEqual(said(journalEvents(attemptFile(root, "child")).slice(1)), once);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// Every record of the one file a directory holds.
function onlyFile(directory) {
  const files = readdirSync(directory);
  assert.equal(files.length, 1, files.join(", "));
  return journalEvents(resolve(directory, files[0]));
}

test("a request that names no test keeps what it reaches, though one before it reached that too", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-unnamed-requests-"));
  try {
    child(
      root,
      `const unnamed = (work) => handler({ headers: { host: "shop" } }, work);
       await unnamed(() => { file.hit(0); file.hit(1); file.end(0, 2); file.hit(0); });
       await unnamed(() => { file.hit(1); file.end(0, 2); file.end(0, 2); });
       // Two at once take turns, and each still records a line once.
       let first, second;
       const both = [new Promise((done) => { first = done; }), new Promise((done) => { second = done; })];
       const turns = runtime.withRequestPhase(async (request, mine, next) => { file.hit(2); next(); await mine; file.hit(2); }, "request");
       await Promise.all([turns({ headers: { host: "shop" } }, both[0], second), turns({ headers: { host: "shop" } }, both[1], first)]);
       // Work of no request is not one's, before a request or after it.
       file.hit(0);
       file.hit(3);
       await turn();`,
    );
    const [values, ...records] = onlyFile(resolve(root, "run-records", "background"));
    assert.deepEqual(values, { type: "values" });
    assert.deepEqual(records.map(({ id, request }) => [id.slice(-2), request]), [
      [".0", 1], [".1", 1], [".0", 1],
      [".1", 2], [".0", 2],
      [".2", 3], [".2", 4],
      [".0", undefined], [".3", undefined],
    ]);
    assert.deepEqual(records.filter((record) => record.type === "decision").map((record) => record.request), [1, 2]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("each of the tests one process runs in turn keeps what it reaches after an await", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-tests-in-turn-"));
  try {
    child(
      root,
      `// As a Playwright worker does: each test is made active, and its code
       // runs in callbacks that carry no test.
       const scope = (attempt) => ({ version: 1, runId: "run-records", workerId: "worker", testId: attempt, testKey: "key", retry: 0, attemptId: attempt });
       for (const attempt of ["a1", "a2"]) {
         runtime.activateCoverageScope(scope(attempt));
         file.hit(0);
         await turn();
         file.hit(0);
         file.hit(1);
         file.end(0, 2, 1);
         // A request no test names is the active test's too.
         await handler({ headers: { host: "shop" } }, () => { file.hit(1); file.hit(2); });
         runtime.activateCoverageScope();
       }
       await turn();`,
    );
    for (const attempt of ["a1", "a2"]) {
      const [values, ...records] = journalEvents(attemptFile(root, attempt));
      assert.equal(values.scope.attemptId, attempt);
      assert.deepEqual(records.map(({ type, id }) => type + id.slice(-2)), ["hit.0", "hit.1", "decision.0", "hit.2"], attempt);
    }
    assert.deepEqual(readdirSync(resolve(root, "run-records")), ["attempts"]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("an attempt's file removed while the server holds it is written again, not into the removed one", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-attempt-removed-"));
  try {
    child(
      root,
      `await serve("a1", 1, () => file.hit(0));
       await turn();
       fs.rmSync(${JSON.stringify(attemptFile(root, "a1"))});
       await serve("a1", 2, () => file.hit(1));
       await turn();`,
    );
    const records = journalEvents(attemptFile(root, "a1"));
    // The new file says whose it is, as the removed one did.
    assert.deepEqual(records.map(({ type, scope, id, phaseId }) => [type, scope.attemptId, id, phaseId]), [
      ["values", "a1", undefined, undefined], ["hit", "a1", "~p00000000000000aa.1", "a1:phase:2"],
    ]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a server bounds open attempt files and retains every write across 40 attempts", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-attempt-descriptors-"));
  try {
    const out = child(
      root,
      `const opened = [];
       const openSync = fs.openSync, writeSync = fs.writeSync, closeSync = fs.closeSync;
       let closes = 0, failNext = false;
       fs.openSync = function (...args) { const fd = openSync.apply(this, args); if (String(args[0]).includes("/attempts/")) opened.push(String(args[0]).split("/").pop()); return fd; };
       fs.closeSync = function (...args) { closes += 1; return closeSync.apply(this, args); };
       fs.writeSync = function (...args) { if (failNext) { failNext = false; throw Object.assign(new Error("gone"), { code: "EBADF" }); } return writeSync.apply(this, args); };
       // Forty attempts, one request each, then the first ten again: the
       // oldest were closed once the server held thirty-two.
       for (let attempt = 0; attempt < 40; attempt += 1) await serve("a" + attempt, 1, () => file.hit(0));
       for (let attempt = 0; attempt < 10; attempt += 1) await serve("a" + attempt, 2, () => file.hit(1));
       // The second request of a39 finds its descriptor open, and writes through it.
       await serve("a39", 2, () => file.hit(2));
       // A write that fails: its descriptor is closed, and the file opened again.
       failNext = process.platform !== "win32";
       await serve("a39", 3, () => file.hit(3));
       await turn();
       process.stdout.write(JSON.stringify({ opened, closes }));`,
    );
    const { opened, closes } = JSON.parse(out);
    const count = (name) => opened.filter((file) => file === name).length;
    if (process.platform === "win32") {
      assert.equal(opened.length, 52);
      assert.equal(closes, 52);
      assert.equal(count("a39.jsonl"), 3);
    } else {
      assert.equal(count("a39.jsonl"), 2, out);
      assert.equal(count("a0.jsonl"), 2, out);
      assert.equal(count("a20.jsonl"), 1, out);
      assert.ok(closes >= 18, out);
    }
    const ids = journalEvents(attemptFile(root, "a39")).slice(1).map(({ id }) => id);
    assert.deepEqual(ids, ["~p00000000000000aa.0", "~p00000000000000aa.2", "~p00000000000000aa.3"]);
    assert.equal(readdirSync(resolve(root, "run-records", "attempts")).length, 40);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("on Windows, where a held file cannot be removed, each turn closes the file", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-attempt-windows-"));
  try {
    const out = child(
      root,
      `Object.defineProperty(process, "platform", { value: "win32" });
       const openSync = fs.openSync, closeSync = fs.closeSync;
       const held = new Set();
       let opens = 0;
       fs.openSync = function (...args) { const fd = openSync.apply(this, args); if (String(args[0]).includes("/attempts/")) { opens += 1; held.add(fd); } return fd; };
       fs.closeSync = function (fd) { held.delete(fd); return closeSync.apply(this, arguments); };
       await serve("a1", 1, () => file.hit(0));
       const between = held.size;
       await serve("a1", 2, () => file.hit(0));
       await turn();
       process.stdout.write(JSON.stringify({ opens, between, after: held.size }));`,
    );
    assert.deepEqual(JSON.parse(out), { opens: 2, between: 0, after: 0 });
    assert.deepEqual(journalEvents(attemptFile(root, "a1")).map(({ type }) => type), ["values", "hit", "hit"]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("the evidence root is read once per environment object", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-attempt-root-"));
  const other = mkdtempSync(resolve(tmpdir(), "supercov-attempt-root-other-"));
  try {
    child(
      root,
      `await serve("a1", 1, () => file.hit(0));
       // A suite that gives the process another environment object is read again.
       process.env = { ...process.env, SUPERCOV_SERVER_EVIDENCE_ROOT: ${JSON.stringify(other)} };
       await serve("a2", 1, () => file.hit(0));
       await turn();`,
    );
    assert.deepEqual(readdirSync(resolve(root, "run-records", "attempts")), ["a1.jsonl"]);
    assert.deepEqual(readdirSync(resolve(other, "run-records", "attempts")), ["a2.jsonl"]);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(other, { recursive: true, force: true });
  }
});
