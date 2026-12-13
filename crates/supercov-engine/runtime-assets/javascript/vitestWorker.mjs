import { appendFileSync, existsSync, readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { relative, resolve, sep } from "node:path";
import { inferTestProvenance, testTags } from "./provenance.mjs";
import { strongJob } from "./strongJob.mjs";
import { appendEvidenceRecord, installCompileCache, saveCompileCache } from "./atomic.mjs";

// A worker can load many test files. Each setup gets fresh hooks and attempt
// state even when Node has already loaded this module for the previous file.
export function setupVitest({ beforeEach, afterEach, afterAll }, runtime) {
    const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
    const emittedSetupFiles = new Set();
    const attempts = new Map();
    const activeScopes = new Map();
    // When each test began, for the time it took: the strong pass orders a
    // mutant's tests by it and sets their time limits from it.
    const startedAt = new Map();
    // The clock as it is now: a test that fakes timers fakes `performance.now`
    // too, and a duration read from it can come out negative.
    const realNow = performance.now.bind(performance);
    // Vitest persists one in-memory runtime snapshot per test. Writing the same
    // events through the server JSONL transport would be both redundant and
    // unattributed, and turns hot unit-test loops into synchronous filesystem IO.
    runtime.enableRuntimeSnapshotEvidence(true);
    // Each worker compiles the instrumented modules from what the workers before
    // it compiled, and leaves what it compiled for the ones after.
    installCompileCache(process.env["SUPERCOV_COMPILE_CACHE"]);
    afterAll(saveCompileCache);
    useViteFiles(globalThis.__vitest_worker__, process.env.SUPERCOV_VITE_TABLE, process.env.SUPERCOV_VERIFY_VITE_TABLE, afterAll);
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
    // Work a test file did while none of its tests ran: a `beforeAll` of a
    // later `describe`, an `afterAll`, async work a test left going. It is the
    // file's, as its module setup is, and no test's: written as one more setup
    // record of the file. A test's afterEach clears what it ran, so what is
    // there at the next test's start, or at the file's end, is that work.
    const fileWork = new Map();
    function writeFileWork(file, testFile, title) {
        const snapshot = runtime.coverageSnapshotColumns(true);
        if (!snapshot.probeRuns && !snapshot.hits.length && !(snapshot.eventRuns ?? snapshot).decisions.length)
            return;
        const nth = (fileWork.get(file.id) ?? 0) + 1;
        fileWork.set(file.id, nth);
        writeEvidence({
            testId: `vitest:${file.id}:between:${nth}`,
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
    // The file this worker is running: hooks take no argument, since Vitest 3
    // and later read a hook's first parameter as a fixture context.
    let currentFile;
    afterAll(() => {
        const file = currentFile;
        if (!file?.filepath)
            return;
        const testFile = relative(process.cwd(), file.filepath).split(sep).join("/");
        if (emittedSetupFiles.has(testFile))
            writeFileWork(file, testFile, "after the tests");
    });
    // The test a hook runs for: Vitest before 0.30 gives it as `meta`, and
    // gives an afterEach hook no context of its test where its beforeEach had one.
    let currentTask;
    beforeEach((context) => {
        const task = context.task ?? context.meta;
        currentTask = task;
        currentFile = task.file;
        // A strong pass's job (strongJobs.mjs, where the run also had browser
        // tests): its own tests, none after its first failure.
        const job = strongJob();
        if (job && (job.stopped || !job.selects(task.file.filepath, `vitest:${task.id}`))) {
            context.skip();
            return;
        }
        const testFile = relative(process.cwd(), task.file.filepath)
            .split(sep)
            .join("/");
        if (!emittedSetupFiles.has(testFile)) {
            emittedSetupFiles.add(testFile);
            // The snapshot as its evidence carries it, its events as columns.
            const setupSnapshot = runtime.coverageSnapshotColumns(true);
            if (setupSnapshot.probeRuns || setupSnapshot.hits.length || (setupSnapshot.eventRuns ?? setupSnapshot).decisions.length) {
                writeEvidence({
                    testId: `vitest:${task.file.id}:setup`,
                    test: `${testFile} > module setup`,
                    testFile,
                    title: "module setup",
                    retry: 0,
                    status: "passed",
                    provenance: inferTestProvenance({
                        runner: "vitest",
                        file: testFile,
                        project: task.file.projectName,
                        explicitKind: process.env["SUPERCOV_TEST_KIND"],
                    }),
                    role: "setup",
                    runtime: [setupSnapshot],
                    browser: [],
                    server: [],
                });
            }
        }
        else {
            writeFileWork(task.file, testFile, "between tests");
        }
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
        activeScopes.set(task.id, scope);
        startedAt.set(task.id, realNow());
        runtime.activateCoverageScope(scope);
        runtime.resetCoverage(testId);
    });
    afterEach((context) => {
        const task = context?.task ?? context?.meta ?? currentTask;
        if (task.result?.state === "fail")
            strongJob()?.fail();
        const testFile = relative(process.cwd(), task.file.filepath)
            .split(sep)
            .join("/");
        const scope = activeScopes.get(task.id);
        const retry = scope?.retry ?? task.result?.retryCount ?? 0;
        const began = startedAt.get(task.id);
        startedAt.delete(task.id);
        const payload = {
            testId: scope?.testId ?? `vitest:${task.id}`,
            ...(scope ? { scope } : {}),
            test: [...titlePath(task)].join(" > "),
            testFile,
            title: task.name,
            retry,
            status: attemptStatus(task.result?.state),
            ...(began === undefined ? {} : { durationMs: Math.max(0, Math.round(realNow() - began)) }),
            provenance: inferTestProvenance({
                runner: "vitest",
                file: testFile,
                project: task.file.projectName,
                explicitKind: process.env["SUPERCOV_TEST_KIND"],
                tags: testTags(task.tags, [...titlePath(task)]),
            }),
            ...(scope ? { phases: runtime.takeNodeAssertionPhases(scope) } : {}),
            // Its events as columns, as Playwright's are written: a test's first
            // hits written as objects repeated every key and phase for each, and
            // serializing them was most of what a test's teardown cost.
            runtime: [runtime.coverageSnapshotColumns(true)],
            browser: [],
            server: [],
        };
        writeEvidence(payload);
        activeScopes.delete(task.id);
        runtime.activateCoverageScope();
        // What runs from here to the next test is the file's (writeFileWork).
        runtime.resetCoverage(`vitest:${task.file.id}:between`);
    });
}

// Use the same temporary file the Vitest server returns on a cache hit.
// Vitest reads and evaluates the module normally, in this worker's realm.
export function useViteFiles(state, table, verify, onDone) {
    if (!table || !state?.rpc || state.ctx?.pool !== "forks")
        return;
    let files;
    try {
        files = new Map(JSON.parse(readFileSync(table, "utf8")));
    } catch {
        return;
    }
    let used = 0, checked = 0, collecting = true;
    const rpc = state.rpc;
    async function fetch(id, mode) {
        const file = files.get(mode + ":" + id);
        if (!collecting || !file || !existsSync(table) || !existsSync(file))
            return rpc.fetch(id, mode);
        used++;
        if (verify) {
            const answer = await rpc.fetch(id, mode);
            if (answer.id !== file || answer.externalize || Object.keys(answer).length !== 1)
                throw new Error("Vite changed a published module: " + id);
            checked++;
            return answer;
        }
        return { id: file };
    }
    state.rpc = new Proxy(rpc, {
        get(target, name, receiver) {
            // The test body may observe the event-loop turn a dynamic
            // import takes. Restore the original RPC before running hooks.
            if (name === "onCollected") {
                collecting = false;
                state.rpc = rpc;
            }
            return name === "fetch" ? fetch : Reflect.get(target, name, receiver);
        },
    });
    onDone(() => {
        state.rpc = rpc;
        if (process.env.SUPERCOV_VITE_STATS)
            appendFileSync(process.env.SUPERCOV_VITE_STATS, JSON.stringify({ used, checked, collecting }) + "\n");
    });
}
