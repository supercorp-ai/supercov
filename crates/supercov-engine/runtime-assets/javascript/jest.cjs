"use strict";
// Supercov Jest adapter. Jest loads it through `setupFilesAfterEnv` of the
// configuration the preload substitutes (jest.config.mjs), so it runs inside
// every test file's environment with Jest's globals in scope. It assigns each
// test attempt its exact scope before the test runs and writes the attempt's
// coverage and assertion phases after it. Jest tells the environment nothing
// about an outcome, so the reporter (jestReporter.mjs) records that; the two
// records share a test id and the report joins them. It computes no coverage.
//
// CommonJS on purpose: Jest's module system loads setup files without the
// ESM flag, and the runtime it needs is already on the sandbox global.
const { createHash, randomUUID } = require("node:crypto");
const { appendFileSync, chmodSync, closeSync, fsyncSync, mkdirSync, openSync, statSync, writeFileSync } = require("node:fs");
const { isAbsolute, relative, resolve, sep } = require("node:path");
const { Buffer } = require("node:buffer");

// jest-environment-node exposes the outer process's own globals to the sandbox
// through getters, so this is the same runtime instance the instrumented
// sources under test call into.
const runtime =
    globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??
    (typeof process !== "undefined" ? process.__SUPERCOV_DIRECT_RUNTIME__ : undefined);
const evidenceDirectory = process.env.SUPERCOV_EVIDENCE_DIR;
// This file's context has a `WebAssembly` of its own: the instances a Rust
// crate compiled to wasm creates here are remembered with the runtime's.
runtime?.registerWasmRealm?.(globalThis);

function digest(value) {
    return createHash("sha256").update(value).digest("hex").slice(0, 24);
}
const projectRoot = process.env.SUPERCOV_PROJECT_ROOT;
// Mirrors provenance.cjs, `testFileName`: from the project's root, not from
// the package Jest was started in.
function localFile(path) {
    const local = projectRoot && isAbsolute(path) ? relative(projectRoot, path) : "..";
    const outside = local === ".." || local.startsWith(`..${sep}`) || isAbsolute(local);
    return (outside ? relative(process.cwd(), path) : local).split(sep).join("/");
}
// The Jest project this file runs in, where the run has several
// (jest.config.mjs): the same file can run in each.
const project = globalThis.__SUPERCOV_JEST_PROJECT__;
const inProject = project === undefined ? "" : `\0project\0${project}`;
// Must match jestReporter.mjs: the reporter has the same file and full name.
function testIdentity(testFile, fullName, occurrence = 0) {
    return `jest:${digest(`${testFile}\0${fullName}${occurrence ? `\0${occurrence}` : ""}${inProject}`)}`;
}
// Circus keeps its declaration tree on the environment global. It distinguishes
// identical titles and survives retries; expect.currentTestName alone cannot.
// Circus takes no test or block once tests have started, so the tree is read
// once per file, at its first test; only a test's invocations change after.
const declarations = new WeakMap();
function currentDeclaration() {
    const symbol = Object.getOwnPropertySymbols(globalThis)
        .find(key => key.description === "JEST_STATE_SYMBOL");
    const state = symbol && globalThis[symbol];
    const test = state?.currentlyRunningTest;
    if (!test || !state.rootDescribeBlock) return undefined;
    let tests = declarations.get(state.rootDescribeBlock);
    if (!tests) {
        tests = new Map();
        const names = new Map();
        const visit = (block, parents) => {
            for (const child of block.children ?? []) {
                if (child.type === "describeBlock") visit(child, [...parents, child.name]);
                else if (child.type === "test") {
                    const name = [...parents, child.name].join(" ");
                    const occurrence = names.get(name) ?? 0;
                    names.set(name, occurrence + 1);
                    tests.set(child, { occurrence, path: [...parents, child.name] });
                }
            }
        };
        visit(state.rootDescribeBlock, []);
        declarations.set(state.rootDescribeBlock, tests);
    }
    const found = tests.get(test);
    return found && { ...found, retry: Math.max((test.invocations ?? 1) - 1, 0) };
}
// Mirrors provenance.cjs: Jest loads this file again for every test file, and
// would load that one with it.
const KINDS = [
    ["unit", /(^|[/_.-])unit([/_.-]|$)/i],
    ["component", /(^|[/_.-])(component|components|ct)([/_.-]|$)/i],
    ["integration", /(^|[/_.-])(integration|int)([/_.-]|$)/i],
    ["e2e", /(^|[/_.-])(e2e|end-to-end|offline|online)([/_.-]|$)/i],
];
// As provenance.cjs reads them: `@word` in a test's name, without the `@`.
const TITLE_TAG = /(?:^|\s)@([\p{L}\p{N}_][\p{L}\p{N}_:./-]*)/gu;
const KIND_TAGS = new Set(["unit", "component", "integration", "e2e"]);
function provenance(testFile, name) {
    const tags = [];
    if (typeof name === "string" && name.includes("@")) {
        for (const match of name.matchAll(TITLE_TAG))
            if (!tags.includes(match[1]))
                tags.push(match[1]);
    }
    const carried = { ...(tags.length > 0 ? { tags } : {}), ...(project === undefined ? {} : { project }) };
    const explicit = process.env.SUPERCOV_TEST_KIND?.trim();
    if (explicit)
        return { runner: "jest", kind: explicit.toLowerCase(), source: "explicit", ...carried };
    const tagged = tags.find((tag) => KIND_TAGS.has(tag.toLowerCase()));
    if (tagged)
        return { runner: "jest", kind: tagged.toLowerCase(), source: "tag", ...carried };
    const named = project && KINDS.find(([, pattern]) => pattern.test(project))?.[0];
    if (named)
        return { runner: "jest", kind: named, source: "project", ...carried };
    const kind = KINDS.find(([, pattern]) => pattern.test(testFile))?.[0];
    return kind
        ? { runner: "jest", kind, source: "path", ...carried }
        : { runner: "jest", kind: "unit", source: "runner-default", ...carried };
}
// One journal per writer, as atomic.cjs's appendEvidenceRecord keeps it: a
// file per test cost a directory, a file and a rename each. Jest gives every
// test file a fresh module registry, so a worker starts one journal per file.
let journal;
function writeEvidence(payload) {
    const line = `${JSON.stringify(payload)}\n`;
    if (journal) {
        let size = -1;
        try {
            size = statSync(journal.path).size;
        }
        catch {
            // A missing journal is started again below.
        }
        if (size !== journal.size)
            journal = undefined;
    }
    if (!journal) {
        const directory = resolve(process.cwd(), evidenceDirectory);
        mkdirSync(directory, { recursive: true });
        const writer = (process.env.SUPERCOV_EXECUTION_LOG_SHARD ?? `pid-${process.pid}`).replace(/[^A-Za-z0-9_-]/g, "_");
        journal = { path: resolve(directory, `jest-worker-${writer}-${randomUUID()}.mcdc.jsonl`), size: 0 };
    }
    // In a container its root writes the journal, and the run, as another
    // user, reads it: opened to all there, as processStart.cjs opens its files.
    const container = process.env.SUPERCOV_CONTAINER === "1";
    const mode = container ? 0o666 : 0o600;
    const opening = container && journal.size === 0;
    if (process.env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1") {
        const descriptor = openSync(journal.path, "a", mode);
        try {
            writeFileSync(descriptor, line);
            fsyncSync(descriptor);
        }
        finally {
            closeSync(descriptor);
        }
    }
    else {
        appendFileSync(journal.path, line, { mode });
    }
    if (opening) {
        try {
            chmodSync(journal.path, 0o666);
        }
        catch {
            // Left as the mask made it.
        }
    }
    journal.size += Buffer.byteLength(line);
}

// A strong pass's job, as strongJob.cjs reads it: the tests of this file it
// runs, and whether it stops at the first failure.
function readStrongJob() {
    const path = process.env.SUPERCOV_STRONG_JOB;
    if (!path)
        return null;
    try {
        const spec = JSON.parse(require("node:fs").readFileSync(path, "utf8"));
        const files = new Map(Object.entries(spec.files ?? {}));
        const known = new Set(spec.known ?? []);
        return {
            bail: spec.bail === true,
            selects(file, testId) {
                if (!files.has(file))
                    return !known.has(file);
                const tests = files.get(file);
                return tests === null || tests.includes(testId);
            },
        };
    }
    catch {
        return null;
    }
}
// Circus's state, where it keeps the file's tests.
function circusState() {
    const symbol = Object.getOwnPropertySymbols(globalThis)
        .find(key => key.description === "JEST_STATE_SYMBOL");
    return symbol && globalThis[symbol];
}
// Each test of the file with its id, as the reporter names it.
function eachTest(state, testFile, visitTest) {
    const names = new Map();
    function visit(block, parents) {
        for (const child of block.children ?? []) {
            if (child.type === "describeBlock") visit(child, [...parents, child.name]);
            else if (child.type === "test") {
                const name = [...parents, child.name].join(" ");
                const occurrence = names.get(name) ?? 0;
                names.set(name, occurrence + 1);
                visitTest(child, testIdentity(testFile, name, occurrence));
            }
        }
    }
    if (state?.rootDescribeBlock) visit(state.rootDescribeBlock, []);
}
const strongJob = readStrongJob();
if (strongJob && typeof beforeAll === "function" && typeof afterEach === "function") {
    // Before the file's first test, every test the job does not run is
    // skipped; Circus then runs no hook of a describe block left without one.
    beforeAll(() => {
        const testFile = localFile(expect.getState().testPath ?? "unknown");
        eachTest(circusState(), testFile, (test, testId) => {
            if (!strongJob.selects(testFile, testId)) test.mode = "skip";
        });
    });
    // The first failure settles the job's mutant: the rest are skipped.
    afterEach(() => {
        const state = circusState();
        if (!strongJob.bail || !(state?.currentlyRunningTest?.errors?.length > 0)) return;
        eachTest(state, "", (test) => {
            if (test !== state.currentlyRunningTest) test.mode = "skip";
        });
    });
}

if (runtime && evidenceDirectory && typeof beforeEach === "function" && typeof afterAll === "function") {
    // One in-memory snapshot per test; the server JSONL transport would be
    // redundant and unattributed, as under Vitest.
    runtime.enableRuntimeSnapshotEvidence();
    const attempts = new Map();
    const emittedSetupFiles = new Set();
    let active;
    beforeEach(() => {
        flushActive();
        const state = expect.getState();
        const testFile = localFile(state.testPath ?? "unknown");
        if (!emittedSetupFiles.has(testFile)) {
            // Code the test file ran while loading, before its first test.
            emittedSetupFiles.add(testFile);
            const setupSnapshot = runtime.runtimeSnapshot();
            if (setupSnapshot.log.ids.length) {
                writeEvidence({
                    testId: `jest:${digest(`${testFile}${inProject}`)}:setup`,
                    test: `${testFile} > module setup`,
                    testFile,
                    title: "module setup",
                    retry: 0,
                    status: "passed",
                    provenance: provenance(testFile),
                    role: "setup",
                    runtime: [setupSnapshot],
                    browser: [],
                    server: [],
                });
            }
        }
        const fullName = state.currentTestName ?? "test";
        const declaration = currentDeclaration();
        const testId = testIdentity(testFile, fullName, declaration?.occurrence);
        const retry = declaration?.retry ?? attempts.get(testId) ?? 0;
        attempts.set(testId, retry + 1);
        const testKey = digest(testId);
        const scope = {
            version: 1,
            runId: process.env.SUPERCOV_RUN_ID ?? "unscoped",
            workerId: `jest-${process.env.JEST_WORKER_ID ?? process.pid}`,
            testId,
            testKey,
            retry,
            attemptId: `${testKey}-${retry}`,
        };
        // Named as the reporter names it; the id keeps Jest's full name.
        const name = declaration?.path?.join(" > ") ?? fullName;
        active = { scope, testFile, fullName, name, retry };
        runtime.activateCoverageScope(scope);
        runtime.resetCoverage(testId);
    });
    // Flush after all user afterEach hooks (including Testing Library cleanup).
    // Our setup registers first, so an afterEach snapshot would run too early.
    // The next beforeEach or this file's afterAll runs after test teardown.
    function flushActive() {
        const current = active;
        active = undefined;
        if (!current)
            return;
        const { scope } = current;
        writeEvidence({
            testId: scope.testId,
            scope,
            test: current.name,
            testFile: current.testFile,
            title: current.name,
            retry: current.retry,
            // The reporter's record carries the outcome.
            status: "unknown",
            provenance: provenance(current.testFile, current.fullName),
            phases: runtime.takeNodeAssertionPhases(scope),
            runtime: [runtime.runtimeSnapshot()],
            browser: [],
            server: [],
        });
        // One runtime state serves every test file a worker runs, so what this
        // test recorded must not leak into the next file's module-setup
        // snapshot (Vitest isolates files; Jest does not).
        runtime.resetCoverage();
        runtime.activateCoverageScope();
    }
    afterAll(flushActive);
}
