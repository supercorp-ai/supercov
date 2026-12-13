import assert from "node:assert/strict";
import test from "node:test";
import { resolve } from "node:path";
import { setupVitest } from "../../runtime/javascript/vitestWorker.mjs";

test("a second Vitest setup in the same worker starts its own attempts", () => {
  const started = [];
  const runtime = {
    enableRuntimeSnapshotEvidence() {},
    coverageSnapshotColumns() { return { hits: [], decisions: [] }; },
    takeNodeAssertionPhases() { return []; },
    activateCoverageScope(scope) { if (scope) started.push([scope.testId, scope.retry]); },
    resetCoverage() {},
  };
  const task = { id: "a", file: { id: "f", filepath: resolve("a.test.ts") }, name: "same", result: { state: "pass" } };
  function hooks() {
    let before, after;
    setupVitest({
      beforeEach(fn) { before = fn; },
      afterEach(fn) { after = fn; },
      afterAll() {},
    }, runtime);
    return () => { before({ task }); after({ task }); };
  }
  const first = hooks();
  first();
  first();
  hooks()();
  first();
  assert.deepEqual(started, [["vitest:a", 0], ["vitest:a", 1], ["vitest:a", 0], ["vitest:a", 2]]);
});
