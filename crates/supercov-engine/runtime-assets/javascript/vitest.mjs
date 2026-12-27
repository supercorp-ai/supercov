import { createHash } from "node:crypto";
import { createRequire } from "node:module";
import { relative, resolve, sep } from "node:path";
import * as vitest from "vitest";
const { afterAll } = vitest;
// Supercov's own files as this process has them, past Node's loader. For an
// environment that is a page's, Vite makes `new URL("./", import.meta.url)` a
// place on the page's server, or a name that is not there: so not in one piece.
const here = import.meta.url;
const { part } = process[Symbol.for(`supercov ${new URL("./", here).href}`)] ?? { part: createRequire(here) };
const { inferTestProvenance, testTags } = part("./provenance.cjs");
const { strongJob } = part("./strongJob.cjs");
const { appendEvidenceRecord, ownCrypto } = part("./atomic.cjs");
const { installCompileCache, saveCompileCache, useViteFiles } = part("./vitestCache.cjs");
const { follow } = part("./vitestHooks.cjs");
// Before a test can replace one of its functions.
ownCrypto();
// From here on Node finds what the test file loads (moduleHooks.cjs).
process[Symbol.for("supercov.resolvedStart")]?.();
const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
const attempts = new Map();
// The clock as it is now: a test that fakes timers fakes `performance.now`
// too, and a duration read from it can come out negative.
const realNow = performance.now.bind(performance);
// Under a pool that gives each test file a context of its own, the context's.
const runtime = globalThis.__SUPERCOV_DIRECT_RUNTIME__ ?? await import("./runtime.mjs");
// Vitest persists one in-memory runtime snapshot per test. Writing the same
// events through the server JSONL transport would be both redundant and
// unattributed, and turns hot unit-test loops into synchronous filesystem IO.
runtime.enableRuntimeSnapshotEvidence();
// Each worker compiles the instrumented modules from what the workers before
// it compiled, and leaves what it compiled for the ones after.
installCompileCache(process.env["SUPERCOV_COMPILE_CACHE"]);
afterAll(saveCompileCache);
const restoreFetch = useViteFiles(globalThis.__vitest_worker__);
if (restoreFetch)
    afterAll(restoreFetch);
function attemptStatus(state) {
    if (state === "pass")
        return "passed";
    if (state === "fail")
        return "failed";
    if (state === "skip" || state === "todo")
        return "skipped";
    return "unknown";
}
function titlePath(task) {
    const names = [task.name];
    let suite = task.suite;
    while (suite?.name) {
        names.unshift(suite.name);
        suite = suite.suite;
    }
    return names;
}
function writeEvidence(payload) {
    if (!evidenceDirectory)
        return;
    appendEvidenceRecord(resolve(process.cwd(), evidenceDirectory), "vitest-worker", payload);
}
// What a test file did while none of its tests ran is the file's, and no
// test's: its modules and `beforeAll` hooks before the first test, then a
// `beforeAll` of a later `describe`, an `afterAll`, async work a test left
// going. The end of a test clears what it ran, so what is there at the next
// one's start, or at the file's end, is that work.
function writeFileWork(file, id, title) {
    const snapshot = runtime.runtimeSnapshot();
    if (!snapshot.log.ids.length)
        return;
    const testFile = localFile(file);
    writeEvidence({
        testId: `vitest:${file.id}:${id}`,
        test: `${testFile} > ${title}`,
        testFile,
        title,
        retry: 0,
        status: "passed",
        provenance: inferTestProvenance({
            runner: "vitest",
            file: testFile,
            project: file.projectName,
            explicitKind: process.env["SUPERCOV_TEST_KIND"],
        }),
        role: "setup",
        runtime: [snapshot],
        browser: [],
        server: [],
    });
}
function localFile(file) {
    return relative(process.cwd(), file.filepath).split(sep).join("/");
}
// How many attempts of tests this file has started.
let started = 0;
function testStarts(task, context) {
    // A strong pass's job (strongJobs.mjs, where the run also had browser
    // tests): its own tests, none after its first failure.
    const job = strongJob();
    if (job && (job.stopped || !job.selects(task.file.filepath, `vitest:${task.id}`)))
        context.skip();
    if (started === 0)
        writeFileWork(task.file, "setup", "module setup");
    else
        writeFileWork(task.file, `between:${started}`, "between tests");
    started += 1;
    const testId = `vitest:${task.id}`;
    const retry = attempts.get(testId) ?? 0;
    attempts.set(testId, retry + 1);
    const testKey = createHash("sha256").update(testId).digest("hex").slice(0, 24);
    const scope = {
        version: 1,
        runId: process.env["SUPERCOV_RUN_ID"] ?? "unscoped",
        workerId: `vitest-${process.env["VITEST_POOL_ID"] ?? process.pid}`,
        testId,
        testKey,
        retry,
        attemptId: `${testKey}-${retry}`,
    };
    runtime.activateCoverageScope(scope);
    runtime.resetCoverage(testId);
    return { scope, began: realNow() };
}
// `began`: for the time it took. The strong pass orders a mutant's tests by it
// and sets their time limits from it.
function testEnds(task, { scope, began }, state) {
    if (state === "fail")
        strongJob()?.fail();
    const testFile = localFile(task.file);
    const payload = {
        testId: scope.testId,
        scope,
        test: [...titlePath(task)].join(" > "),
        testFile,
        title: task.name,
        retry: scope.retry,
        status: attemptStatus(state),
        durationMs: Math.max(0, Math.round(realNow() - began)),
        provenance: inferTestProvenance({
            runner: "vitest",
            file: testFile,
            project: task.file.projectName,
            explicitKind: process.env["SUPERCOV_TEST_KIND"],
            tags: testTags(task.tags, [...titlePath(task)]),
        }),
        phases: runtime.takeNodeAssertionPhases(scope),
        runtime: [runtime.runtimeSnapshot()],
        browser: [],
        server: [],
    };
    writeEvidence(payload);
    runtime.activateCoverageScope();
    // What runs from here to the next test is the file's (writeFileWork).
    runtime.resetCoverage(`vitest:${task.file.id}:between`);
}
function fileEnds(file) {
    if (started === 0)
        writeFileWork(file, "setup", "module setup");
    else
        writeFileWork(file, "after", "after the tests");
}
// Vitest before 4.1 has the suite in a module of its own.
const suiteModule = "vitest/suite";
const { getCurrentSuite } = vitest.TestRunner ?? await import(/* @vite-ignore */ suiteModule);
follow(vitest, getCurrentSuite(), { starts: testStarts, ends: testEnds, over: fileEnds });
