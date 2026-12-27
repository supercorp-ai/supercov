// Vitest Browser Mode runs the test file in the browser, so the node setup
// cannot be used: it needs node:fs, through atomic.cjs, and Vite externalises
// that for the client. Loading it fails the whole suite before a single test
// collects, which is what a browser-mode project saw.
//
// This setup mirrors the node one's payload contract exactly. What it cannot do
// in the browser -- resolve a path against the project root, infer provenance,
// write a file -- it hands to node over Vitest's browser command channel, so
// that contract has one implementation.
import * as vitest from "vitest";
import { coverageSnapshot, activateCoverageScope, resetCoverage, setActiveMutant, takeNodeAssertionPhases, } from "./runtime.mjs";
// Vitest exposes the command channel at "vitest/browser" from v4 and at
// "@vitest/browser/context" before that. Both are tried so a project is not
// forced onto one Vitest line to be measured.
const browserContext = await import("vitest/browser").catch(() =>
    import("@vitest/browser/context"));
const { commands } = browserContext;
// A strong pass's job (strongJob.cjs): its mutant is switched on here,
// before the test file's imports, and only its tests run, none after its
// first failure. The browser has no environment: node hands both over.
const told = typeof commands.__supercovStart === "function" ? await commands.__supercovStart() : null;
const strong = told?.strong;
// As provenance.cjs makes it, in node.
const vitestId = (id) => told?.package ? `vitest:${told.package}:${id}` : `vitest:${id}`;
let strongFailed = false;
if (strong) {
    const at = strong.mutant.lastIndexOf("#");
    if (at > 0)
        setActiveMutant(strong.mutant.slice(0, at), Number(strong.mutant.slice(at + 1)));
    // Past the hit limit the switch throws where it runs; node records it,
    // as the browser can write nothing.
    const state = globalThis[Symbol.for("supercov.strongMutation")];
    if (state)
        state.onTimeout = (file, index) => {
            commands.__supercovMutantTimeout(`${file}#${index}`).catch(() => { });
        };
}
function strongSelects(task) {
    const files = strong.job.files ?? {};
    if (!(strong.file in files))
        return !(strong.job.known ?? []).includes(strong.file);
    const tests = files[strong.file];
    return tests === null || tests.includes(vitestId(task.id));
}
const attempts = new Map();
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
// The node setup keys an attempt by sha256(testId). Browsers have the same
// digest behind an async API, so the hook awaits it rather than substituting a
// different hash and giving the same test two identities across environments.
async function testKeyOf(testId) {
    const bytes = new TextEncoder().encode(testId);
    const digest = await crypto.subtle.digest("SHA-256", bytes);
    return [...new Uint8Array(digest)]
        .map((byte) => byte.toString(16).padStart(2, "0"))
        .join("")
        .slice(0, 24);
}
// Evidence leaves the browser over Vitest's own command channel: node runs the
// handler, the test awaits it, and the failure is reported rather than
// swallowed -- silently losing a test's evidence is the worst shape a
// measurement bug takes.
async function sendEvidence(payload, suffix) {
    try {
        await commands.__supercovEvidence(payload, suffix);
    }
    catch (error) {
        console.error("[supercov] failed to record browser evidence:", error);
        throw error;
    }
}
// What the file did while none of its tests ran (vitest.mjs).
async function sendFileWork(file, id, title) {
    const snapshot = coverageSnapshot();
    if (!snapshot.hits.length && !snapshot.decisions.length)
        return;
    await sendEvidence({
        testId: vitestId(`${file.id}:${id}`),
        test: `${file.name} > ${title}`,
        projectName: file.projectName,
        title,
        retry: 0,
        status: "passed",
        role: "setup",
        runtime: [snapshot],
        browser: [],
        server: [],
    }, `vitest-${file.id}-${id.replace(":", "-")}`);
}
// How many attempts of tests this file has started.
let started = 0;
async function testStarts(task, context) {
    if (strong && ((strong.job.bail && strongFailed) || !strongSelects(task)))
        context.skip();
    if (started === 0)
        await sendFileWork(task.file, "setup", "module setup");
    else
        await sendFileWork(task.file, `between:${started}`, "between tests");
    started += 1;
    const testId = vitestId(task.id);
    const retry = attempts.get(testId) ?? 0;
    attempts.set(testId, retry + 1);
    const testKey = await testKeyOf(testId);
    const scope = {
        version: 1,
        runId: globalThis.__SUPERCOV_RUN_ID__ ?? "unscoped",
        workerId: "vitest-browser",
        testId,
        testKey,
        retry,
        attemptId: `${testKey}-${retry}`,
    };
    activateCoverageScope(scope);
    resetCoverage(testId);
    return scope;
}
async function testEnds(task, scope, state) {
    if (strong && state === "fail")
        strongFailed = true;
    // Node relativises the test file Vitest reports and infers provenance, so
    // both environments describe a test the same way and neither trusts the
    // browser realm to say which file it was.
    const payload = {
        testId: scope.testId,
        scope,
        test: [...titlePath(task)].join(" > "),
        projectName: task.file?.projectName,
        title: task.name,
        retry: scope.retry,
        // One that is run again (`repeats`) still runs, and has passed so far;
        // a job reads its outcome from this record.
        status: strong && state === "run" ? "passed" : attemptStatus(state),
        phases: takeNodeAssertionPhases(scope),
        // Browser-mode evidence is a runtime snapshot like node's: the code
        // under test runs in the same realm as the probes.
        runtime: [coverageSnapshot()],
        browser: [],
        server: [],
    };
    activateCoverageScope();
    // What runs from here to the next test is the file's.
    resetCoverage(vitestId(`${task.file.id}:between`));
    await sendEvidence(payload, `vitest-${task.id}-${scope.retry}`);
}
async function fileEnds(file) {
    if (started === 0)
        await sendFileWork(file, "setup", "module setup");
    else
        await sendFileWork(file, "after", "after the tests");
}
// vitestHooks.cjs says what these tell of, and why the suite is given them.
if (vitest.aroundEach) {
    const suite = vitest.TestRunner.getCurrentSuite();
    suite.on("aroundEach", (run, context) => testStarts(context.task, context)
        .then((scope) => run().then(() => testEnds(context.task, scope, context.task.result?.state))));
    suite.on("aroundAll", (run, file) => run().then(() => fileEnds(file)));
} else {
    // The suite's own module is not one Vitest before 4.1 serves to a browser.
    // Its `beforeEach` takes no function that names its parameter.
    let file;
    let attempt;
    async function attemptEnds(ended, state = ended.task.result?.state) {
        if (ended !== attempt)
            return;
        attempt = undefined;
        await testEnds(ended.task, ended.scope, state);
    }
    vitest.beforeEach(async function () {
        const [context] = arguments;
        const { task } = context;
        file = task.file;
        if (attempt?.task === task)
            await attemptEnds(attempt, task.result.state === "run" ? "fail" : undefined);
        attempt = undefined;
        const current = { task, scope: await testStarts(task, context) };
        attempt = current;
        context.onTestFinished(() => attemptEnds(current));
    });
    vitest.afterAll(() => file && fileEnds(file));
}
