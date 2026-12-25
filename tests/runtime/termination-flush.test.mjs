// Evidence buffered for the current turn is written by a flush that "exit"
// schedules, and "exit" does not run when a signal ends a process. A suite that
// stops a gateway it started kills the child and moves on, so that child's last
// batch went to the grave with it: the test that caused the coverage lost it,
// and the loss was silent and timing-dependent, which is the worst shape a
// measurement bug can take.
import assert from "node:assert/strict";
import test from "node:test";
import { spawn } from "node:child_process";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import Module from "node:module";
import { tmpdir } from "node:os";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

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
  runtime.beginBufferedServerEvidence({ version: 1, runId: "run", workerId: "worker", testId: "test", attemptId: "next" });
  // Said once there is something to write again: the second signal follows.
  writeSync(1, given.join() + (this === process) + process.listenerCount("SIGTERM") + " ");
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

// Vitest's pool ends each worker by a signal. What Node compiled of the
// packages the worker loaded is for the workers after it, and Node writes it
// only where a process ends itself: left to end at once, every worker of a
// suite compiled all of them again.
test("a worker the pool ends leaves what Node compiled to the next", { ...unix, skip: unix.skip || (!Module.enableCompileCache && "This Node keeps no compiled code") }, async (t) => {
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-worker-code-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const own = (name) => resolve(import.meta.dirname, "../../runtime/javascript", name);
  const { NODE_COMPILE_CACHE, NODE_DISABLE_COMPILE_CACHE, NODE_V8_COVERAGE, NODE_OPTIONS, ...env } = process.env;
  const child = spawn(process.execPath, ["--require", own("v8CoverageHook.cjs"), "-e", `
require(${JSON.stringify(own("vitestCache.cjs"))}).installCompileCache(process.env.SUPERCOV_COMPILE_CACHE);
process.stdout.write("ready" + process.listenerCount("SIGTERM"));
setInterval(() => {}, 1000);
`], { stdio: ["ignore", "pipe", "inherit"], env: { ...env, SUPERCOV_COMPILE_CACHE: directory } });
  const ended = new Promise((done) => child.once("close", (code, signal) => done({ code, signal })));
  assert.equal(String(await new Promise((done) => child.stdout.once("data", done))), "ready0");
  child.kill("SIGTERM");
  assert.deepEqual(await ended, { code: null, signal: "SIGTERM" });
  const left = readdirSync(resolve(directory, "node"), { recursive: true, withFileTypes: true });
  assert.ok(left.some((entry) => entry.isFile()));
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
