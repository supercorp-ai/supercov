import assert from "node:assert/strict";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import test from "node:test";
import { columnarEvents, eventsOfColumns, expandSnapshot, mergeSnapshots } from "../../runtime/javascript/snapshots.mjs";
import { modulesOf } from "../../scripts/speed/log-records.mjs";
import { unpacked } from "../../scripts/speed/snapshot-events.mjs";
import { tell } from "./fixtures/clock.mjs";
import { inPage } from "./fixtures/snapshots.mjs";

// What every event's JSON names once, in first-seen order: the merge as it
// was before it compared repeated prefixes.
function reference(snapshots) {
  const events = new Map();
  for (const snapshot of snapshots)
    for (const event of snapshot?.events ?? [])
      events.set(JSON.stringify(event), event);
  return [...events.keys()];
}
const written = (merged) => merged.events.map((event) => JSON.stringify(event));
const hit = (id, timestampMs, phaseId) => ({ type: "hit", id, timestampMs, ...(phaseId ? { phaseId } : {}), environment: "browser" });

test("a document that restored the one before it is merged as each event once", () => {
  const first = [hit("a", 1, "p:1"), hit("b", 2, "p:1")];
  const second = [...first.map((event) => ({ ...event })), hit("c", 3, "p:2")];
  const third = [...second.map((event) => ({ ...event })), hit("a", 4, "p:3")];
  const snapshots = [{ events: first }, { events: second }, { events: third }];
  assert.deepEqual(written(mergeSnapshots(snapshots)), reference(snapshots));
  assert.equal(mergeSnapshots(snapshots).events.length, 4, "the same hit at another time is another event");
});

test("events that differ only in key order or nested values stay apart", () => {
  const vector = { type: "decision", id: "d", timestampMs: 5, vector: { values: [true, false], outcome: true } };
  const reordered = { id: "a", type: "hit", timestampMs: 1, phaseId: "p:1", environment: "browser" };
  const snapshots = [
    { events: [hit("a", 1, "p:1"), vector] },
    { events: [reordered, { ...vector, vector: { values: [true, true], outcome: true } }] },
    { events: [hit("a", 1, "p:1"), { ...vector }] },
  ];
  assert.deepEqual(written(mergeSnapshots(snapshots)), reference(snapshots));
});

test("a prefix that stops matching part way is compared no further", () => {
  const snapshots = [
    { events: [hit("a", 1), hit("b", 2), hit("c", 3)] },
    { events: [hit("a", 1), hit("x", 9), hit("c", 3), hit("b", 2)] },
    { events: [] },
    null,
    { events: [hit("x", 9), hit("y", 10)] },
  ];
  assert.deepEqual(written(mergeSnapshots(snapshots)), reference(snapshots));
});

test("hits, decisions and logicals are merged as before", () => {
  const merged = mergeSnapshots([
    { hits: ["a", "b"], decisions: [{ id: "d", vectors: [{ values: [true], outcome: true }] }], logicals: [{ id: "l", vectors: [[1]] }] },
    { hits: ["b", "c"], decisions: [{ id: "d", vectors: [{ values: [true], outcome: true }, { values: [false], outcome: false }] }], logicals: [{ id: "l", vectors: [[1], [2]] }] },
  ]);
  assert.deepEqual(merged.hits, ["a", "b", "c"]);
  assert.deepEqual(merged.decisions, [{ id: "d", vectors: [{ values: [true], outcome: true }, { values: [false], outcome: false }] }]);
  assert.deepEqual(merged.logicals, [{ id: "l", vectors: [[1], [2]] }]);
});

test("a compact snapshot expands to what JSON.parse of the whole gave", async () => {
  await import(pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href);
  const compact = globalThis.__SUPERCOV_COMPACT_SNAPSHOT__;
  const snapshot = {
    decisions: [{ id: "d", vectors: [{ values: [true, null], outcome: false }] }],
    hits: ["js:statement:a", "js:statement:b"],
    events: [
      { type: "hit", id: "js:statement:a", timestampMs: 1731000000000, phaseId: "attempt:phase:1", environment: "browser" },
      { type: "hit", id: "js:statement:b", timestampMs: 1731000000001, environment: "browser" },
      { type: "decision", id: "d", vector: { values: [true, null], outcome: false }, timestampMs: 1731000000002, phaseId: "attempt:phase:1", environment: "browser" },
      { type: "hit", id: "js:statement:a", timestampMs: 1731000000003, phaseId: undefined, environment: "worker", note: null, flag: true },
    ],
    logicals: [{ id: "l", vectors: [{ key: "short-falsy" }] }],
  };
  const text = compact(snapshot);
  assert.equal(JSON.stringify(expandSnapshot(JSON.parse(text))), JSON.stringify(snapshot));
  // What it cannot write compactly it writes whole, and that passes through.
  const odd = { hits: [1], events: [] };
  assert.equal(JSON.stringify(expandSnapshot(JSON.parse(compact(odd)))), JSON.stringify(odd));
});

test("comparison outcomes are kept, each once per probe, and left out when there are none", () => {
  const merged = mergeSnapshots([
    { hits: ["a"], comparisons: [{ id: "f.ts:1:2", outcomes: ["lt"] }, { id: "f.ts:3:4-3:9#arith", outcomes: ["differs"] }] },
    { hits: ["a"], comparisons: [{ id: "f.ts:1:2", outcomes: ["lt", "eq"] }] },
  ]);
  assert.deepEqual(merged.comparisons, [
    { id: "f.ts:1:2", outcomes: ["lt", "eq"] },
    { id: "f.ts:3:4-3:9#arith", outcomes: ["differs"] },
  ]);
  assert.equal("comparisons" in mergeSnapshots([{ hits: ["a"] }]), false);
});

test("a snapshot read as columns is what the collector made of a compact one, and its events come back for a merge", () => {
  const [none, some] = inPage(`
    // What the page gives as columns, as a compact text, and as objects.
    const read = () => [globalThis.__SUPERCOV_COLUMNS_SNAPSHOT__(), globalThis.__SUPERCOV_COMPACT_SNAPSHOT__(globalThis.__SUPERCOV_COVERAGE_SNAPSHOT__()), JSON.stringify(globalThis.__SUPERCOV_COVERAGE_SNAPSHOT__())];
    const results = [read()];
    const file = runtime.registerProbeV2({ key: "00000000000000cc", points: 3, decisionWidths: [2], defaultCount: 0, selectionPoints: [3, 0], selectionTrees: [] });
    runtime.coverageHit("outside-a-phase");
    phase("attempt:phase:1");
    file.hit(0);
    file.hit(1);
    runtime.mcdcEndV2(file, 0, 1 + 2 + 3, false);
    runtime.compareV2("f.ts:1:2", 1, 2, "<");
    phase("attempt:phase:2");
    file.hit(0);
    runtime.mcdcEndV2(file, 0, 1 + 1, true);
    results.push(read());
    console.log(JSON.stringify(results));
  `).map(([columns, compact, objects]) => ({
    columns: JSON.parse(columns),
    // What the collector stored before: the compact text expanded, then as
    // columns.
    before: columnarEvents(expandSnapshot(JSON.parse(compact))),
    objects: JSON.parse(objects),
  }));
  // Nothing recorded: no columns, an empty list of events.
  assert.equal(JSON.stringify(none.columns), JSON.stringify(none.before));
  assert.equal(JSON.stringify(eventsOfColumns(none.columns)), JSON.stringify(none.objects));
  assert.ok(some.columns.eventColumns.id.length >= 5, JSON.stringify(some.columns));
  assert.equal(JSON.stringify(some.columns), JSON.stringify(some.before));
  // The events as the runtime built them, which a merge with a document that
  // left reads.
  assert.equal(JSON.stringify(eventsOfColumns(some.columns).events), JSON.stringify(some.objects.events));
  assert.equal(JSON.stringify(mergeSnapshots([eventsOfColumns(some.columns)])), JSON.stringify(mergeSnapshots([some.objects])));
  // Anything without columns passes through.
  assert.equal(eventsOfColumns(some.objects), some.objects);
  assert.equal(eventsOfColumns(undefined), undefined);
});

test("a test's record written with its pages' kept texts is its JSON.stringify", async () => {
  const { keepSnapshotText, recordLine } = await import("../../runtime/javascript/snapshots.mjs");
  // As a page writes a snapshot of columns: integer keys, escapes, lone
  // surrogates, numbers of every form, and a string shaped like the record's
  // own placeholder.
  const page = {
    decisions: [{ id: "src/a.ts:3:9", vectors: [{ values: [true, null, false], outcome: true }] }],
    hits: ["src/a.ts:1:1-1:9", "line\nbreak \"quoted\" \\   \ud800 é"],
    eventColumns: {
      types: ["hit", "decision"], phases: ["att:phase:1"], environments: ["browser"],
      id: [0, 1, "src/a.ts:3:9"], type: [0, 0, 1], phase: [0, -1, 0], environment: [0, 0, 0],
      t: [1793741378313, -3, 0.5],
      vector: { 10: { values: [1e21, 1e-7, -1.5], outcome: false }, 2: { values: [true], outcome: true } },
    },
    comparisons: [{ id: "c", outcomes: ["lt", "\u0000supercov-snapshots\u0000"] }],
  };
  const text = JSON.stringify(page);
  const read = JSON.parse(text);
  keepSnapshotText(read, text);
  const empty = { decisions: [], hits: [], events: [] };
  const record = {
    testId: "t1",
    test: 'title "browser":"\u0000supercov-snapshots\u0000"',
    phases: [{ id: "p", browser: [] }],
    browser: [read, empty, read],
    span: [1, 2],
  };
  assert.equal(recordLine(record), JSON.stringify(record));
  assert.equal(recordLine({ ...record, browser: [] }), JSON.stringify({ ...record, browser: [] }));
});

test("a test's own snapshot is a log of numbers, which reads as its events, its hits and each vector once", async () => {
  const runtime = await import("../../runtime/javascript/runtime.mjs");
  runtime.enableRuntimeSnapshotEvidence();
  runtime.resetCoverage("numbers");
  const file = runtime.registerProbeV2({
    file: "src/ref.js", key: "ref", points: 4, selectionPoints: [0, 1], pointAliases: [1, 0, 3, 2], decisionWidths: [2, 1, 30], decisionAliases: [],
  });
  const scope = { version: 1, runId: "run", workerId: "w", testId: "t", testKey: "t", retry: 0, attemptId: "t-0" };
  let clock = 1000;
  tell(() => clock);
  try {
    for (const phaseId of ["t-0:before", "t-0:after"]) {
      runtime.withCoverageCarrier({ scope, phaseId }, () => {
        runtime.coverageHitV2(file, 0);
        runtime.mcdcEndV2(file, 0, 2, true);
        runtime.mcdcEndV2(file, 0, 1, false);
        runtime.mcdcEndV2(file, 1, 2, true);
        clock += 5;
        // Too wide to be numbered: described once, whichever phase it is in.
        runtime.mcdcEndV2(file, 2, 3 ** 30 - 1, true);
        for (let place = 1; place < 4; place += 1) runtime.coverageHitV2(file, place);
      });
    }
    runtime.compareV2("site", 1, 2, 0);
    const { log, ...rest } = runtime.runtimeSnapshot();
    assert.deepEqual(rest, { comparisons: [{ id: "site", outcomes: ["lt"] }] });
    assert.deepEqual(modulesOf(log.modules).map(([key]) => key), ["ref"]);
    assert.deepEqual(log.contexts, [{ phaseId: "t-0:before" }, { phaseId: "t-0:after" }]);
    assert.deepEqual(log.marks.map(([, ...mark]) => mark), [[0, 1000], [0, 5], [1, 0], [1, 5]]);
    assert.deepEqual(log.probes.map(({ type, id }) => [type, id]), [["decision", "~dref.2"]]);
    const wide = { values: Array(30).fill(true), outcome: true };
    const both = { values: [true, null], outcome: true };
    const neither = { values: [false, null], outcome: false };
    const one = { values: [true], outcome: true };
    const seen = unpacked(runtime.runtimeSnapshot());
    // Points 0 and 1 are one, as 2 and 3 are, but not which way each went.
    assert.deepEqual(seen.hits, ["~pref.0", "~pref.2"]);
    assert.deepEqual(seen.decisions, [
      { id: "~dref.0", vectors: [both, neither] }, { id: "~dref.1", vectors: [one] }, { id: "~dref.2", vectors: [wide] },
    ]);
    assert.deepEqual(seen.logicals, [
      { id: "~pref.0", vectors: [{ right: false, truthy: false }, { right: false, truthy: true }] },
      { id: "~pref.2", vectors: [{ right: true, truthy: false }, { right: true, truthy: true }] },
    ]);
    const events = (phaseId, from) => [
      ["hit", "~pref.0", undefined, from], ["decision", "~dref.0", both, from], ["decision", "~dref.0", neither, from],
      ["decision", "~dref.1", one, from], ["decision", "~dref.2", wide, from + 5], ["hit", "~pref.2", undefined, from + 5],
    ].map(([type, id, vector, timestampMs]) => ({ type, id, ...(vector ? { vector } : {}), timestampMs, phaseId, environment: "server" }));
    assert.deepEqual(seen.events, [...events("t-0:before", 1000), ...events("t-0:after", 1005)]);
    // The next test's is its own.
    runtime.resetCoverage("next");
    assert.deepEqual(runtime.runtimeSnapshot(), { log: { modules: "", probes: [], contexts: [], marks: [], ids: "" } });
  } finally {
    tell();
    runtime.resetCoverage();
  }
});

test("a snapshot reads the same, whichever way its writer packed its events", () => {
  const vector = { values: [true, null], outcome: true };
  const plain = {
    comparisons: [{ id: "site", outcomes: ["lt"] }],
    decisions: [{ id: "~dm.0", vectors: [vector] }],
    hits: ["~pm.1", "text"],
    logicals: [{ id: "~pm.1", vectors: [{ right: true, truthy: false }] }],
    events: [
      { type: "hit", id: "~pm.1", timestampMs: 10, environment: "server" },
      { type: "decision", id: "~dm.0", vector, timestampMs: 10, environment: "server" },
      { type: "hit", id: "text", timestampMs: 7, phaseId: "p", environment: "server" },
      { type: "hit", id: "~pm.1", timestampMs: 7, phaseId: "p", environment: "server" },
    ],
  };
  const { comparisons, hits, decisions, logicals } = plain;
  // Base three under a leading 1, the first condition lowest, and then the
  // outcome: 1 0 2 is 11.
  const key = 2 * 11 + 1;
  const log = {
    modules: [["m", 0, 2, 0, 1]], probes: [{ type: "hit", id: "text" }], contexts: [{}, { phaseId: "p" }],
    marks: [[0, 0, 10], [3, 1, -3]], ids: [4 * 1, 4 * (4 * 1 + 2) + 1, 4 * key + 2, 3, 4 * 1],
  };
  const eventRuns = { phases: ["p"], data: [10, -1, 2, 0, -1, -3, 0, 2, 1, 0], decisions: [["~dm.0", [key]]], logicals: [["~pm.1", [2]]] };
  for (const packed of [plain, columnarEvents(plain), { comparisons, log }, { comparisons, hits, eventRuns }])
    assert.deepEqual(unpacked(packed), plain);
  assert.equal(unpacked(undefined), undefined);
  for (const [field, value, reason] of [
    ["log", { ...log, probes: [{ type: "comparison", id: "site", outcome: "lt" }] }, /holds a comparison/],
    ["log", { ...log, probes: [] }, /describes no probe 0/],
    ["eventRuns", { ...eventRuns, data: [10, -1, 0] }, /invalid event run/],
    ["eventRuns", { ...eventRuns, data: [0.5, -1, 1, 0] }, /invalid event run/],
    ["eventRuns", { ...eventRuns, data: [10, -1, 1, -5] }, /invalid event reference/],
    ["eventRuns", { ...eventRuns, decisions: [["~dm.0", [0]]] }, /invalid decision key/],
    ["eventRuns", { ...eventRuns, logicals: [["~pm.1", [4]]] }, /invalid logical outcome/],
  ])
    assert.throws(() => unpacked({ hits, [field]: value }), reason);
});
