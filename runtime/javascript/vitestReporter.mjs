import { readFileSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { inferTestProvenance, testTags } from "./provenance.mjs";
import { appendEvidenceRecord, writeFileWhole } from "./atomic.mjs";
function sourcePath(moduleId) {
    const absolute = moduleId.startsWith("file:")
        ? fileURLToPath(moduleId)
        : moduleId;
    return relative(process.cwd(), absolute).split(sep).join("/");
}
function rawAttemptStatus(state, expectedFailure) {
    if (!expectedFailure)
        return state;
    // Vitest reports an already-inverted final state for `it.fails`: pass
    // means the body failed as expected, while fail means it unexpectedly
    // passed. Supercov's cross-runner contract stores actual + expected, so
    // undo Vitest's inversion at the adapter boundary.
    if (state === "passed")
        return "failed";
    if (state === "failed")
        return "passed";
    return state;
}
const COPY_MAP = "\n//# sourceMappingURL=data:application/json;base64,";
// Vitest's istanbul provider instruments each file as Vite hands it over:
// the copy, which it counted probes and all, read through the copy's map
// (v8Coverage.cjs, `istanbulAsAuthor`). Where no plugin before it changed the
// copy, what it instruments without Supercov is the author's file itself,
// mapped as Vite maps a file nothing changed; it instruments that too, and
// the copy's code takes that coverage table. Its last instrumented file is
// then the author's, as Vitest reads it of a file no test loaded.
function istanbulThroughCopies(vitest) {
    const provider = vitest.coverageProvider;
    if (provider?.name !== "istanbul" || typeof provider.onFileTransform !== "function")
        return;
    const require = createRequire(import.meta.url);
    let magicString;
    const instrument = provider.onFileTransform;
    provider.onFileTransform = function supercovOnFileTransform(sourceCode, id, pluginContext) {
        const result = instrument.call(this, sourceCode, id, pluginContext);
        if (typeof result?.code !== "string")
            return result;
        try {
            const file = id.split("?")[0];
            const copy = readFileSync(file, "utf8");
            const at = copy.lastIndexOf(COPY_MAP);
            // Vite blanks the map's comment out of the code it hands over.
            if (at < 0 || !sourceCode.startsWith(copy.slice(0, at)) || sourceCode.slice(at).trim() !== "")
                return result;
            const { istanbulAsAuthor, layoutOfCode } = require("./v8Coverage.cjs");
            const layout = layoutOfCode(file, copy);
            if (!layout)
                return result;
            const [source] = pluginContext.getCombinedSourcemap().sources;
            magicString ??= createRequire(createRequire(resolve(process.cwd(), "package.json")).resolve("vitest/package.json"))("magic-string");
            const MagicString = magicString.default ?? magicString;
            const map = new MagicString(layout.source).generateMap({ includeContent: true, hires: "boundary", source });
            const own = instrument.call(this, layout.source, id, { getCombinedSourcemap: () => map });
            const code = typeof own?.code === "string" ? istanbulAsAuthor(result.code, own.code, layout, sourceCode) : undefined;
            return code === undefined ? result : { ...result, code };
        } catch {
            return result;
        }
    };
}
// Vitest's v8 provider reads V8's ranges of the module Vite made of the
// copy; it is handed the module, its map and its ranges as they would have
// been of the author's file (v8Coverage.cjs, `vitestV8ThroughCopy`).
function v8ThroughCopies(vitest) {
    const provider = vitest.coverageProvider;
    if (provider?.name !== "v8" || typeof provider.remapCoverage !== "function")
        return;
    const require = createRequire(import.meta.url);
    const remap = provider.remapCoverage;
    provider.remapCoverage = function supercovRemapCoverage(filename, wrapperLength, result, functions) {
        let plain;
        try {
            const file = fileURLToPath(filename);
            const copy = readFileSync(file, "utf8");
            const { layoutOfCode, vitestV8ThroughCopy } = require("./v8Coverage.cjs");
            const layout = layoutOfCode(file, copy);
            plain = layout && vitestV8ThroughCopy(result, functions, wrapperLength, layout, copy);
        } catch {
            plain = undefined;
        }
        return plain
            ? remap.call(this, filename, wrapperLength, plain.result, plain.functions)
            : remap.call(this, filename, wrapperLength, result, functions);
    };
}
/** Records final runner outcomes, including tests that never execute hooks. */
export default class SupercovVitestReporter {
    reportedAttempts = new Set();
    constructor(configureProjects) {
        this.configureProjects = configureProjects;
    }
    onTestModuleEnd() {
        this.publishViteFiles?.();
    }
    onInit(vitest) {
        this.publishViteFiles = shareViteFiles(vitest);
        this.configureProjects?.(vitest.projects);
        istanbulThroughCopies(vitest);
        v8ThroughCopies(vitest);
        // Failures print the project's paths and code: see register.mjs.
        process.__SUPERCOV_FAILURE_OUTPUT__?.("vitest");
    }
    onBrowserInit(project) {
        this.configureProjects?.([project]);
    }
    onTestCaseResult(testCase) {
        const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
        if (!evidenceDirectory)
            return;
        const result = testCase.result();
        if (result.state === "pending")
            return;
        const diagnostic = testCase.diagnostic();
        const testFile = sourcePath(testCase.module.moduleId);
        const retry = diagnostic?.retryCount ?? 0;
        const payload = {
            testId: `vitest:${testCase.id}`,
            test: testCase.fullName,
            testFile,
            title: testCase.name,
            retry,
            status: rawAttemptStatus(result.state, testCase.options.fails),
            expectedStatus: testCase.options.fails ? "failed" : "passed",
            flaky: diagnostic?.flaky ?? false,
            provenance: inferTestProvenance({
                runner: "vitest",
                file: testFile,
                project: testCase.project.name,
                explicitKind: process.env["SUPERCOV_TEST_KIND"],
                tags: testTags(testCase.tags ?? testCase.options?.tags, [testCase.fullName]),
            }),
            runtime: [],
            browser: [],
            server: [],
        };
        this.reportedAttempts.add(`${testCase.id}:${retry}`);
        appendEvidenceRecord(resolve(process.cwd(), evidenceDirectory), "vitest-status", payload);
    }
    /** Vitest 2 compatibility; Vitest 3+ uses onTestCaseResult above. */
    onFinished(files = []) {
        const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
        if (!evidenceDirectory)
            return;
        const visit = (task, inheritedFile) => {
            const file = task.file ?? inheritedFile ?? task;
            if (task.type === "test" && task.result?.state) {
                const testFile = sourcePath(file.filepath ?? task.filepath ?? "unknown");
                const retry = task.result.retryCount ?? 0;
                if (this.reportedAttempts.has(`${task.id}:${retry}`)) {
                    return;
                }
                const names = [task.name ?? task.id ?? "test"];
                let suite = task.suite;
                while (suite?.name) {
                    names.unshift(suite.name);
                    suite = suite.suite;
                }
                const expectedFailure = Boolean(task.fails ?? task.options?.fails);
                const payload = {
                    testId: `vitest:${task.id ?? names.join(" > ")}`,
                    test: names.join(" > "),
                    testFile,
                    title: task.name ?? names.at(-1) ?? "test",
                    retry,
                    status: rawAttemptStatus(task.result.state === "pass"
                        ? "passed"
                        : task.result.state === "fail"
                            ? "failed"
                            : "skipped", expectedFailure),
                    expectedStatus: expectedFailure ? "failed" : "passed",
                    provenance: inferTestProvenance({
                        runner: "vitest",
                        file: testFile,
                        project: file.projectName,
                        explicitKind: process.env["SUPERCOV_TEST_KIND"],
                        tags: testTags(task.tags, names),
                    }),
                    runtime: [],
                    browser: [],
                    server: [],
                };
                appendEvidenceRecord(resolve(process.cwd(), evidenceDirectory), "vitest-status", payload);
            }
            for (const child of task.tasks ?? [])
                visit(child, file);
        };
        for (const file of files)
            visit(file, file);
    }
}

// Expose only completed transforms owned by this Vitest invocation. The
// runner assigns the temporary file name to a fetch result after writing
// the entire module, including its inline map.
export function shareViteFiles(vitest) {
    if (!vitest.version?.startsWith("3.") || vitest.config.watch || vitest.projects?.length !== 1)
        return;
    const project = vitest.projects[0];
    const server = project.vitenode;
    if (!project.tmpDir || !server?.fetchResult || !server.fetchCaches || vitest.config.pool !== "forks")
        return;
    const table = resolve(project.tmpDir, "supercov-vite-files.json");
    const published = new Map(), pending = new Map();
    const fetch = server.fetchResult;
    let live = true;
    const invalidate = () => {
        if (!live)
            return;
        live = false;
        rmSync(table, { force: true });
    };
    const graph = project.vite.moduleGraph;
    const graphs = new Set([graph, ...Object.values(project.vite.environments ?? {}).map(e => e.moduleGraph)]);
    for (const target of graphs) {
        if (!target) continue;
        for (const name of ["invalidateModule", "invalidateAll", "onFileChange", "onFileDelete"]) {
            const original = target[name];
            if (typeof original !== "function") continue;
            target[name] = function (...args) {
                invalidate();
                return Reflect.apply(original, this, args);
            };
        }
    }
    server.fetchResult = async function (id, mode) {
        const result = await Reflect.apply(fetch, this, arguments);
        if (live && (mode === "web" || mode === "ssr") && typeof result.code === "string" && !result.externalize) {
            const key = mode + ":" + id;
            if (published.has(key) && published.get(key).result !== result)
                invalidate();
            else if (!published.has(key))
                pending.set(key, { id, mode, result });
        }
        return result;
    };
    process.env.SUPERCOV_VITE_TABLE = table;
    return function publish() {
        if (!live || !pending.size) return;
        const previous = published.size;
        for (const [key, record] of pending) {
            const { result, mode } = record;
            if (typeof result.id !== "string" || !result.id.startsWith(resolve(project.tmpDir, mode) + sep))
                continue;
            published.set(key, record);
            pending.delete(key);
        }
        if (published.size !== previous)
            writeFileWhole(table, JSON.stringify({ pid:process.pid, files:[...published].map(([key, { result }]) => [key, result.id]) }));
    };
}
