import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import test from "node:test";
import { useViteFiles } from "../../runtime/javascript/vitestCache.cjs";
import { shareViteFiles } from "../../runtime/javascript/vitestReporter.mjs";

function setup(t) {
  const tmpDir = mkdtempSync(resolve(tmpdir(), "supercov-delivery-"));
  t.after(() => rmSync(tmpDir, { recursive: true, force: true }));
  const providedContext = {};
  const web = new Map();
  const id = resolve(tmpDir, "source.ts");
  function add(name, request = name) {
    const file = resolve(tmpDir, "web", createHash("sha1").update(request).digest("hex"));
    mkdirSync(resolve(tmpDir, "web"), { recursive: true });
    writeFileSync(file, "first");
    web.set(name, { timestamp: 2, result: { id: file, code: "first" } });
    return file;
  }
  const file = add(id);
  const graph = { invalidateModule() { return this; } };
  const env = { invalidateModule() {}, onFileDelete() {} };
  const project = {
    tmpDir,
    provide(key, value) { providedContext[key] = value; },
    getProvidedContext() { return providedContext; },
    vitenode: {
      fetchCaches: { web },
      getChangedModule() { return { lastHMRTimestamp: 1, lastInvalidationTimestamp: 2 }; },
    },
    vite: { config: { root: tmpDir }, moduleGraph: graph, environments: { web: { moduleGraph: env } } },
  };
  const vitest = { version: "3.0.6", config: { pool: "forks" }, projects: [project] };
  const rpc = {
    async fetch() { return { id: "server" }; },
    onCollected() { return "ready"; },
  };
  const state = { ctx: { pool: "forks" }, providedContext, rpc };
  const sharing = shareViteFiles(vitest);
  const table = providedContext.__supercov_vite_files__;
  function child() {
    const catalogue = JSON.parse(readFileSync(table, "utf8"));
    assert.equal(catalogue.pid, process.pid);
    writeFileSync(table, JSON.stringify({ ...catalogue, pid: process.ppid }));
    return useViteFiles(state);
  }
  return { add, web, id, file, graph, env, project, vitest, state, rpc, sharing, table, child };
}

test("Vitest shares only this parent's completed transforms, until collection ends", async (t) => {
  const { web, add, sharing, state, table, id, file, child, rpc, project } = setup(t);
  const rooted = add(id + "-rooted", "/source.ts-rooted");
  const stale = id + "-old";
  add(stale);
  web.get(stale).timestamp = 1;
  add(id + "?query");
  web.set(id + "-alias", web.get(id));
  web.set(id + "-external", { result: { externalize: id } });
  web.set(id + "-unfinished", { result: { code: "pending" } });
  assert.equal(shareViteFiles({ version: "3.2.6", config: { pool: "forks" }, projects: [project] }), undefined);
  assert.equal(useViteFiles(state), undefined);
  sharing.publish();
  assert.equal(useViteFiles(state), undefined);
  const restore = child();
  assert.deepEqual(await state.rpc.fetch(id, "web"), { id: file });
  assert.deepEqual(await state.rpc.fetch("/source.ts-rooted", "web"), { id: rooted });
  for (const other of [id+"-rooted", stale, id+"-alias", id+"?query", id+"-external", id+"-unfinished"]) {
    assert.deepEqual(await state.rpc.fetch(other, "web"), { id: "server" });
  }
  assert.deepEqual(await state.rpc.fetch(id, "ssr"), { id: "server" });
  const held = state.rpc.fetch;
  assert.equal(state.rpc.onCollected(), "ready");
  assert.equal(state.rpc, rpc);
  assert.deepEqual(await held(id, "web"), { id: "server" });
  restore();
  assert.equal(useViteFiles({ ...state, ctx: { pool: "threads" } }), undefined);
  assert.equal(useViteFiles({ ...state, ctx: { pool: "forks", invalidates: [id] } }), undefined);
  const cleanup = useViteFiles(state);
  rmSync(file);
  assert.deepEqual(await state.rpc.fetch(id, "web"), { id: "server" });
  cleanup();
  assert.equal(state.rpc, rpc);
  sharing.close();
  assert.equal(existsSync(table), false);
  assert.equal(project.getProvidedContext().__supercov_vite_files__, table);
});

test("invalidation or eviction retires all copies of the shared table", async (t) => {
  for (const op of ["invalidate", "deleteFile", "replace", "delete", "clear", "close"]) {
    const { graph, env, web, sharing, state, id, file, table, child } = setup(t);
    const original = graph.invalidateModule;
    sharing.publish();
    const restore = child();
    web.set("other", {});
    assert.deepEqual(await state.rpc.fetch(id, "web"), { id: file });
    if (op === "invalidate") assert.equal(graph.invalidateModule(), graph);
    if (op === "deleteFile") env.onFileDelete(id);
    if (op === "replace") web.set(id, {});
    if (op === "delete") assert.equal(web.delete(id), true);
    if (op === "clear") web.clear();
    if (op === "close") sharing.close();
    sharing.publish();
    assert.equal(existsSync(table), false);
    assert.deepEqual(await state.rpc.fetch(id, "web"), { id: "server" });
    assert.equal(graph.invalidateModule, original);
    assert.equal(web.set, Map.prototype.set);
    assert.equal(Object.hasOwn(web, "set"), false);
    restore();
    sharing.close();
  }
});

test("watch, other protocols and an occupied context keep the original RPC", () => {
  const base = { version: "3.1.4", config: { pool: "forks" }, projects: [{}] };
  for (const change of [{}, { version: "4.0.0" }, { projects: [{}, {}] },
    { config: { pool: "threads" } }, { config: { pool: "forks", watch: true } }]) {
    assert.equal(shareViteFiles({ ...base, ...change }), undefined);
  }
});
