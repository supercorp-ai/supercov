// Whose a probe is, where contexts change (runtime.mjs, "The clock"). A process
// makes no async hook of Supercov's before it enters a context, and a file of
// node:test, where Node's test runner has a hook itself, none at all until its
// program can be called back in the middle of a call of its own.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import * as Module from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { attemptEvents, journalEvents } from "./fixtures/attempt-events.mjs";

const runtime = new URL("../../runtime/javascript/", import.meta.url);
const preload = fileURLToPath(new URL("v8CoverageHook.cjs", runtime));
const fixture = fileURLToPath(new URL("fixtures/contexts.mjs", import.meta.url));
// Where Node tells of each `import`, Supercov knows what a program can do.
const told = typeof Module.registerHooks === "function";
const { NODE_TEST_CONTEXT, NODE_OPTIONS, SUPERCOV_CONTEXT, ...env } = process.env;
// Until 24.23 and 26.14 the runner had a hook, with which Node numbers promises.
const hooked = spawnSync(process.execPath, ["--input-type=module", "--eval", `
  import { test } from "node:test";
  test("a promise", () => { process.exitCode = Object.getOwnPropertySymbols((async () => {})()).length; });
`], { env }).status !== 0;

const listed = (directory) => {
  try {
    return readdirSync(directory).map((name) => join(directory, name));
  } catch {
    return [];
  }
};
/** How many hooks a scenario had made, and each probe's contexts: by Node's own store, and by the evidence. */
function contexts(t, scenario, options = []) {
  const root = mkdtempSync(join(tmpdir(), "supercov-contexts-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const { status, stdout, stderr } = spawnSync(process.execPath, ["--require", preload, "--import", new URL("register.mjs", runtime).href, ...options, "--test-reporter=tap", fixture, scenario, join(root, "told")], {
    env: { ...env, SUPERCOV_RUN_ID: "contexts", SUPERCOV_EVIDENCE_DIR: join(root, "evidence"), SUPERCOV_SERVER_EVIDENCE_ROOT: join(root, "server") },
    encoding: "utf8",
    timeout: 30_000,
  });
  assert.equal(status, 0, stdout + stderr);
  const { made, told } = JSON.parse(readFileSync(join(root, "told"), "utf8"));
  const records = listed(join(root, "evidence")).filter((name) => name.endsWith(".mcdc.jsonl")).flatMap((name) => readFileSync(name, "utf8").trimEnd().split("\n").map((line) => JSON.parse(line)));
  const events = [
    ...records.flatMap(({ scope, server }) => server.log ? attemptEvents(server, scope) : []),
    ...["attempts", "background"].flatMap((kind) => listed(join(root, "server", "contexts", kind)).flatMap(journalEvents)),
  ].filter(({ type, id }) => type === "hit" && !id.startsWith("~"));
  const each = (list) => [...new Set(list.map((entry) => entry.join(" | ")))].sort();
  return { made, told: each(told.map(([name, attempt, phase]) => [name, attempt, phase])), recorded: each(events.map(({ id, scope, phaseId }) => [id, scope?.attemptId ?? null, phaseId ?? null])) };
}

// Node adds properties to each promise it tells a hook of, and could not to one
// that a test had frozen, as a library that hands out what can't be changed
// does: the process ended there. This is a runner with no hook of its own.
test("a frozen promise is waited for, and what follows is of the context that waits", (t) => {
  const root = mkdtempSync(join(tmpdir(), "supercov-frozen-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const program = `
    import { coverageHit, withCoverageCarrier } from ${JSON.stringify(new URL("runtime.mjs", runtime).href)};
    const pause = () => new Promise((done) => setTimeout(done, 2));
    await Promise.all(["one", "two"].map((name) => {
      const scope = { version: 1, runId: "frozen", workerId: "worker", testId: name, testKey: name, retry: 0, attemptId: name };
      return withCoverageCarrier({ version: 1, scope }, async () => {
        coverageHit("begins");
        for (const promise of [pause(), Promise.resolve().then(pause)])
          await Object.freeze(promise.then(() => coverageHit("frozen")));
        coverageHit("goes on");
      });
    }));
    coverageHit("ends");
  `;
  const { status, stderr } = spawnSync(process.execPath, ["--require", preload, "--input-type=module", "--eval", program], {
    env: { ...env, SUPERCOV_RUN_ID: "frozen", SUPERCOV_SERVER_EVIDENCE_ROOT: root },
    encoding: "utf8",
    timeout: 30_000,
  });
  assert.equal(status, 0, stderr);
  const recorded = ["attempts", "background"].flatMap((kind) => listed(join(root, "frozen", kind)).flatMap(journalEvents)).filter(({ type }) => type === "hit").map(({ id, scope }) => `${scope?.attemptId ?? "none"}: ${id}`);
  assert.deepEqual([...new Set(recorded)].sort(), ["none: ends", ...["one", "two"].flatMap((name) => ["begins", "frozen", "goes on"].map((id) => `${name}: ${id}`))]);
});

const once = ["_http_common", "async_hooks", "inspector", "vm"].map((name) => `node:${name}`);
for (const [scenario, hooks] of Object.entries({
  calls: 0,
  stream: 0,
  emitter: 1,
  kept: 1,
  replaced: 1,
  overwritten: 1,
  ticks: 1,
  binding: 1,
  "late binding": 1,
  addon: 1,
  loop: 1,
  ...Object.fromEntries(once.flatMap((name) => [[name, 1], [`late ${name}`, 1]])),
}))
  test(`a probe is of the context its code ran in: ${scenario}`, (t) => {
    const { made, told: expected, recorded } = contexts(t, scenario);
    assert.ok(expected.length > 2);
    assert.deepEqual(recorded, expected);
    assert.equal(made, told && hooked ? hooks : 1);
    // So it is with a hook from the first test on.
    const always = contexts(t, scenario, ["--import", 'data:text/javascript,import "node:async_hooks"']);
    assert.equal(always.made, 1);
    assert.equal(always.recorded.length, expected.length);
    assert.deepEqual(always.recorded, always.told);
  });
