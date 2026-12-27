import { readFileSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { createHash, randomUUID } from "node:crypto";
import { isAbsolute, relative, resolve, sep } from "node:path";
import { setImmediate } from "node:timers";
import { fileURLToPath } from "node:url";
// Supercov's own files as this process has them, past Node's loader.
const { part } = process[Symbol.for(`supercov ${new URL("./", import.meta.url).href}`)] ?? { part: createRequire(import.meta.url) };
const { inferTestProvenance, testTags } = part("./provenance.cjs");
const { appendEvidenceRecords, writeFileWhole, ownCrypto } = part("./atomic.cjs");
// Before a test can replace one of its functions.
ownCrypto();
let lastModule = {};
function sourcePath(moduleId) {
    // Vitest tells of one test after another of a module.
    const directory = process.cwd();
    if (moduleId !== lastModule.moduleId || directory !== lastModule.directory) {
        const absolute = moduleId.startsWith("file:")
            ? fileURLToPath(moduleId)
            : moduleId;
        lastModule = { moduleId, directory, path: relative(directory, absolute).split(sep).join("/") };
    }
    return lastModule.path;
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
    // A worker tells of many tests in one message, and Vitest's own process
    // reads them one after another while its workers wait for it: what it
    // says of each is written once they are read.
    waiting = [];
    constructor(configureProjects) {
        // Vitest makes one of its own, by its path, where the command names
        // reporters (runnerEntry.cjs), and gives it options.
        this.configureProjects = typeof configureProjects === "function"
            ? configureProjects
            : process.__SUPERCOV_VITEST_PROJECTS__;
        process.once("exit", () => this.write());
    }
    record(evidenceDirectory, payload) {
        const directory = resolve(process.cwd(), evidenceDirectory);
        if (this.waiting.length > 0 && this.directory !== directory)
            this.write();
        this.directory = directory;
        if (this.waiting.push(payload) === 1)
            setImmediate(() => this.write());
        if (process.env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1")
            this.write();
    }
    write() {
        const waiting = this.waiting.splice(0);
        if (waiting.length > 0)
            appendEvidenceRecords(this.directory, "vitest-status", waiting);
    }
    onTestRunEnd() {
        this.write();
    }
    onTestModuleEnd() {
        this.viteFiles?.publish();
    }
    onInit(vitest) {
        this.viteFiles?.close();
        this.viteFiles = shareViteFiles(vitest);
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
        this.record(evidenceDirectory, payload);
    }
    /** Vitest 2 compatibility; Vitest 3+ uses onTestCaseResult above. */
    onFinished(files = []) {
        this.viteFiles?.close();
        const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
        if (!evidenceDirectory)
            return;
        const visit = (task, inheritedFile) => {
            const file = task.file ?? inheritedFile ?? task;
            // One that is left out has a mode and no result.
            const state = task.result?.state ?? (task.mode === "skip" || task.mode === "todo" ? "skip" : undefined);
            if (task.type === "test" && state) {
                const testFile = sourcePath(file.filepath ?? task.filepath ?? "unknown");
                const retry = task.result?.retryCount ?? 0;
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
                    status: rawAttemptStatus(state === "pass"
                        ? "passed"
                        : state === "fail"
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
                this.record(evidenceDirectory, payload);
            }
            for (const child of task.tasks ?? [])
                visit(child, file);
        };
        for (const file of files)
            visit(file, file);
        this.write();
    }
}

// Vitest 3 fork workers fetch one module at a time. For a cache hit its
// server returns only the name of a temporary file. Share those names once
// the first file finishes. Workers still load and evaluate every module.
export function shareViteFiles(vitest) {
    if (!vitest.version?.startsWith("3.") || vitest.config.watch || vitest.projects?.length !== 1 ||
        vitest.config.pool !== "forks" || process.env.SUPERCOV_STRONG_JOB || process.env.SUPERCOV_STRONG_PLAN)
        return;
    const project = vitest.projects[0];
    const server = project.vitenode;
    const graph = project.vite?.moduleGraph;
    const contextKey = "__supercov_vite_files__";
    if (!project.tmpDir || !graph || !server?.fetchCaches || !server.getChangedModule ||
        !project.provide || !project.getProvidedContext || contextKey in project.getProvidedContext())
        return;
    const table = resolve(project.tmpDir, "supercov-" + randomUUID() + ".json");
    project.provide(contextKey, table);
    let active = true;
    const restore = [];
    function close() {
        if (!active)
            return;
        active = false;
        rmSync(table, { force: true });
        for (const undo of restore)
            undo();
        restore.length = 0;
    }
    function guard(target, name, changed) {
        const original = target[name];
        const own = Object.getOwnPropertyDescriptor(target, name);
        function guarded(...args) {
            if (changed(...args))
                close();
            return Reflect.apply(original, this, args);
        }
        target[name] = guarded;
        restore.push(() => {
            if (target[name] !== guarded)
                return;
            if (own)
                Object.defineProperty(target, name, own);
            else
                delete target[name];
        });
    }
    function publish() {
        if (!active || restore.length)
            return;
        // Vite keys its cache by file path. Vitest names a completed file
        // by hashing the original request, usually a root-relative URL.
        // Match that exact spelling before sharing the reply.
        const files = [];
        const caches = new Map();
        for (const mode of ["web", "ssr"]) {
            const cache = server.fetchCaches[mode];
            if (!(cache instanceof Map))
                continue;
            const shared = new Set();
            for (const [file, entry] of cache) {
                const { result, timestamp } = entry;
                if (typeof file !== "string" || !isAbsolute(file) || /[?#]/.test(file) ||
                    !result?.id || result.externalize || typeof result.code !== "string")
                    continue;
                const requests = [file];
                const root = project.vite.config?.root;
                if (root && file.startsWith(root + sep))
                    requests.push("/" + relative(root, file).split(sep).join("/"));
                const id = requests.find(request => result.id === resolve(project.tmpDir, mode,
                    createHash("sha1").update(request).digest("hex")));
                if (!id)
                    continue;
                const node = server.getChangedModule(id, file);
                if (!node || !(timestamp >= Math.max(node.lastHMRTimestamp, node.lastInvalidationTimestamp)))
                    continue;
                shared.add(file);
                files.push([mode + ":" + id, result.id]);
            }
            if (shared.size)
                caches.set(cache, shared);
        }
        if (!files.length)
            return;
        // A worker can already have read the list. Removing it before any
        // invalidation tells that worker to use the original RPC from then
        // on. Never republish a generation after its first invalidation.
        const graphs = new Set([graph, ...Object.values(project.vite.environments ?? {}).map(e => e.moduleGraph)]);
        for (const target of graphs) {
            if (!target || typeof target.invalidateModule !== "function")
                return close();
            for (const name of ["invalidateModule", "invalidateAll", "onFileChange", "onFileDelete"]) {
                if (typeof target[name] === "function")
                    guard(target, name, () => true);
            }
        }
        for (const [cache, shared] of caches) {
            guard(cache, "clear", () => true);
            for (const name of ["delete", "set"])
                guard(cache, name, id => shared.has(id));
        }
        writeFileWhole(table, JSON.stringify({ pid: process.pid, files }));
    }
    return {
        publish() {
            try {
                publish();
            }
            catch {
                close();
            }
        },
        close,
    };
}
