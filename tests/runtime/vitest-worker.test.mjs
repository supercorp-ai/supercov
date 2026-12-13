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

test("workers consult the runner again after a Vite graph invalidation", async (t) => {
  const { shareViteFiles } = await import("../../runtime/javascript/vitestReporter.mjs");
  const { useViteFiles } = await import("../../runtime/javascript/vitestWorker.mjs");
  const { mkdtempSync, writeFileSync, mkdirSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const tmpDir = mkdtempSync(resolve(tmpdir(), "supercov-delivery-"));
  const old = process.env.SUPERCOV_VITE_TABLE;
  t.after(() => {
    rmSync(tmpDir, { recursive:true, force:true });
    if (old === undefined) delete process.env.SUPERCOV_VITE_TABLE;
    else process.env.SUPERCOV_VITE_TABLE = old;
  });
  const result = { code:"first" };
  const id = resolve(tmpDir, "web", "one");
  const rpc = { async fetch(name, mode) { return {id: name === "/app" && mode === "web" ? result.id : "miss"}; } };
  const vitenode = { fetchCaches:{}, async fetchResult() { return result; } };
  const moduleGraph = { invalidateModule() { result.id="changed"; } };
  const project = { tmpDir, vitenode, vite:{ moduleGraph } };
  const publish = shareViteFiles({ version:"3.0.6", config:{ pool:"forks" }, projects:[project] });
  await vitenode.fetchResult("/app","web");
  publish();
  const state = {ctx:{pool:"forks"}, rpc};
  useViteFiles(state,process.env.SUPERCOV_VITE_TABLE,false,assert.fail);
  assert.equal(state.rpc,rpc);
  mkdirSync(resolve(tmpDir,"web"),{recursive:true});
  writeFileSync(id,result.code);
  result.id=id;
  publish();
  let restore;
  useViteFiles(state,process.env.SUPERCOV_VITE_TABLE,true,fn=>{restore=fn;});
  assert.deepEqual(await state.rpc.fetch("/app","web"),{id});
  result.id="wrong";
  await assert.rejects(state.rpc.fetch("/app","web"),/Vite changed/);
  result.id=id;
  restore();
  assert.equal(state.rpc,rpc);
  useViteFiles(state,process.env.SUPERCOV_VITE_TABLE,false,fn=>{restore=fn;});
  assert.notEqual(state.rpc,rpc);
  assert.deepEqual(await state.rpc.fetch("/app","ssr"),{id:"miss"});
  assert.deepEqual(await state.rpc.fetch("/other","web"),{id:"miss"});
  const original=rpc.fetch;
  rpc.fetch=assert.fail;
  assert.deepEqual(await state.rpc.fetch("/app","web"),{id});
  rpc.fetch=original;
  const previous = state.rpc.fetch;
  rpc.onCollected = () => "ready";
  assert.equal(state.rpc.onCollected(), "ready");
  assert.equal(state.rpc, rpc);
  result.id = "changed";
  assert.deepEqual(await previous("/app","web"),{id:"changed"});
  restore();
  result.id = id;
  useViteFiles(state,process.env.SUPERCOV_VITE_TABLE,false,fn=>{restore=fn;});
  moduleGraph.invalidateModule();
  assert.deepEqual(await state.rpc.fetch("/app","web"),{id:"changed"});
  restore();
  assert.equal(state.rpc,rpc);
});
