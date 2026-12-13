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

test("preloaded Vitest setup needs no module requests from the runner", async (t) => {
  const { readFileSync } = await import("node:fs");
  const source = readFileSync(new URL("../../runtime/javascript/vitest.mjs", import.meta.url), "utf8");
  // A data URL cannot resolve any of the adapter's imports. A dependency
  // request before Vitest has loaded the test would fail this check.
  const hooks = { beforeEach() {}, afterEach() {}, afterAll() {} };
  const runtime = {};
  const setups = [];
  for (const [name, value] of Object.entries({
    __vitest_index__: hooks,
    __SUPERCOV_DIRECT_RUNTIME__: runtime,
    __SUPERCOV_VITEST_SETUP__: (api, recorder) => setups.push([api, recorder]),
  })) {
    const original = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true });
    t.after(() => {
      if (original) Object.defineProperty(globalThis, name, original);
      else delete globalThis[name];
    });
  }
  for (const file of ["a", "b"])
    await import("data:text/javascript," + encodeURIComponent(source) + "#" + file);
  assert.equal(setups.length, 2);
  for (const [api, recorder] of setups) {
    assert.equal(api, hooks);
    assert.equal(recorder, runtime);
  }
});
