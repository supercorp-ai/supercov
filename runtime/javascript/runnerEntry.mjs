// A runner started by its own entry point -- Vitest, Mocha, an AVA worker, a
// tap child -- is adapted as it starts: Vitest takes the run's generated
// config, the others' runners are patched before they load. Without it every
// probe a test reaches is counted as background. Node runs this from
// register.mjs before the CLI parses argv; Bun loads no Node preload, so its
// adapter does instead.
import { readFileSync, realpathSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { ownCrypto } from "./atomic.mjs";

// Kept before a program can replace the global. Imported from its module, it
// would load all of `node:perf_hooks` in every process.
const { performance } = globalThis;

// A project's own coverage tool measures what runs, and under Supercov that is
// the instrumented copy, whose probes are branches no test was written to
// cover: c8, Jest and Vitest each failed a 100% gate on a suite that covers
// every branch (80%, 83.33%, 87.5%). The tool still runs and reports; its
// thresholds are not checked, and the run says so once.
export function noteSkippedCoverageThresholds(tool) {
    if (process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS_NOTED__)
        return;
    process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS_NOTED__ = true;
    console.error(`[supercov] ${tool}'s coverage thresholds were not checked: under Supercov, ${tool} measures the instrumented copy, probes included. Supercov's own report has this run's coverage.`);
}

/** Point a Vitest process at the run's generated config. */
function useGeneratedVitestConfig(entrypoint) {
    const generatedVitestConfig = process.env.SUPERCOV_GENERATED_VITEST_CONFIG;
    if (!generatedVitestConfig || !/\/vitest(?:\.m?js)?$/.test(entrypoint))
        return;
    // Worker processes inherit this marker. In particular, do not eagerly load
    // Playwright's expect implementation in a Vitest worker: both runners use
    // the Jest matcher registry symbol and intentionally cannot coexist there.
    process.env.SUPERCOV_INSIDE_VITEST = "1";
    let originalConfig;
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (argument === "--config" || argument === "-c") {
            const configured = process.argv[index + 1];
            const resolvedConfig = configured
                ? resolve(process.cwd(), configured)
                : undefined;
            if (resolvedConfig && resolvedConfig !== resolve(generatedVitestConfig)) {
                originalConfig = resolvedConfig;
            }
            process.argv.splice(index, configured ? 2 : 1);
            index -= 1;
        }
        else if (argument?.startsWith("--config=")) {
            const resolvedConfig = resolve(process.cwd(), argument.slice("--config=".length));
            if (resolvedConfig !== resolve(generatedVitestConfig)) {
                originalConfig = resolvedConfig;
            }
            process.argv.splice(index, 1);
            index -= 1;
        }
    }
    // Thresholds on the command line override the configuration's, which the
    // generated config leaves out (see the coverage tools above). Vitest 0.x
    // took them directly under --coverage.
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (!/^--coverage\.(?:thresholds(?:\.[^=]+)?|lines|functions|branches|statements|perFile|100|thresholdAutoUpdate)(?:=|$)/.test(argument))
            continue;
        const valued = !argument.includes("=") && /^(?:\d+(?:\.\d+)?|true|false)$/.test(process.argv[index + 1] ?? "");
        process.argv.splice(index, valued ? 2 : 1);
        index -= 1;
        noteSkippedCoverageThresholds("Vitest");
    }
    if (originalConfig) {
        process.env.SUPERCOV_ORIGINAL_VITEST_CONFIG = originalConfig;
    }
    process.argv.push("--config", generatedVitestConfig);
    // A strong pass's job runs one test file: Vitest's file filter keeps it
    // from collecting the others (its adapter would skip their tests).
    const job = process.env.SUPERCOV_STRONG_JOB;
    if (job) {
        try {
            process.argv.push(...Object.keys(JSON.parse(readFileSync(job, "utf8")).files ?? {}));
        }
        catch {
            // Without its job the adapter runs every test.
        }
    }
    if (process.env.SUPERCOV_DEBUG === "1") {
        console.error("[supercov] Vitest argv configured", {
            entrypoint,
            originalConfig,
            generatedVitestConfig,
            argv: process.argv.slice(2),
        });
    }
}

// Type narrowing can depend on the exact shape of a condition or of an
// assignment. Even a switch whose inactive arms are `never` can change
// inferred types in other files. The measured build checks the project's
// code. The switched build only needs to emit the program the tests run.
function emitSwitchedTypeScript(entrypoint) {
    if (process.env.SUPERCOV_STRONG !== "1" || !/(?:^|\/)_?tsc(?:\.[cm]?js)?$/.test(entrypoint))
        return;
    if (process.argv.slice(2).some((arg) => /^--nocheck(?:=|$)/i.test(arg)))
        return;
    let metadata;
    try {
        const compiler = realpathSync(entrypoint).replaceAll("\\", "/");
        if (!/\/(?:bin\/tsc|lib\/_?tsc\.js)$/.test(compiler))
            return;
        metadata = JSON.parse(readFileSync(resolve(dirname(compiler), "..", "package.json"), "utf8"));
    }
    catch {
        return;
    }
    if (metadata.name !== "typescript")
        return;
    const [major, minor] = String(metadata.version).split(".").map(Number);
    // --noCheck became a public CLI option in 5.6.
    if (major > 5 || (major === 5 && minor >= 6))
        process.argv.push("--noCheck");
}

/** Adapt the runner whose entry point `entrypoint` is, if any. */
export async function adaptRunnerEntry(entrypoint) {
    emitSwitchedTypeScript(entrypoint);
    // A strong pass's job runs one test file: node:test and tap start a
    // process for each of the run's, and those of the others end here,
    // before they load anything.
    if ((process.env.NODE_TEST_CONTEXT || process.env.TAP_CHILD_ID) && process.env.SUPERCOV_STRONG_JOB && entrypoint) {
        const { strongJob } = await import(new URL("./strongJob.mjs", import.meta.url).href);
        if (strongJob()?.runsFile(entrypoint) === false)
            process.exit(0);
    }
    // node:test counts a test file with no test() in it as a test of its
    // own, passing or failing by what its top level asserts. What runs there
    // is that test's. A file that names node:test keeps its top level
    // counting for the run, as it always did.
    if (process.env.NODE_TEST_CONTEXT === "child-v8" && process.env.SUPERCOV_EVIDENCE_DIR && !process.env.SUPERCOV_STRONG && entrypoint) {
        const { writeNodeTestProcessTime } = await import("./runnerEvidence.mjs");
        const { flushBufferedBackgroundEvidence } = await import("./runtime.mjs");
        const runId = process.env.SUPERCOV_RUN_ID;
        process.once("exit", () => writeNodeTestProcessTime(entrypoint, performance.now(), flushBufferedBackgroundEvidence(runId)));
    }
    if (process.env.NODE_TEST_CONTEXT && process.env.SUPERCOV_EVIDENCE_DIR && entrypoint) {
        const source = sourceOf(entrypoint);
        // Hashes name tests. A file that can register one, assert or replace
        // a hash has them kept before it runs; the programs a test starts
        // mostly name none of these, and load no cryptography.
        if (source === undefined || /\btest\b|assert|crypto/.test(source))
            ownCrypto();
        // A file that does not name node:test can register no test of its own.
        if (source !== undefined && !/\bnode:test\b|["']test["']/.test(source))
            await recordNodeTestTopLevel(entrypoint);
    }
    useGeneratedVitestConfig(entrypoint);
    // The Mocha CLI, the child it forks for Node options, and each --parallel
    // worker run tests through Mocha's Runner, which the adapter patches before
    // Mocha loads it.
    const isMochaEntrypoint = /\/node_modules\/(?:\.bin\/_?mocha|mocha\/(?:bin\/_?mocha(?:\.js)?|lib\/cli\/cli\.js|lib\/nodejs\/worker\.c?js))$/.test(entrypoint);
    if (isMochaEntrypoint && process.env.SUPERCOV_EVIDENCE_DIR) {
        globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= await import("./runtime.mjs");
        process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
        const { adaptMocha } = await import(new URL("./mocha.mjs", import.meta.url).href);
        await adaptMocha(entrypoint);
    }
    // An AVA worker, a thread or a child process, runs one test file through
    // AVA's Runner, which the adapter patches before the worker loads it.
    if (/\/node_modules\/ava\/lib\/worker\/base\.js$/.test(entrypoint) && process.env.SUPERCOV_EVIDENCE_DIR) {
        globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= await import("./runtime.mjs");
        process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
        const { adaptAva } = await import(new URL("./ava.mjs", import.meta.url).href);
        await adaptAva(entrypoint);
    }
    // The tap CLI runs each test file as a process of its own, marked with
    // TAP_CHILD_ID; the adapter patches tap's TestBase before the file loads it.
    if (process.env.TAP_CHILD_ID && process.env.SUPERCOV_EVIDENCE_DIR && entrypoint) {
        globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= await import("./runtime.mjs");
        process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
        const { adaptTap } = await import(new URL("./tap.mjs", import.meta.url).href);
        await adaptTap(entrypoint);
    }
}

function sourceOf(file) {
    try {
        return readFileSync(file.startsWith("file:") ? new URL(file) : file, "utf8");
    }
    catch {
        return undefined;
    }
}

async function recordNodeTestTopLevel(file) {
    globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= await import("./runtime.mjs");
    process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
    const runtime = globalThis.__SUPERCOV_DIRECT_RUNTIME__;
    const { runnerExecutionScope, writeRunnerEvidence } = await import(new URL("./runnerEvidence.mjs", import.meta.url).href);
    const identity = { runner: "node:test", file, name: "(top level)" };
    // Named by the first assertion: most programs a test starts make none.
    let scope;
    // From the file's first assertion outside any test on, what runs is the
    // file's test. What ran before it (loading its modules) counts for the
    // run, as in any file; a file that asserts nothing is no test.
    let asserted = false;
    globalThis.__SUPERCOV_UNSCOPED_ASSERTION__ = () => {
        if (asserted || (globalThis[Symbol.for("supercov.nodeTestRegistrations")] ?? 0) > 0)
            return;
        asserted = true;
        scope = runnerExecutionScope(identity);
        runtime.beginBufferedServerEvidence(scope);
        runtime.activateCoverageScope(scope);
    };
    process.once("exit", (code) => {
        if (!asserted)
            return;
        writeRunnerEvidence(identity, code === 0 ? "passed" : "failed", scope, process.env.SUPERCOV_EVIDENCE_DIR, runtime.takeNodeAssertionPhases(scope), runtime.flushBufferedServerEvidence(scope));
    });
}
