// Evidence buffered for the current turn is written by a flush that "exit"
// schedules, and "exit" does not run when a signal ends a process. A suite that
// stops a gateway it started kills the child and moves on, so that child's last
// batch went to the grave with it: the test that caused the coverage lost it,
// and the loss was silent and timing-dependent, which is the worst shape a
// measurement bug can take.
import assert from "node:assert/strict";
import test from "node:test";
import { spawn } from "node:child_process";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

const runtime = await import(
  pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href
);

const runtimeUrl = JSON.stringify(pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href);
// A program that has something to write, from its first turn on.
const measured = `
import { writeSync } from "node:fs";
import * as runtime from ${runtimeUrl};
runtime.flushOnTermination(() => writeSync(1, "written "));
runtime.beginBufferedServerEvidence({ version: 1, runId: "run", workerId: "worker", testId: "test", attemptId: "attempt" });
`;
function program(source) {
  const child = spawn(process.execPath, ["--input-type=module", "-e", measured + source], {
    stdio: ["ignore", "pipe", "ignore"],
    env: { ...process.env, SUPERCOV_EVIDENCE_DIR: "unused" },
  });
  let said = "";
  child.stdout.on("data", (data) => { said += data; });
  const ended = new Promise((done) => child.once("close", (code, signal) => done({ code, signal, said })));
  const says = async (word) => {
    while (!said.includes(word)) await new Promise((done) => child.stdout.once("data", done));
  };
  return { child, ended, says };
}
const unix = { skip: process.platform === "win32" && "Windows ends a process at once", timeout: 20000 };

test("a signal waits for the turn it comes in", unix, async () => {
  const { child, ended, says } = program(`
writeSync(1, "ready ");
const until = Date.now() + 300;
while (Date.now() < until);
writeSync(1, "over ");
setInterval(() => {}, 1000);
`);
  await says("ready");
  child.kill("SIGTERM");
  assert.deepEqual(await ended, { code: null, signal: "SIGTERM", said: "ready over written " });
});

test("what a process did before it ends itself is written", unix, async () => {
  for (const [source, code, signal] of [
    ["process.kill(process.pid)", null, "SIGTERM"],
    ["process.kill(process.pid, 'SIGKILL')", null, "SIGKILL"],
    ["process.abort()", null, "SIGABRT"],
    ["process.exit(3)", 3, null],
    ...(process.execve ? [["process.execve(process.execPath, [process.execPath, '-e', 'process.exit(4)'])", 4, null]] : []),
  ])
    assert.deepEqual(await program(`${source}; writeSync(1, "went on ");`).ended, { code, signal, said: "written " }, source);
});

test("a program's own handling of a signal is as without Supercov", unix, async () => {
  const { child, ended, says } = program(`
const signals = ["SIGTERM", "SIGINT", "SIGHUP"];
writeSync(1, signals.map((name) => process.listenerCount(name) + "" + process.emit(name)).join() + " ");
process.once("SIGTERM", function (...given) {
  writeSync(1, given.join() + (this === process) + process.listenerCount("SIGTERM") + " ");
  runtime.beginBufferedServerEvidence({ version: 1, runId: "run", workerId: "worker", testId: "test", attemptId: "next" });
});
writeSync(1, "ready ");
setInterval(() => {}, 1000);
`);
  await says("ready");
  child.kill("SIGTERM");
  await says("true0");
  child.kill("SIGTERM");
  assert.deepEqual(await ended, { code: null, signal: "SIGTERM", said: "0false,0false,0false ready SIGTERM,15true0 written " });
});

// A regression here does not fail, it hangs -- the child simply never dies --
// so the deadline is what turns it back into a test result.
test("a process with no handler of its own still dies from the signal", { timeout: 20000 }, async () => {
  // Listening for a signal suppresses the default action that ends the
  // process. Getting this wrong would be far worse than the loss it fixes:
  // every suite that stops a server it started would hang instead.
  const child = spawn(
    process.execPath,
    [
      "--input-type=module",
      "-e",
      `import ${JSON.stringify(pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href)};` +
        `process.stdout.write('ready');setInterval(() => {}, 1000);`,
    ],
    { stdio: ["ignore", "pipe", "ignore"] },
  );
  try {
    await new Promise((done) => child.stdout.once("data", done));
    child.kill("SIGTERM");
    // A child that ignores the signal would otherwise hold this test open for
    // as long as the runner allows, so the wait is bounded and the survivor is
    // reported rather than left to stall the suite.
    const outcome = await Promise.race([
      new Promise((done) => child.once("exit", (code, signal) => done({ code, signal }))),
      new Promise((done) => setTimeout(() => done({ survived: true }), 10000)),
    ]);
    assert.equal(
      outcome.signal,
      "SIGTERM",
      outcome.survived
        ? "the child survived SIGTERM: the handler suppressed the default action without restoring it"
        : `expected death by SIGTERM, got code ${outcome.code}`,
    );
  } finally {
    child.kill("SIGKILL");
  }
});

// B21. A branch outcome used to be recorded only when control left the
// construct: the generated `finally` called tryEnd/loopEnd. `process.exit()`
// does not run `finally`, so a catch that ran -- and whose statements were
// credited, because statement probes fire in place -- was reported as never
// entered. The report contradicted itself, and on a project at 100% the only
// way to make it agree was to delete a correct error path.
test("a branch outcome is recorded when it happens, not when the construct is left", () => {
  const hits = () => new Set(runtime.coverageSnapshot().hits);

  runtime.resetCoverage("try-frame");
  const caught = runtime.tryBegin("t:success", "t:catch");
  runtime.tryCatch(caught, undefined);
  assert.ok(
    hits().has("t:catch"),
    "entering a catch must record it before any finally runs",
  );
  assert.ok(!hits().has("t:success"), "the try did not complete without catching");
  // Completing the construct must not then add the other outcome.
  runtime.tryEnd(caught);
  assert.ok(!hits().has("t:success"), "a caught try never completed normally");

  // The success outcome is only knowable at the end, and still works.
  runtime.resetCoverage("try-success");
  const clean = runtime.tryBegin("s:success", "s:catch");
  runtime.tryEnd(clean);
  assert.deepEqual([...hits()], ["s:success"]);

  runtime.resetCoverage("loop-frame");
  const loop = runtime.loopBegin("l:zero", "l:entered");
  runtime.loopEntered(loop);
  assert.ok(
    hits().has("l:entered"),
    "entering a loop must record it before any finally runs",
  );
  // Iterating again must not record the entry twice; a loop counts once.
  runtime.loopEntered(loop);
  runtime.loopEnd(loop);
  assert.deepEqual([...hits()], ["l:entered"]);

  runtime.resetCoverage("loop-zero");
  const empty = runtime.loopBegin("z:zero", "z:entered");
  runtime.loopEnd(empty);
  assert.deepEqual([...hits()], ["z:zero"]);
});
