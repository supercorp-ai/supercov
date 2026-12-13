var __rewriteRelativeImportExtension = (this && this.__rewriteRelativeImportExtension) || function (path, preserveJsx) {
    if (typeof path === "string" && /^\.\.?\//.test(path)) {
        return path.replace(/\.(tsx)$|((?:\.d)?)((?:\.[^./]+?)?)\.([cm]?)ts$/i, function (m, tsx, d, ext, cm) {
            return tsx ? preserveJsx ? ".jsx" : ".js" : d && (!ext || !cm) ? m : (d + ext + "." + cm.toLowerCase() + "js");
        });
    }
    return path;
};
import { createHash, randomBytes } from "node:crypto";
import childProcess from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import https from "node:https";
import { syncBuiltinESMExports } from "node:module";
import { dirname, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";
import * as standardPlaywright from "@playwright/test";
import * as coverageRuntime from "./runtime.mjs";
import { inferTestProvenance, testTags } from "./provenance.mjs";
import { appendJsonLineDurableSync, appendJsonLineSync } from "./atomic.mjs";
import { expandSnapshot, mergeSnapshots, columnarEvents, eventsOfColumns, keepSnapshotText, recordLine } from "./snapshots.mjs";
import { COVERAGE_DOCUMENT_PHASE_COOKIE, COVERAGE_DOCUMENT_PHASE_SITE_COOKIE, COVERAGE_PHASE_HEADER, COVERAGE_PHASE_COOKIE, COVERAGE_PHASE_SITE_COOKIE, COVERAGE_SCOPE_COOKIE, COVERAGE_SCOPE_HEADER, COVERAGE_SCOPE_SITE_COOKIE, COVERAGE_CARRIER_ENV, encodeCoverageCarrier, encodeCoverageScope, serverEvidenceDirectory, serverEvidencePath, startDocumentInPhase, } from "./transport.mjs";
import { PAGE_ANSWER_MS, PAGE_BUSY, PAGE_GONE, PAGE_TIMEOUT_MARKER, activatePageMutant, describeCall, installCopies, keepsWorker, ownDeadline, ownEndPast, pendingBefore, ranInWorker, stallDetails, stalledOn, strongClaim, strongFinish, watchPageWork, watchStall } from "./playwrightStrong.mjs";
export * from "@playwright/test";
const generatedTargetModule = "__SUPERCOV_PLAYWRIGHT_MODULE__";
const targetModule = process.env["SUPERCOV_PLAYWRIGHT_MODULE"] ??
    (generatedTargetModule.startsWith("__")
        ? "@playwright/test"
        : generatedTargetModule);
const generatedTestExport = "__SUPERCOV_PLAYWRIGHT_TEST_EXPORT__";
const targetTestExport = process.env["SUPERCOV_PLAYWRIGHT_TEST_EXPORT"] ??
    (generatedTestExport.startsWith("__") ? "test" : generatedTestExport);
const adapter = (targetModule === "@playwright/test"
    ? standardPlaywright
    : await import(__rewriteRelativeImportExtension(targetModule)));
// A page that loads the application as plain `<script>` files, from a static
// server, has no bundler to import the runtime the way a module graph would,
// and instrumented classic scripts read it from a global. Install the same
// self-contained runtime in every document before any of the page's scripts
// run. Every copy keys its state on the page's global, so this copy and one a
// bundler imports record into the same place. Its locals stay inside a
// function, out of the page's global scope.
const browserRuntimeSource = readFileSync(new URL("./runtime.mjs", import.meta.url), "utf8");
const browserRuntimeExport = browserRuntimeSource.lastIndexOf("\nexport {");
if (/^import\s/m.test(browserRuntimeSource) || browserRuntimeExport < 0)
    throw new Error("Supercov's browser runtime must stay self-contained");
const browserRuntimePrelude = `(() => { if (globalThis.__SUPERCOV_DIRECT_RUNTIME__) return;\n${browserRuntimeSource.slice(0, browserRuntimeExport)}\n})();`;
// A worker blocked in `Atomics.wait` runs no evaluation until the page wakes
// it, and the page action that wakes it comes after Supercov's own call: an
// awaited evaluation deadlocked Actual's suite. Every worker evaluation is
// bounded; one that does not answer in time is left queued, and a test whose
// worker evidence could not be read is recorded as partial, never as complete.
const WORKER_ACTIVATION_WAIT_MS = 250;
const WORKER_SNAPSHOT_WAIT_MS = 5000;
const WORKER_TIMED_OUT = Symbol("worker did not answer");
/**
 * Supercov's own Playwright calls, made as one internal API call. Each call a
 * suite makes captures its stack, maps every frame through the runner's
 * source maps, and reports a step and a trace event: the collector's calls at
 * every action did all of that, and on a real suite they were most of what an
 * action waited for, and showed up among the test's own steps. Inside one
 * internal call the rest find its zone: they capture and report nothing. The
 * one stack it captures names nothing anyone reads, so it is not formatted.
 */
const unformattedStack = () => "";
function internally(owner, work) {
    const wrapApiCall = owner?._wrapApiCall;
    if (typeof wrapApiCall !== "function")
        return work();
    const prepareStackTrace = Error.prepareStackTrace;
    Error.prepareStackTrace = unformattedStack;
    try {
        // `{ internal: true }`, or `true` where older releases take a flag.
        return wrapApiCall.call(owner, () => {
            Error.prepareStackTrace = prepareStackTrace;
            return work();
        }, { internal: true });
    }
    finally {
        Error.prepareStackTrace = prepareStackTrace;
    }
}
/**
 * The Playwright object behind one of the collector's proxies (`wrap`). The
 * suite's `page` fixture is the proxy of a page the collector registered
 * already, when its context opened it: registered again by its proxy, every
 * page and its context were known twice, and every action told the page and
 * its cookies its phase twice, the context ran the runtime and the test's
 * scripts twice, and a test's evidence was read twice and written twice.
 */
const proxiedTargets = new WeakMap();
function unwrapped(value) {
    // A proxy an earlier test's controller made, wrapped again by this one.
    while (proxiedTargets.has(value))
        value = proxiedTargets.get(value);
    return value;
}
function bounded(promise, milliseconds) {
    let timer;
    return Promise.race([
        promise,
        new Promise((resolve) => {
            timer = setTimeout(() => resolve(WORKER_TIMED_OUT), milliseconds);
        }),
    ]).finally(() => clearTimeout(timer));
}
const base = (adapter[targetTestExport] ?? adapter.test);
const baseExpect = adapter.expect;
const GENERATED_EVIDENCE_DIRECTORY = "__SUPERCOV_EVIDENCE_DIRECTORY__";
// A pid is not an identity. Pool runners restore several VMs from one
// snapshot and re-execute tests in fresh workers that all carry the same
// pid; without a per-process token their attempts hash to one identity and
// their journals land in one file. The token mixes time with randomness
// because restored clones may also share entropy state.
const processInstanceToken = (() => {
    let random = "";
    try {
        random = randomBytes(3).toString("hex");
    }
    catch {
        random = Math.floor(Math.random() * 16777215).toString(16);
    }
    return `${random}${process.hrtime.bigint().toString(36).slice(-5)}`;
})();
const evidenceWriterIdentity = () => (process.env.SUPERCOV_EXECUTION_LOG_SHARD ?? `pid-${process.pid}-${processInstanceToken}`)
    .replace(/[^A-Za-z0-9_-]/g, "_");
const GENERATED_RUN_ID = "__SUPERCOV_RUN_ID__";
const PHASE_STORAGE_KEY = "__supercov_phase";
// Wall-clock accounting for every browser round-trip this shim performs,
// enabled by SUPERCOV_PHASE_TIMING=1. One summary line per test on stderr;
// a single boolean check when disabled.
const generatedPhaseTiming = "__SUPERCOV_PHASE_TIMING__";
const PHASE_TIMING = process.env["SUPERCOV_PHASE_TIMING"] === "1" || generatedPhaseTiming === "1";
const timingBuckets = PHASE_TIMING ? new Map() : undefined;
function timingCount(bucket, milliseconds = 0) {
    if (!timingBuckets)
        return;
    const entry = timingBuckets.get(bucket) ?? { calls: 0, ms: 0 };
    entry.calls += 1;
    entry.ms += milliseconds;
    timingBuckets.set(bucket, entry);
}
// How late the test process's event loop runs, while timing: an awaited
// round trip waits for its reply on this loop as well as on the browser.
if (timingBuckets) {
    let expected = performance.now() + 5;
    setInterval(() => {
        const now = performance.now();
        if (now - expected > 1)
            timingCount("probe.loopLag", now - expected);
        expected = now + 5;
    }, 5).unref?.();
}
async function timed(bucket, work) {
    if (!timingBuckets)
        return work();
    const started = performance.now();
    try {
        return await work();
    }
    finally {
        timingCount(bucket, performance.now() - started);
    }
}
function timingReport(label) {
    if (!timingBuckets)
        return;
    const summary = Object.fromEntries([...timingBuckets.entries()].map(([bucket, entry]) => [bucket, { calls: entry.calls, ms: Math.round(entry.ms) }]));
    const line = JSON.stringify({ label, summary });
    console.error(`[supercov-timing] ${line}`);
    // Pooled runners swallow worker stderr for passing tests, so the report
    // also lands as a file beside the evidence, which rides the workspace
    // mount back to the host.
    try {
        const resolved = resolve(process.cwd(), ".supercov/phase-timing");
        mkdirSync(resolved, { recursive: true });
        appendJsonLineSync(resolve(resolved, `phase-timing-${process.pid}.jsonl`), `${line}\n`);
    }
    catch {
        // Timing must never affect the run.
    }
    timingBuckets.clear();
}
const ACTION_METHODS = new Set([
    "blur",
    "check",
    "click",
    "dblclick",
    "dispatchEvent",
    "dragTo",
    "evaluate",
    "evaluateHandle",
    "fill",
    "focus",
    "goBack",
    "goForward",
    "goto",
    "hover",
    "press",
    "reload",
    "selectOption",
    "setInputFiles",
    "tap",
    "type",
    "uncheck",
]);
// The calls that open and close a test's browser contexts and pages, as
// Playwright's own fixtures make them while setting a test up and tearing
// it down: no wait of the test's, and not where its own time starts.
const LIFECYCLE = new Set(["Browser.newContext", "Browser.newPage", "BrowserContext.newPage", "BrowserContext.close", "Page.close"]);
const REQUEST_METHODS = new Set([
    "delete",
    "fetch",
    "get",
    "head",
    "patch",
    "post",
    "put",
]);
function isApiRequestContext(value) {
    const candidate = value;
    return (typeof candidate["fetch"] === "function" &&
        typeof candidate["get"] === "function" &&
        typeof candidate["post"] === "function");
}
/**
 * Where in the test's own code a call was made, for a timeout's reason: the
 * stack through these proxies runs past V8's usual ten frames.
 */
function testSite() {
    const limit = Error.stackTraceLimit;
    Error.stackTraceLimit = 50;
    const stack = new Error().stack?.split("\n").slice(2) ?? [];
    Error.stackTraceLimit = limit;
    // A strong pass runs the suite in its isolated copy of the project, under
    // `.supercov/`: the test's frame is any outside `node_modules`, said
    // relative to where the suite runs.
    const frame = stack.find((line) => /[/\\]tests?[/\\]|\.(spec|test)\.[cm]?[jt]sx?:/.test(line) && !line.includes("node_modules"));
    if (!frame)
        return undefined;
    const root = process.cwd().replaceAll("\\", "/");
    const place = frame.trim().replace(/^at\s+/, "").replaceAll("\\", "/").replace(`${pathToFileURL(root).href}/`, "").replace(`${root}/`, "");
    // `name (file:line:column)`: the place alone.
    return /\(([^()]+)\)$/.exec(place)?.[1] ?? place;
}
function callerSource() {
    const stack = new Error().stack?.split("\n").slice(2) ?? [];
    const candidate = stack.find((line) => /[/\\]tests[/\\]/.test(line) &&
        !line.includes(".supercov") &&
        !line.includes("node_modules"));
    if (!candidate)
        return undefined;
    const normalized = candidate.trim().replace(/^at\s+/, "");
    const projectRoot = process.env["SUPERCOV_PROJECT_ROOT"]
        ?.replaceAll("\\", "/")
        .replace(/\/$/, "");
    if (!projectRoot)
        return normalized;
    // A stack frame's URL is what Node's pathToFileURL produces -- on Windows
    // `file:///C:/...`, never a hand-built `file://C:/...` -- so strip the
    // prefix derived the same way, then the bare path for frames without one.
    return normalized
        .replace(`${pathToFileURL(projectRoot).href}/`, "")
        .replace(`${projectRoot}/`, "");
}
class CoveragePhaseController {
    scope;
    configuredHeaders;
    phases = [];
    counter = 0;
    lastActionId;
    activePhaseId;
    pages = new Set();
    workers = new Set();
    contexts = new Set();
    cdpSessions = new Map();
    newDocumentScriptIds = new Map();
    pendingRegistrations = new Set();
    pendingAssertion;
    pageRegistrations = new WeakMap();
    scriptUpdate = Promise.resolve();
    proxyCache = new WeakMap();
    // Each proxy's Playwright object: calls made on it are not the test's.
    proxyTargets = new WeakMap();
    runtimeSnapshots;
    // Contexts whose creation the collector did not observe: it does not know
    // what `extraHTTPHeaders` their owner configured, so it must not rewrite
    // them (the scope cookie and the fetch patch still carry attribution).
    // A worker-scoped context launched through a patched BrowserType is found
    // later but is not opaque: its original headers were captured at launch.
    adoptedContexts = new Set();
    // Listeners installed on contexts that outlive this test, removed on
    // dispose so a worker-scoped context does not keep registering pages with
    // controllers of tests that already finished.
    ownerListeners = new Map();
    // Contexts that closed during the test: a phase sent to one failed, and
    // its cookies were then tried again host by host.
    closedContexts = new WeakSet();
    // Snapshots read from pages the suite closed before teardown. A `page`
    // fixture override tears down before the collector's own fixture, and a
    // closed page cannot be evaluated, so the evidence is taken on the way out.
    earlySnapshots = [];
    // Evidence documents gave as they left (`__supercovLeaving`), merged with
    // the rest when there is any.
    leftSnapshots = [];
    snapshottedPages = new WeakSet();
    snapshottedWorkers = new WeakSet();
    // Workers that did not answer an evaluation in time. They are not waited
    // for again until one answers.
    unresponsiveWorkers = new WeakSet();
    // Each worker's token, under which it pushes its evidence to its pages
    // before it blocks in Atomics.wait (see runtime.mjs).
    workerTokens = new WeakMap();
    // Workers that answered their registration without Supercov's runtime: a
    // worker built from a string (a `blob:` URL), or from a script nobody
    // instrumented. There is no phase to set in them and no evidence to read,
    // and Actual's blocked ones were most of what each step waited for.
    workersWithoutRuntime = new WeakSet();
    // Set when a worker's evidence could not be read: the test's coverage is
    // then a lower bound.
    workerEvidenceMissing = false;
    // A strong attempt's: the test's default timeouts (`watchWaits`), the
    // calls it made on Playwright's objects that have not settled, each with
    // when its own timeout ends it, the newest of them, since when its pages
    // have sent and answered no request (`stall`), and the requests they sent
    // that are not answered yet (`pageWork`).
    waitTimeouts;
    waits = new Set();
    newestWait;
    testCalledAt;
    matcherSite;
    quietSince = Date.now();
    unanswered = new Set();
    disposed = false;
    // Parameter properties are stateful despite the base ESLint rule treating
    // this as an empty constructor.
    // eslint-disable-next-line no-useless-constructor
    constructor(scope, configuredHeaders = {}, baseURL) {
        this.scope = scope;
        this.scopeValue = encodeCoverageScope(scope);
        this.configuredHeaders = configuredHeaders;
        // Where the app under test is served: the project's base URL, and the
        // local hosts a web server listens on. A cookie is kept per host, for
        // every port of it.
        const hosts = ["http://localhost/", "http://127.0.0.1/"];
        try {
            if (baseURL)
                hosts.unshift(new URL("/", baseURL).href);
        }
        catch {
            // A base URL Playwright itself would refuse.
        }
        this.appHosts = [...new Set(hosts)];
        this.coveredHosts = this.appHosts.map((url) => new URL(url).hostname);
        this.secureHosts = this.appHosts.map((url) => new URL(url)).filter(siteCopyAccepted).map((host) => host.hostname);
    }
    allPages() {
        return [...this.pages];
    }
    /** Any Playwright object of this test's, to make internal calls through. */
    anyOwner() {
        for (const owners of [this.contexts, this.pages, this.workers])
            for (const owner of owners)
                return owner;
        return undefined;
    }
    allWorkers() {
        return [...this.workers];
    }
    async collectRuntimeSnapshots() {
        if (this.runtimeSnapshots)
            return this.runtimeSnapshots;
        return internally(this.anyOwner() ?? [...liveTrackedContexts()][0], () => this.collectRuntimeSnapshotsNow());
    }
    async collectRuntimeSnapshotsNow() {
        timingCount("collectRuntimeSnapshots.cold");
        // Contexts the suite created without going through any fixture the
        // collector wraps (a raw `browser.newContext()` mid-test) are found
        // through their browser now, so their still-open pages are read too.
        await this.adoptTrackedContexts().catch(() => undefined);
        const snapshots = [...this.earlySnapshots];
        for (const page of this.allPages()) {
            if (this.snapshottedPages.has(page))
                continue;
            snapshots.push(...(await this.snapshotPage(page)));
        }
        for (const worker of this.allWorkers()) {
            if (this.snapshottedWorkers.has(worker))
                continue;
            const snapshot = await this.snapshotWorker(worker, this.allPages());
            if (snapshot)
                snapshots.push(snapshot);
        }
        // A snapshot read as columns is stored as it is; merged with what
        // documents handed over as they left, its events are objects again.
        this.runtimeSnapshots = this.leftSnapshots.length > 0
            ? [mergeSnapshots([...this.leftSnapshots, ...snapshots.map(eventsOfColumns)])]
            : snapshots;
        return this.runtimeSnapshots;
    }
    /**
     * A worker's evidence, or nothing when it cannot be read. A worker that
     * closed with its page has nothing left to read; one that did not answer
     * in time is still running and its evidence is missing from this test.
     */
    async snapshotWorker(worker, pages) {
        if (this.workersWithoutRuntime.has(worker)) {
            // Asked once more, without waiting: it may have loaded an
            // instrumented script since it was registered.
            const answer = await bounded(readSnapshot(worker).catch(() => undefined), WORKER_ACTIVATION_WAIT_MS);
            if (answer && answer !== WORKER_TIMED_OUT) {
                this.snapshottedWorkers.add(worker);
                return answer;
            }
            return undefined;
        }
        const answer = await bounded(readSnapshot(worker)
            .then((snapshot) => snapshot ?? { decisions: [], hits: [], events: [] })
            .catch(() => undefined), WORKER_SNAPSHOT_WAIT_MS);
        if (answer === WORKER_TIMED_OUT) {
            this.unresponsiveWorkers.add(worker);
            // Blocked in Atomics.wait, it pushed what it recorded before it
            // blocked; that is all of it while the push is current.
            const pushed = await this.pushedWorkerEvidence(worker, pages);
            if (pushed?.current) {
                this.snapshottedWorkers.add(worker);
                return pushed.snapshot;
            }
            this.workerEvidenceMissing = true;
            return pushed?.snapshot;
        }
        this.snapshottedWorkers.add(worker);
        return answer;
    }
    /**
     * A worker's latest push, found by the token it answered with when it was
     * registered, or else by its URL when no other worker of the page pushed
     * from the same one: a worker that blocks on its first message may never
     * have answered at all.
     */
    async pushedWorkerEvidence(worker, pages) {
        const token = this.workerTokens.get(worker);
        const url = worker.url();
        for (const page of pages) {
            const pushed = await bounded(page
                .evaluate(({ token, url }) => {
                const entries = globalThis.__SUPERCOV_WORKER_EVIDENCE__?.() ?? [];
                const byToken = token ? entries.find((entry) => entry.token === token) : undefined;
                const byUrl = entries.filter((entry) => entry.url === url);
                const found = byToken ?? (byUrl.length === 1 ? byUrl[0] : undefined);
                return found ? JSON.stringify(found) : undefined;
            }, { token, url })
                .then((text) => (typeof text === "string" ? JSON.parse(text) : undefined))
                .catch(() => undefined), WORKER_ACTIVATION_WAIT_MS);
            if (pushed && pushed !== WORKER_TIMED_OUT)
                return pushed;
        }
        return undefined;
    }
    async snapshotPage(page) {
        const snapshots = [];
        for (const frame of page.frames()) {
            snapshots.push(await readSnapshot(frame)
                .then((snapshot) => snapshot ?? { decisions: [], hits: [], events: [] })
                .catch(() => ({
                decisions: [],
                hits: [],
                events: [],
            })));
            if (process.env.SUPERCOV_WASM_REGIONS === "1") {
                // What the frame's wasm ran since the last take is this test's.
                const regions = await frame
                    .evaluate(() => globalThis.__SUPERCOV_DIRECT_RUNTIME__?.takeWasmRegions?.() ?? [])
                    .catch(() => []);
                directRuntime()?.appendWasmRecord?.(this.scope.attemptId, regions);
            }
        }
        return snapshots;
    }
    /** Read a registered page's evidence while it can still be evaluated. */
    async snapshotBeforeClose(page) {
        page = unwrapped(page);
        if (!this.pages.has(page) || this.snapshottedPages.has(page) || this.runtimeSnapshots)
            return;
        return internally(page, () => this.snapshotBeforeCloseNow(page));
    }
    async snapshotBeforeCloseNow(page) {
        this.snapshottedPages.add(page);
        this.earlySnapshots.push(...(await this.snapshotPage(page)));
        // A dedicated worker ends with the page that owns it, so it is read
        // now; read after the page closed, a worker that ran the test's code
        // reported nothing.
        for (const worker of page.workers()) {
            if (this.snapshottedWorkers.has(worker))
                continue;
            const snapshot = await this.snapshotWorker(worker, [page]);
            if (snapshot)
                this.earlySnapshots.push(snapshot);
        }
    }
    /**
     * Register every live context the process created outside the wrapped
     * fixtures: contexts launched directly (`launchPersistentContext`) and
     * every context of every browser launched or connected directly.
     */
    async adoptTrackedContexts() {
        if (this.disposed)
            return;
        // Open contexts can live for the whole suite. Send their scripts
        // and cookies together, then register their pages in discovery
        // order, independent of which browser replies first.
        let previous;
        for (const context of liveTrackedContexts()) {
            if (this.contexts.has(context))
                continue;
            const after = previous;
            const adopted = !trackedContextConfiguredHeaders.has(context);
            previous = internally(context, () => this.registerContext(context, { adopted, after })).catch(() => after);
        }
        await previous;
    }
    /**
     * Start the pages an earlier test left open (a page a serial describe
     * opens in `beforeAll`, a worker-scoped one) with no evidence, and return
     * what they held. Their documents kept every hit since they loaded, and
     * each later test was credited with what the tests before it ran. What
     * they held is the earlier tests' (already recorded) and work between
     * tests, such as a `beforeAll` signing in: no test's. A document that
     * already has one of this test's phases is left alone: a reset that
     * arrives late must not drop what this test ran.
     */
    /**
     * `pages`, when given, are the pages the test starts with, read from the
     * live contexts while those are being registered: what they carry is in
     * their documents, which registering a context does not touch, so the
     * test's setup need not wait for one before the other.
     */
    async takeCarriedEvidence(pages) {
        if (pages === undefined)
            await Promise.all([...this.pendingRegistrations]);
        const targets = pages ?? this.allPages();
        return internally(targets[0] ?? this.anyOwner(), () => this.takeCarriedEvidenceNow(targets));
    }
    async takeCarriedEvidenceNow(pages) {
        const prefix = `${this.scope.attemptId}:`;
        const take = (target) => bounded(target
            .evaluate((prefix) => {
            const coverageGlobal = globalThis;
            if (String(coverageGlobal.__SUPERCOV_PHASE_ID__ ?? "").startsWith(prefix))
                return undefined;
            const getSnapshot = coverageGlobal.__SUPERCOV_COVERAGE_SNAPSHOT__;
            const compact = coverageGlobal.__SUPERCOV_COMPACT_SNAPSHOT__;
            const reset = coverageGlobal.__SUPERCOV_RESET__;
            if (!getSnapshot || !reset)
                return undefined;
            const snapshot = typeof compact === "function" ? compact(getSnapshot()) : JSON.stringify(getSnapshot());
            reset();
            return snapshot;
        }, prefix)
            .then((text) => (typeof text === "string" ? expandSnapshot(JSON.parse(text)) : undefined))
            .catch(() => undefined), WORKER_ACTIVATION_WAIT_MS);
        const taken = await Promise.all(pages.flatMap((page) => [
            ...page.frames().map(take),
            ...page.workers().map(take),
        ]));
        const snapshots = taken.filter((snapshot) => snapshot && snapshot !== WORKER_TIMED_OUT &&
            (snapshot.hits?.length || snapshot.events?.length || snapshot.decisions?.length));
        return snapshots.length > 0 ? mergeSnapshots(snapshots) : undefined;
    }
    /**
     * A page is registered once, and whoever asks while that is under way
     * waits for it. Playwright announces a page to the context's listener
     * before the fixture that hands it to the test has it, so the listener
     * started the registration and the fixture, finding the page known,
     * returned at once: the test's first `page.goto` began before the page had
     * the session a phase is installed through. The document it loaded did not
     * know its phase, and its hits were left to be placed by their time.
     */
    registerPage(page) {
        page = unwrapped(page);
        if (this.disposed)
            return Promise.resolve();
        let registration = this.pageRegistrations.get(page);
        if (!registration) {
            registration = internally(page, () => this.registerNewPage(page));
            this.pageRegistrations.set(page, registration);
        }
        return registration;
    }
    // A shared page outlives its test. Keep its listeners only until
    // disposal, or each new worker registers with every earlier test too.
    listen(owner, listeners) {
        for (const [event, listener] of listeners)
            owner.on(event, listener);
        this.ownerListeners.set(owner, listeners);
    }
    async registerNewPage(page) {
        if (this.pages.has(page))
            return;
        timingCount("registerPage");
        this.pages.add(page);
        const context = page.context();
        const tracked = liveTrackedContexts().has(context);
        const headersKnown = trackedContextConfiguredHeaders.has(context);
        await this.registerContext(context, {
            adopted: !this.contexts.has(context) && tracked && !headersKnown,
        });
        // A page of a context whose headers are not known learns each phase
        // from a new-document script replaced through a session of its own
        // (activatePage). Every other page needs none: a session with the
        // Page domain on has the browser send it every event of the page a
        // second time, and the browser's own process spent more on that than
        // the renderers spent running the instrumented app.
        const cdp = this.adoptedContexts.has(context)
            ? await page.context().newCDPSession(page).catch(() => undefined)
            : undefined;
        if (cdp) {
            // Chromium runs a session's new-document scripts only once the
            // session has enabled the Page domain. Without it the script that
            // tells a document its phase was accepted and never ran: a page
            // learned its phase only from the next action, after it had
            // loaded, and everything it ran while loading was placed by time.
            await cdp.send("Page.enable").catch(() => undefined);
            this.cdpSessions.set(page, cdp);
        }
        const phaseId = this.requestPhaseId();
        if (phaseId && this.adoptedContexts.has(context))
            await this.activatePage(page, phaseId);
        else if (phaseId)
            await this.activateFrames(phaseId, [page]);
        const listeners = [["worker", (worker) => { void this.registerWorker(worker); }]];
        // A strong attempt's page whose mutant ran past its hit limit says so.
        if (this.scope.mutant && this.scope.mutant !== "-") {
            listeners.push(["console", (message) => {
                if (message.text().includes(PAGE_TIMEOUT_MARKER))
                    this.mutantRanAway = true;
            }]);
        }
        this.listen(page, listeners);
        for (const worker of page.workers())
            void this.registerWorker(worker);
    }
    async registerContext(context, { adopted = false, after } = {}) {
        context = unwrapped(context);
        if (this.contexts.has(context) || this.disposed)
            return;
        this.contexts.add(context);
        patchContextPrototype(context);
        if (adopted)
            this.adoptedContexts.add(context);
        return internally(context, () => this.registerContextNow(context, adopted, after));
    }
    async registerContextNow(context, adopted, after) {
        if (timingBuckets) {
            const copies = (contextScriptCopies.get(context) ?? 0) + 1;
            contextScriptCopies.set(context, copies);
            timingCount(copies > 1 ? "registerContext.again" : "registerContext.first", copies);
        }
        // The context's own scripts first: sent when it was made, so they
        // are in place, or sent now for a context made some other way.
        await prepareContext(context);
        // Then what every new document of the context runs for this test, in
        // this order, as one script: one call where several, each awaited,
        // were most of what a test waited for before its page opened. Each
        // part runs on its own, as separate scripts did, so one that throws
        // leaves the others.
        const parts = [];
        // A context that outlives its test (a worker-scoped browser fixture)
        // is registered again by every later test. Every copy publishes its
        // own attempt, so the newest wins, and the fetch patch is installed
        // once and reads the attempt at call time: a stale copy can never pin
        // an old scope onto a request. Where Playwright can remove a script
        // (its `addInitScript` returns a disposable), the previous test's copy is
        // removed once this one is in place, so a document runs one copy:
        // they accumulated to some fifty per context on a long suite, each
        // sent to every new page and frame and run by every document.
        // A strong pass's attempt: its mutant on in every document, before
        // the page's own scripts.
        const mutant = this.scope.mutant;
        if (mutant) {
            const at = mutant.lastIndexOf("#");
            parts.push(`(${activatePageMutant})(${JSON.stringify(mutant === "-"
                ? { file: null, index: -1, marker: PAGE_TIMEOUT_MARKER }
                : { file: mutant.slice(0, at), index: Number(mutant.slice(at + 1)), marker: PAGE_TIMEOUT_MARKER })});`);
            // What the document has yet to do, for a stalled attempt's
            // watch: before the page's own scripts set a timer.
            parts.push(`(${watchPageWork})();`);
        }
        parts.push(`(${announceAttempt})(${JSON.stringify({
            attemptId: this.scope.attemptId,
            scopeHeader: COVERAGE_SCOPE_HEADER,
            scopeValue: this.scopeValue,
            scopeCookie: COVERAGE_SCOPE_COOKIE,
            scopeSiteCookie: COVERAGE_SCOPE_SITE_COOKIE,
            siteCopyHosts: adopted ? [] : this.siteCopyHosts(context),
        })});`);
        // A new document starts in the last action's phase, from the cookie
        // each action sets: one script per context, where a script replaced on
        // every page at every phase took two Playwright calls each time.
        parts.push(`(${startDocumentInPhase})(${JSON.stringify({
            attemptId: this.scope.attemptId,
            phaseCookie: COVERAGE_DOCUMENT_PHASE_COOKIE,
            phaseSiteCookie: COVERAGE_DOCUMENT_PHASE_SITE_COOKIE,
        })});`);
        const [added] = await Promise.all([
            context.addInitScript({ content: separately(parts) }).catch(() => undefined),
            adopted ? undefined : this.updateContextHeaders(context, this.requestPhaseId(), this.lastActionId),
        ]);
        if (typeof added?.dispose === "function") {
            const previous = contextInitScripts.get(context);
            contextInitScripts.set(context, added);
            // Not awaited: the test waits for nothing it needs here, and a
            // context closed meanwhile has no script left to remove.
            if (previous)
                void internally(context, () => previous.dispose()).catch(() => undefined);
            if (timingBuckets)
                contextScriptCopies.set(context, 1);
        }
        if (after)
            await after;
        const register = (page) => {
            const pending = this.registerPage(page).finally(() => this.pendingRegistrations.delete(pending));
            this.pendingRegistrations.add(pending);
        };
        const registerServiceWorker = (worker) => {
            void this.registerWorker(worker);
        };
        const closed = () => this.closedContexts.add(context);
        const listeners = [["page", register], ["serviceworker", registerServiceWorker], ["close", closed]];
        // A strong attempt's pages are busy while they send or have
        // answered a request: not stalled.
        if (this.waitTimeouts) {
            const sent = (request) => {
                this.quietSince = Date.now();
                this.unanswered.add(request);
            };
            const answered = (request) => {
                this.quietSince = Date.now();
                this.unanswered.delete(request);
            };
            listeners.push(["request", sent], ["requestfinished", answered], ["requestfailed", answered]);
        }
        this.listen(context, listeners);
        for (const worker of context.serviceWorkers())
            void this.registerWorker(worker);
        for (const page of context.pages())
            register(page);
    }
    async registerWorker(worker) {
        worker = unwrapped(worker);
        if (this.workers.has(worker))
            return;
        this.workers.add(worker);
        return internally(worker, () => this.registerWorkerNow(worker));
    }
    async registerWorkerNow(worker) {
        const phaseId = this.requestPhaseId();
        const registration = await worker
            .evaluate(({ attemptId, scopeHeader, scopeValue, phaseHeader, phase }) => {
            globalThis.__SUPERCOV_MCDC_TEST_ID__ = attemptId;
            globalThis.__SUPERCOV_ATTEMPT__ = { attemptId, scopeValue };
            globalThis.__SUPERCOV_PHASE_ID__ = phase;
            globalThis.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__?.(attemptId, phase);
            const answer = {
                token: globalThis.__SUPERCOV_WORKER_TOKEN__,
                runtime: typeof globalThis.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__ === "function",
            };
            // A worker can survive into the next test. Wrapping fetch
            // again let the oldest wrapper overwrite every later scope.
            if (globalThis.__SUPERCOV_BROWSER_FETCH_PATCHED__)
                return answer;
            const originalFetch = globalThis.fetch?.bind(globalThis);
            if (!originalFetch)
                return answer;
            globalThis.__SUPERCOV_BROWSER_FETCH_PATCHED__ = true;
            globalThis.fetch = ((input, init) => {
                // As in a page: another origin would be asked first, and may
                // refuse a header it does not expect.
                try {
                    const target = new URL(input instanceof Request ? input.url : String(input), globalThis.location.href);
                    if (target.origin !== globalThis.location.origin)
                        return originalFetch(input, init);
                }
                catch {
                    return originalFetch(input, init);
                }
                const headers = new Headers(init?.headers ??
                    (input instanceof Request ? input.headers : undefined));
                headers.set(scopeHeader, globalThis.__SUPERCOV_ATTEMPT__?.scopeValue ?? scopeValue);
                const current = globalThis.__SUPERCOV_PHASE_ID__;
                if (current)
                    headers.set(phaseHeader, current);
                return originalFetch(input, { ...init, headers });
            });
            return answer;
        }, {
            attemptId: this.scope.attemptId,
            scopeHeader: COVERAGE_SCOPE_HEADER,
            scopeValue: this.scopeValue,
            phaseHeader: COVERAGE_PHASE_HEADER,
            phase: phaseId,
        })
            .catch(() => undefined);
        if (typeof registration?.token === "string")
            this.workerTokens.set(worker, registration.token);
        if (registration?.runtime === false)
            this.workersWithoutRuntime.add(worker);
    }
    async beginAction(operation) {
        timingCount("beginAction");
        const phase = this.createPhase("action", operation);
        this.lastActionId = phase.id;
        this.activePhaseId = phase.id;
        await timed("action.activateInBrowser", () => this.activateInBrowser(phase.id, phase.id));
        return phase;
    }
    beginAssertion(operation, source = callerSource(), reachesBrowser = true) {
        timingCount("beginAssertion");
        const phase = this.createPhase("assertion", operation, this.lastActionId, source);
        // An assertion that is over before any message could reach the
        // browser (`expect(value).toBe(1)`) gets no browser phase: telling the
        // page and the app's cookies afterwards labelled what the page did
        // next, the last action's work, as this assertion's, and queued two
        // calls ahead of the test's next action.
        if (!reachesBrowser) {
            timingCount("assertion.offBrowser");
            return phase;
        }
        this.activePhaseId = phase.id;
        // Playwright queues browser protocol commands in order. Starting this
        // evaluation before an async locator assertion is sufficient to tag its
        // polling work without turning synchronous expect matchers into promises.
        void timed("assertion.activateInBrowser", () => this.activateInBrowser(phase.id));
        return phase;
    }
    /**
     * An instrumented assertion's phase, opened around its arguments as well
     * as its matcher, which reaches the browser just before the first thing
     * in it that can: a call on one of the test's Playwright objects, or a
     * matcher that waits (promotePendingAssertion). Playwright sends calls in
     * order, so the page has the phase before anything the assertion asks of
     * it. One that asks nothing of the page sends nothing.
     */
    beginBridgedAssertion(operation, source) {
        const phase = this.beginAssertion(operation, source, false);
        this.pendingAssertion = phase;
        return phase;
    }
    promotePendingAssertion() {
        const phase = this.pendingAssertion;
        if (!phase)
            return;
        this.pendingAssertion = undefined;
        timingCount("assertion.promoted");
        this.activePhaseId = phase.id;
        void timed("assertion.activateInBrowser", () => this.activateInBrowser(phase.id));
    }
    requestPhaseId() {
        return this.activePhaseId;
    }
    /** Keeps the calls a strong attempt makes, under its test's default timeouts. */
    watchWaits(timeouts) {
        this.waitTimeouts = timeouts;
    }
    /** A call the test made on one of Playwright's objects, until it settles. */
    trackWait(object, method, args, pending, site) {
        if (!this.waitTimeouts || !(pending instanceof Promise))
            return;
        // A locator assertion's `_expect` comes from Playwright's matcher:
        // where the test called the matcher.
        this.keepWait(describeCall(object, method, args), ownDeadline({ method, args, startedAt: Date.now(), request: isApiRequestContext(object), timeouts: this.waitTimeouts }), pending, site ?? this.matcherSite);
    }
    /**
     * An `expect.poll` or a `toPass`, until it settles: it ends by its own
     * timeout, `timeout` where the test gave one, else its config's.
     */
    keepRetries(operation, timeout, polls, pending) {
        if (!this.waitTimeouts || !(pending instanceof Promise))
            return;
        const ms = timeout ?? (polls ? this.waitTimeouts.expect : this.waitTimeouts.toPass);
        this.keepWait(operation, ms > 0 ? Date.now() + ms : Infinity, pending, this.matcherSite);
    }
    keepWait(operation, deadline, pending, at) {
        // Whether it is the test's own (not opening or closing a context or
        // a page, as Playwright's fixtures do); the first such call is where
        // the test's own time starts.
        // Where in the test it was called (`at`), for a timeout's reason.
        const wait = { operation: at ? `${operation} at ${at}` : operation, deadline, fromTest: !LIFECYCLE.has(operation.split(" ")[0]), startedAt: Date.now(), pending };
        if (wait.fromTest)
            this.testCalledAt ??= Date.now();
        this.waits.add(wait);
        this.newestWait = wait;
        const settled = () => this.waits.delete(wait);
        pending.then(settled, settled);
    }
    /** A default timeout the test set on a page or a context: the shortest counts. */
    lowerTimeout(method, args) {
        const ms = Number(args[0]);
        if (!this.waitTimeouts || !(ms > 0))
            return;
        const kind = method === "setDefaultTimeout" ? "action" : "navigation";
        const now = this.waitTimeouts[kind];
        this.waitTimeouts[kind] = now > 0 ? Math.min(now, ms) : ms;
    }
    /**
     * What the test's pages could still do that may end a stalled wait
     * before `limitAt` (`pendingBefore`), asked of every frame of every page
     * at once.
     */
    async pageWork(limitAt) {
        // The pages themselves, not the test's view of them: a question
        // asked through that would be a call of the test's, its newest.
        const pages = this.allPages().map((page) => this.proxyTargets.get(page) ?? page).filter((page) => !page.isClosed());
        const asked = pages.flatMap((page) => page.frames().map(async (frame) => {
            const answer = await bounded(internally(page, () => frame.evaluate(() => globalThis[Symbol.for("supercov.pageWork")]?.() ?? null)).catch(() => PAGE_GONE), PAGE_ANSWER_MS);
            return { url: frame.url(), answer: answer === WORKER_TIMED_OUT ? PAGE_BUSY : answer };
        }));
        const frames = await Promise.all(asked);
        const workers = pages.reduce((sum, page) => sum + page.workers().length, 0);
        return pendingBefore({ frames, requests: this.unanswered.size, workers, limitAt, now: Date.now() });
    }
    /**
     * What a strong attempt is stalled on before `limitAt`, if it is, what it
     * waits on now, and when the calls it waits on end by their own timeouts
     * past the limit, where they all do (`ownEndPast`).
     */
    stall(limitAt, testTimeoutAt) {
        const newest = this.newestWait;
        const stalled = stalledOn({ waits: this.waits, newest, limitAt, quietSince: this.quietSince, now: Date.now() });
        return {
            stalled: stalled?.operation,
            waiting: this.waits.has(newest) ? newest.operation : undefined,
            since: this.testCalledAt,
            ownEnd: ownEndPast({ waits: this.waits, limitAt, testTimeoutAt }),
        };
    }
    /**
     * The calls the test waits on now run past `limitAt` to their own
     * timeouts (`watchStall`), and the test's own outcome decides. Where
     * they have all ended before the limit, it holds again (`restore`).
     */
    extendPast(limitAt, restore) {
        const waits = [...this.waits];
        Promise.allSettled(waits.map((wait) => wait.pending)).then(() => {
            if (Date.now() < limitAt)
                restore();
        });
    }
    async dispose() {
        this.disposed = true;
        await Promise.all([...this.pendingRegistrations]);
        return internally(this.anyOwner(), () => this.disposeNow());
    }
    async disposeNow() {
        await this.scriptUpdate;
        for (const [owner, listeners] of this.ownerListeners) {
            for (const [event, listener] of listeners)
                owner.off?.(event, listener);
        }
        this.ownerListeners.clear();
        for (const [page, cdp] of this.cdpSessions) {
            // A closed page took its session with it: detaching it failed for
            // every page a test closed, each failure a Playwright error with a
            // stack, and was the only collector call on a slice that failed.
            if (page.isClosed?.())
                continue;
            const identifier = this.newDocumentScriptIds.get(page);
            if (identifier)
                await cdp
                    .send("Page.removeScriptToEvaluateOnNewDocument", {
                    identifier,
                })
                    .catch(() => undefined);
            await cdp.detach().catch(() => undefined);
        }
    }
    finish(phase, error) {
        if (this.pendingAssertion === phase)
            this.pendingAssertion = undefined;
        phase.endedAtMs = Date.now();
        phase.status = error === undefined ? "passed" : "failed";
        if (error !== undefined)
            phase.error = error instanceof Error ? error.message : String(error);
    }
    wrap(target) {
        const cached = this.proxyCache.get(target);
        if (cached)
            return cached;
        const proxy = new Proxy(target, {
            get: (object, property, receiver) => {
                if (property === "then")
                    return undefined;
                // Playwright's locator matchers validate `receiver.constructor.name`.
                // Preserve the native constructor rather than wrapping it as a method.
                if (property === "constructor")
                    return object.constructor;
                const value = Reflect.get(object, property, receiver);
                if (typeof value !== "function")
                    return value;
                const method = String(property);
                return (...args) => {
                    this.promotePendingAssertion();
                    // Where the test made the call, while its frame is
                    // still on the stack.
                    const site = this.waitTimeouts ? testSite() : undefined;
                    const isRequest = REQUEST_METHODS.has(method) &&
                        isApiRequestContext(object);
                    if (ACTION_METHODS.has(method) || isRequest) {
                        return (async () => {
                            const operation = `${object.constructor?.name ?? "Playwright"}.${method}`;
                            const phase = await this.beginAction(operation);
                            try {
                                const pending = Reflect.apply(value, object, isRequest ? this.scopeApiRequest(args) : args);
                                this.trackWait(object, method, args, pending, site);
                                const result = await pending;
                                this.finish(phase);
                                return this.prepareResult(result);
                            }
                            catch (error) {
                                this.finish(phase, error);
                                throw error;
                            }
                        })();
                    }
                    const invokedArgs = method === "newContext" && object.constructor?.name === "Browser"
                        ? this.scopeBrowserContext(args)
                        : args;
                    const result = Reflect.apply(value, object, invokedArgs);
                    if (method === "setDefaultTimeout" || method === "setDefaultNavigationTimeout")
                        this.lowerTimeout(method, invokedArgs);
                    this.trackWait(object, method, invokedArgs, result, site);
                    return this.wrapResult(result, method === "newContext" ? invokedArgs : undefined);
                };
            },
        });
        this.proxyCache.set(target, proxy);
        this.proxyTargets.set(proxy, target);
        proxiedTargets.set(proxy, target);
        // Playwright's built-in `page` fixture is created through the wrapped
        // worker-scoped browser. The test-scoped fixture sees that proxy again;
        // treating our own proxy as a fresh target would nest wrappers, emit two
        // phases for one operation, and perform every browser activation twice.
        this.proxyCache.set(proxy, proxy);
        return proxy;
    }
    createPhase(kind, operation, causedByPhaseId, source = callerSource()) {
        const phase = {
            id: `${this.scope.attemptId}:phase:${++this.counter}`,
            kind,
            operation,
            ...(source ? { source } : {}),
            ...(causedByPhaseId ? { causedByPhaseId } : {}),
            startedAtMs: Date.now(),
        };
        this.phases.push(phase);
        return phase;
    }
    wrapResult(result, sourceArgs) {
        if (result instanceof Promise)
            return result.then((resolved) => this.prepareResult(resolved, sourceArgs));
        if (result === null ||
            typeof result !== "object" ||
            Array.isArray(result) ||
            ArrayBuffer.isView(result))
            return result;
        return this.wrap(result);
    }
    async prepareResult(result, sourceArgs) {
        if (!result ||
            typeof result !== "object" ||
            Array.isArray(result) ||
            ArrayBuffer.isView(result))
            return result;
        const candidate = result;
        // A native dialog is Playwright's own object, returned as it is. Its
        // `type()` was taken for a locator's action: it returned a promise
        // where Playwright returns a string, and started a phase whose
        // activation waits on the page, which runs nothing while the dialog
        // is open, so the dialog could never be answered and the page never
        // closed. Nothing a dialog's methods do is the application's work.
        if (typeof candidate["accept"] === "function" &&
            typeof candidate["dismiss"] === "function" &&
            typeof candidate["defaultValue"] === "function")
            return result;
        if (typeof candidate["contexts"] === "function" &&
            typeof candidate["newContext"] === "function")
            trackBrowser(result);
        if (typeof candidate["pages"] === "function" &&
            typeof candidate["route"] === "function") {
            const configuredHeaders = sourceArgs?.[0]
                ?.extraHTTPHeaders ?? this.configuredHeaders;
            trackContext(result, configuredHeaders);
            await this.registerContext(result);
        }
        if (typeof candidate["frames"] === "function" &&
            typeof candidate["context"] === "function")
            await this.registerPage(result);
        return this.wrap(result);
    }
    scopeApiRequest(args) {
        const scoped = [...args];
        const optionIndex = 1;
        const phaseId = this.requestPhaseId();
        const coverageHeaders = {
            [COVERAGE_SCOPE_HEADER]: this.scopeValue,
            ...(phaseId ? { [COVERAGE_PHASE_HEADER]: phaseId } : {}),
        };
        const options = scoped[optionIndex] && typeof scoped[optionIndex] === "object"
            ? scoped[optionIndex]
            : {};
        scoped[optionIndex] = {
            ...options,
            headers: mergeRequestHeaders(options.headers, coverageHeaders),
        };
        return scoped;
    }
    scopeBrowserContext(args) {
        const scoped = [...args];
        const options = scoped[0] && typeof scoped[0] === "object"
            ? scoped[0]
            : {};
        // The scope reaches the app in cookies once the context is
        // registered (`updateContextHeaders`); headers on the context would
        // go to every origin the page fetches from.
        scoped[0] = { ...options };
        return scoped;
    }
    /**
     * Tell every context, frame, worker and future document of the test about
     * a new phase. The four go to different targets and none waits on another,
     * so they run together: an action waits for the slowest instead of their
     * sum, which was most of what Actual's suite spent under Supercov (47 of
     * the 43 extra seconds, with the database worker's bounded wait the
     * largest part).
     */
    activateInBrowser(phaseId, documentPhaseId) {
        return internally(this.anyOwner(), () => this.activateInBrowserNow(phaseId, documentPhaseId));
    }
    async activateInBrowserNow(phaseId, documentPhaseId) {
        // One cookie set per browser policy, still written to every
        // context on every phase. A test can clear cookies between calls.
        const sets = new Map();
        await Promise.all([
            timed("activate.contextHeaders", () => Promise.all([...this.contexts]
                .filter((context) => !this.adoptedContexts.has(context) && !this.closedContexts.has(context))
                .map((context) => this.updateContextHeaders(context, phaseId, documentPhaseId, sets)))),
            this.activateFrames(phaseId),
            this.activateWorkers(phaseId),
            // A context whose headers are not known gets no cookies, so its
            // pages' new documents learn the phase from a script replaced here.
            timed("activate.pageScript", () => Promise.all([...this.pages]
                .filter((page) => this.adoptedContexts.has(page.context()))
                .map((page) => this.activatePage(page, phaseId)))),
            timingBuckets ? this.probeRoundTrips() : undefined,
        ]);
    }
    /**
     * While timing, beside each activation: how long a call that does nothing
     * takes to reach a page and come back, and a cookie read of the browser,
     * so an activation's time can be told apart from the round trip's.
     */
    async probeRoundTrips() {
        const page = [...this.pages].find((candidate) => !candidate.isClosed?.());
        if (!page)
            return;
        const clock = () => performance.timeOrigin + performance.now();
        await Promise.all([
            (async () => {
                const sent = clock();
                const inPage = await page.mainFrame().evaluate(() => performance.timeOrigin + performance.now()).catch(() => undefined);
                const back = clock();
                timingCount("probe.noopEvaluate", back - sent);
                if (typeof inPage === "number") {
                    timingCount("probe.toPage", inPage - sent);
                    timingCount("probe.fromPage", back - inPage);
                }
            })(),
            timed("probe.noopCookies", () => page.context().cookies("http://supercov.invalid/").catch(() => undefined)),
        ]);
    }
    async activateFrames(phaseId, pages = this.pages) {
        // The app's own hosts have the phase from the context's cookies, set
        // beside this; a document there writing them again was a round trip
        // to the cookie store per cookie, on every action. A context whose
        // headers are not known gets none, so its documents still write them.
        const scope = {
            id: phaseId,
            attemptId: this.scope.attemptId,
            storageKey: PHASE_STORAGE_KEY,
            scopeCookie: COVERAGE_SCOPE_COOKIE,
            scopeValue: this.scopeValue,
            phaseCookie: COVERAGE_PHASE_COOKIE,
            scopeSiteCookie: COVERAGE_SCOPE_SITE_COOKIE,
            phaseSiteCookie: COVERAGE_PHASE_SITE_COOKIE,
            coveredHosts: this.coveredHosts,
        };
        // A suite can keep dozens of contexts alive. Send the same
        // expression to each frame, without having Playwright walk and
        // rebuild the arguments for every single one. All values are
        // plain strings or arrays of strings. Every frame still answers.
        const expression = (values) => `(${activateFrame})(${JSON.stringify(values)})`;
        const normal = expression(scope);
        let adopted;
        await timed("activate.frameEvaluate", () => Promise.all([...pages].filter((page) => !page.isClosed?.()).flatMap((page) => {
            const message = this.adoptedContexts.has(page.context())
                ? (adopted ??= expression({ ...scope, coveredHosts: [] }))
                : normal;
            return page.frames().map((frame) => frame.evaluate(message)
                .catch(() => timingCount("activate.frameRefused")));
        })));
    }
    async activateWorkers(phaseId) {
        await timed("activate.workerEvaluate", () => Promise.all([...this.workers].map(async (worker) => {
            const activation = worker
                .evaluate((id) => {
                const coverageGlobal = globalThis;
                coverageGlobal.__SUPERCOV_PHASE_ID__ = id;
                coverageGlobal.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__?.(coverageGlobal.__SUPERCOV_MCDC_TEST_ID__ ?? "unscoped", id);
            }, phaseId)
                .then(() => this.unresponsiveWorkers.delete(worker))
                .catch(() => undefined);
            // Evaluations run in order, so one left queued still applies this
            // phase before any later one; it is only not waited for. One with
            // no runtime has nothing to apply unless it loads some later.
            if (this.unresponsiveWorkers.has(worker) || this.workersWithoutRuntime.has(worker))
                return;
            if ((await bounded(activation, WORKER_ACTIVATION_WAIT_MS)) === WORKER_TIMED_OUT)
                this.unresponsiveWorkers.add(worker);
        })));
    }
    /**
     * Tell the app which test and phase its requests belong to, in cookies on
     * the app's hosts. Headers set on the context went with every request the
     * browser made, to any origin, and a header on a request to another
     * origin makes the browser ask that origin first: one that allows only the
     * headers it uses refused, and the page's request failed under
     * measurement alone. A cookie never does. The page sends it to its own
     * site from the first navigation on, and, on a secure origin, to frames
     * of the app's other hosts as well.
     */
    /**
     * The app's hosts that get only the site copy of the scope and phase
     * cookies in this context: under Chromium, the hosts that accept it. A
     * Lax copy there would never be written again, and every reader prefers
     * it, so nothing may write one: not the actions, and not the script each
     * new document runs (`announceAttempt`).
     */
    siteCopyHosts(context) {
        return isChromium(context) ? this.secureHosts : [];
    }
    contextCookies(siteCopyHosts, phaseId, documentPhaseId) {
        const scope = encodeURIComponent(this.scopeValue);
        const phase = phaseId ? encodeURIComponent(phaseId) : undefined;
        const documentPhase = documentPhaseId ? encodeURIComponent(documentPhaseId) : undefined;
        const pairs = (scopeName, phaseName, documentName) => [
            [scopeName, scope],
            ...(phase ? [[phaseName, phase]] : []),
            ...(documentPhase ? [[documentName, documentPhase]] : []),
        ];
        // The context's own headers are left alone: they are the suite's, and
        // a test that sets more with `setExtraHTTPHeaders` keeps them. Setting
        // them back at every phase dropped a test's `X-Forwarded-For`.
        // Chromium sends a host's Secure SameSite=None cookie to its own
        // pages as well as to its frames on another site, so where it keeps
        // that copy the Lax copy carried the same values to the same requests
        // and was written twice at every action, for every context: half of
        // what each action cost the browser's network service. Every reader
        // takes either copy. Other browsers, and a context whose browser is
        // not known, keep both.
        const byHost = this.appHosts.map((url) => {
            const host = new URL(url);
            // For the app's own site: requests, navigations and sockets.
            const own = pairs(COVERAGE_SCOPE_COOKIE, COVERAGE_PHASE_COOKIE, COVERAGE_DOCUMENT_PHASE_COOKIE).map(([name, value]) => ({ name, value, url, sameSite: "Lax" }));
            // For its frames on another of its hosts: a cookie that
            // crosses sites must be Secure, which needs https or a local
            // host. Chromium keeps such a cookie only when it is given by
            // domain; given by an http URL it is dropped without a word.
            if (!siteCopyAccepted(host))
                return { cookies: own };
            const site = pairs(COVERAGE_SCOPE_SITE_COOKIE, COVERAGE_PHASE_SITE_COOKIE, COVERAGE_DOCUMENT_PHASE_SITE_COOKIE).map(([name, value]) => ({ name, value, domain: host.hostname, path: "/", sameSite: "None", secure: true }));
            return siteCopyHosts.includes(host.hostname) ? { cookies: site, refused: own } : { cookies: [...own, ...site] };
        });
        // Every host's cookies in one call: a call per host, each its own
        // round trip through Playwright, was most of what an action waited
        // for. A cookie is kept per host, for every port of it: hosts that
        // differ only by port gave the same cookies twice, and each goes once.
        // A cookie the browser refuses fails the whole call, so then each host
        // is given its own and one refused leaves the others theirs; a host
        // whose site copy is refused gets its Lax copy.
        const distinct = new Map();
        for (const cookie of byHost.flatMap((host) => host.cookies)) {
            const target = cookie.url ? new URL(cookie.url) : undefined;
            const where = target ? `${target.protocol}//${target.hostname}${target.pathname}` : `${cookie.domain}${cookie.path}`;
            const key = JSON.stringify([cookie.name, cookie.value, where, cookie.sameSite, cookie.secure ?? false]);
            if (!distinct.has(key))
                distinct.set(key, cookie);
        }
        return { cookies: [...distinct.values()], byHost };
    }
    async updateContextHeaders(context, phaseId, documentPhaseId, sets) {
        const hosts = this.siteCopyHosts(context);
        const site = hosts.length > 0;
        let batch = sets?.get(site);
        if (!batch) {
            batch = this.contextCookies(hosts, phaseId, documentPhaseId);
            sets?.set(site, batch);
        }
        const { cookies, byHost } = batch;
        await context.addCookies(cookies).catch((error) => {
            timingCount(timingBuckets ? `activate.cookiesRefused: ${String(error?.message ?? error).split("\n")[0].slice(0, 120)}` : "activate.cookiesRefused");
            return Promise.all(byHost.map(({ cookies, refused }) => context.addCookies(cookies).catch(() => {
                timingCount("activate.hostCookiesRefused");
                return refused ? context.addCookies(refused).catch(() => timingCount("activate.hostCookiesRefused")) : undefined;
            })));
        });
    }
    async activatePage(page, phaseId) {
        const cdp = this.cdpSessions.get(page);
        if (!cdp)
            return;
        this.scriptUpdate = this.scriptUpdate.then(async () => {
            const previous = this.newDocumentScriptIds.get(page);
            if (previous) {
                await cdp.send("Page.removeScriptToEvaluateOnNewDocument", {
                    identifier: previous,
                }).catch(() => undefined);
            }
            const installed = (await cdp
                .send("Page.addScriptToEvaluateOnNewDocument", {
                source: `globalThis.__SUPERCOV_PHASE_ID__=${JSON.stringify(phaseId)};globalThis.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__?.(globalThis.__SUPERCOV_MCDC_TEST_ID__??"unscoped",${JSON.stringify(phaseId)});`,
                runImmediately: true,
            })
                .catch(() => undefined));
            if (installed?.identifier)
                this.newDocumentScriptIds.set(page, installed.identifier);
        });
        await this.scriptUpdate.catch(() => undefined);
    }
}
function activateFrame({ id, attemptId, storageKey, scopeCookie, scopeValue, phaseCookie, scopeSiteCookie, phaseSiteCookie, coveredHosts }) {
    globalThis.__SUPERCOV_PHASE_ID__ = id;
    const coverageGlobal = globalThis;
    // A document that loaded under an earlier test's attempt (a page
    // adopted mid-life from a shared context) follows the current one.
    coverageGlobal.__SUPERCOV_ATTEMPT__ = { attemptId, scopeValue };
    coverageGlobal.__SUPERCOV_MCDC_TEST_ID__ = attemptId;
    coverageGlobal.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__?.(attemptId, id);
    try {
        localStorage.setItem(storageKey, id);
        if (coveredHosts.includes(location.hostname))
            return;
        document.cookie = `${scopeCookie}=${encodeURIComponent(scopeValue)}; Path=/; SameSite=Lax`;
        document.cookie = `${phaseCookie}=${encodeURIComponent(id)}; Path=/; SameSite=Lax`;
        if (globalThis.isSecureContext) {
            document.cookie = `${scopeSiteCookie}=${encodeURIComponent(scopeValue)}; Path=/; SameSite=None; Secure`;
            document.cookie = `${phaseSiteCookie}=${encodeURIComponent(id)}; Path=/; SameSite=None; Secure`;
        }
    }
    catch {
        // Sandboxed/cross-origin frames may not expose localStorage.
    }
}
/**
 * The attempt a new document belongs to, for the app's server: its cookies,
 * and the header its fetch sends to its own origin.
 */
function announceAttempt({ attemptId, scopeHeader, scopeValue, scopeCookie, scopeSiteCookie, siteCopyHosts = [] }) {
    const coverageGlobal = globalThis;
    coverageGlobal.__SUPERCOV_ATTEMPT__ = { attemptId, scopeValue };
    coverageGlobal.__SUPERCOV_MCDC_TEST_ID__ = attemptId;
    try {
        // Where each action gives the host only the site copy, a Lax copy
        // written here would outlive this attempt: the next test's first
        // navigation carried it, and the server, which prefers it, took the
        // earlier attempt for the request.
        if (!(globalThis.isSecureContext && siteCopyHosts.includes(location.hostname)))
            document.cookie = `${scopeCookie}=${encodeURIComponent(scopeValue)}; Path=/; SameSite=Lax`;
        // And for this document's frames on another of the app's
        // hosts, where crossing sites is allowed.
        if (globalThis.isSecureContext)
            document.cookie = `${scopeSiteCookie}=${encodeURIComponent(scopeValue)}; Path=/; SameSite=None; Secure`;
        if (!coverageGlobal.__SUPERCOV_BROWSER_FETCH_PATCHED__) {
            const originalFetch = globalThis.fetch?.bind(globalThis);
            if (originalFetch) {
                coverageGlobal.__SUPERCOV_BROWSER_FETCH_PATCHED__ = true;
                globalThis.fetch = ((input, init) => {
                    // Only the page's own origin hears the scope. A
                    // header on a request to another origin makes the
                    // browser ask that origin first, and one that
                    // allows only the headers it uses refuses: the
                    // page's fetch failed under measurement alone.
                    try {
                        const target = new URL(input instanceof Request ? input.url : String(input), location.href);
                        if (target.origin !== location.origin)
                            return originalFetch(input, init);
                    }
                    catch {
                        return originalFetch(input, init);
                    }
                    const headers = new Headers(init?.headers ??
                        (input instanceof Request ? input.headers : undefined));
                    headers.set(scopeHeader, coverageGlobal.__SUPERCOV_ATTEMPT__?.scopeValue ?? scopeValue);
                    const phase = coverageGlobal.__SUPERCOV_PHASE_ID__;
                    if (phase)
                        headers.set("x-supercov-phase", phase);
                    return originalFetch(input, { ...init, headers });
                });
            }
        }
    }
    catch {
        // Browser instrumentation must not change application behavior.
    }
}
// While timing: how many tests' scripts each context has run (a context
// that outlives its test is registered by every later test).
const contextScriptCopies = new WeakMap();
/**
 * Whether a host takes a cookie that crosses sites: it must be Secure, which
 * needs https or a local host.
 */
function siteCopyAccepted(host) {
    return host.protocol === "https:" || ["localhost", "127.0.0.1"].includes(host.hostname);
}
/** Whether a context's browser is Chromium; false when it cannot be told. */
function isChromium(context) {
    try {
        return context.browser?.()?.browserType?.().name?.() === "chromium";
    }
    catch {
        return false;
    }
}
// The disposable of the script each context's newest registration added.
const contextInitScripts = new WeakMap();
const LEAVING_BINDING = "__supercovLeaving";
/** Scripts as one, each part run on its own as separate scripts were. */
function separately(parts) {
    return parts.map((part) => `try {\n${part}\n} catch (error) {}`).join("\n");
}
/** A document that leaves hands its evidence to the test that has its page. */
function takeLeavingEvidence(source, payload) {
    const controller = source?.page ? controllerOwning(source.page) : undefined;
    if (!controller || controller.runtimeSnapshots)
        return;
    try {
        timingCount("transfer.leavingBytes", typeof payload === "string" ? payload.length : 0);
        controller.leftSnapshots.push(expandSnapshot(JSON.parse(payload)));
    }
    catch {
        // Not evidence.
    }
}
/**
 * What a context's documents run whichever test has them -- the runtime, and
 * the binding through which a leaving document hands its evidence over (the
 * next one reads what it stored only on the same origin) -- sent once, when
 * the context is made: Playwright opens the test's page meanwhile, and the
 * test's setup waits only for its own script and cookies. A context that
 * outlives its test keeps the one binding: the test that has the page now
 * takes what it hands over.
 */
const preparedContexts = new WeakMap();
function prepareContext(context) {
    let prepared = preparedContexts.get(context);
    if (!prepared) {
        const parts = [];
        // A Rust crate compiled to wasm the run measures: pages remember
        // their wasm instances, so each test's work can be taken from them.
        if (process.env.SUPERCOV_WASM_REGIONS === "1")
            parts.push("globalThis.__SUPERCOV_WASM_REGIONS__ = true;");
        // A strong pass over such a crate: pages hand each wasm instance the
        // attempt's mutant, by its file in the crate's Cargo workspace.
        if (process.env.SUPERCOV_WASM_STRONG)
            parts.push(`Object.defineProperty(globalThis, "__SUPERCOV_WASM_STRONG__", { value: ${JSON.stringify(JSON.parse(process.env.SUPERCOV_WASM_STRONG))}, writable: true, configurable: true });`);
        parts.push(browserRuntimePrelude);
        prepared = Promise.resolve(internally(context, () => Promise.all([
            context.addInitScript({ content: separately(parts) }).catch(() => undefined),
            context.exposeBinding(LEAVING_BINDING, takeLeavingEvidence).catch(() => undefined),
        ]))).catch(() => undefined);
        preparedContexts.set(context, prepared);
    }
    return prepared;
}
/**
 * A page's or worker's evidence. It holds an event for every hit of every
 * phase, tens of thousands of objects on a large frontend, and Playwright
 * returns an object value by value: reading it took half a second a page at
 * the end of every test (20,000 events: 470 ms, against 34 ms as one JSON
 * string), and doubled a 76-test suite's time.
 */
function readSnapshot(target) {
    return target
        .evaluate(() => {
        const getSnapshot = globalThis.__SUPERCOV_COVERAGE_SNAPSHOT__;
        const columns = globalThis.__SUPERCOV_COLUMNS_SNAPSHOT__;
        const compact = globalThis.__SUPERCOV_COMPACT_SNAPSHOT__;
        if (!getSnapshot)
            return undefined;
        // A runtime that keeps its events as columns gives them as such: the
        // snapshot the evidence stores (columnarEvents). An older copy in
        // the page gives its events compactly.
        if (typeof columns === "function")
            return columns();
        return typeof compact === "function" ? compact(getSnapshot()) : JSON.stringify(getSnapshot());
    })
        .then((text) => {
        if (typeof text !== "string")
            return undefined;
        // Phase timing counts the bytes each read carried, as its "ms".
        timingCount("transfer.snapshotBytes", text.length);
        const parsed = JSON.parse(text);
        const snapshot = expandSnapshot(parsed);
        // The page wrote it with JSON.stringify, as the record will: kept,
        // the record takes the text as it came instead of writing it again.
        if (snapshot === parsed && snapshot && typeof snapshot === "object")
            keepSnapshotText(snapshot, text);
        return snapshot;
    });
}
let activeController;
let bridgedAssertionDepth = 0;
const controllers = new Map();
// Browsers and contexts the process created without any fixture the collector
// wraps. Test harnesses routinely launch their own browser in a worker-scoped
// fixture (`chromium.launchPersistentContext` for a shared profile,
// `chromium.launch`/`connect` plus `browser.newContext()` per test) and
// override `page` on top; those objects never pass through the `browser`/`page`
// fixtures, and imports made from inside node_modules are never redirected to
// this shim, so wrapping exports would not see them either. Every page they
// opened ran unmeasured. The Playwright classes are patched below so such
// launches are recorded here, and each test's controller adopts what is live.
const trackedBrowsers = new Set();
const trackedContexts = new Set();
// Creation-time headers for contexts launched through patched Playwright
// methods. Capturing an explicit empty object matters: it proves replacing
// the headers later is safe, unlike a context discovered only by enumeration.
const trackedContextConfiguredHeaders = new WeakMap();
const patchedPrototypes = new WeakSet();
function trackBrowser(browser) {
    if (!browser || typeof browser !== "object" || trackedBrowsers.has(browser))
        return;
    trackedBrowsers.add(browser);
    browser.once?.("disconnected", () => trackedBrowsers.delete(browser));
    patchBrowserPrototype(browser);
}
function trackContext(context, configuredHeaders) {
    if (!context || typeof context !== "object")
        return;
    if (configuredHeaders !== undefined)
        trackedContextConfiguredHeaders.set(context, configuredHeaders);
    if (trackedContexts.has(context))
        return;
    trackedContexts.add(context);
    context.once?.("close", () => trackedContexts.delete(context));
    patchContextPrototype(context);
    void prepareContext(context);
}
function liveTrackedContexts() {
    const contexts = new Set(trackedContexts);
    for (const browser of trackedBrowsers) {
        try {
            for (const context of browser.contexts())
                contexts.add(context);
        }
        catch {
            // A browser that disconnected between the event and this sweep.
        }
    }
    return contexts;
}
/** The controller that registered `page`, whichever test it belongs to. */
function controllerOwning(page) {
    page = unwrapped(page);
    if (activeController?.pages.has(page))
        return activeController;
    for (const controller of controllers.values())
        if (controller.pages.has(page))
            return controller;
    return undefined;
}
function patchOnce(target, method, replace) {
    const prototype = target && Object.getPrototypeOf(target);
    if (!prototype || typeof prototype[method] !== "function")
        return;
    const marker = `__SUPERCOV_PATCHED_${method}__`;
    if (prototype[marker])
        return;
    Object.defineProperty(prototype, marker, { value: true });
    prototype[method] = replace(prototype[method]);
}
/** Record every context a directly launched or connected browser creates. */
function patchBrowserPrototype(browser) {
    const prototype = Object.getPrototypeOf(browser);
    if (!prototype || patchedPrototypes.has(prototype))
        return;
    patchedPrototypes.add(prototype);
    patchOnce(browser, "newContext", (original) => async function (...args) {
        const context = await original.apply(this, args);
        const configuredHeaders = args[0]?.extraHTTPHeaders ?? {};
        trackContext(context, configuredHeaders);
        const controller = activeController;
        if (controller && !controller.contexts.has(context))
            await controller.registerContext(context).catch(() => undefined);
        return context;
    });
}
/**
 * Read a page's evidence before the suite closes it. A `page` fixture defined
 * downstream of this shim tears down before the collector's own fixture, and
 * a customer context opened mid-test is usually closed in a `finally`; either
 * way the page is gone by the time the test's snapshots are collected.
 */
/** The cookies Supercov gives a context to carry the test's scope. */
const OWN_COOKIES = new Set([COVERAGE_SCOPE_COOKIE, COVERAGE_PHASE_COOKIE, COVERAGE_DOCUMENT_PHASE_COOKIE, COVERAGE_SCOPE_SITE_COOKIE, COVERAGE_PHASE_SITE_COOKIE, COVERAGE_DOCUMENT_PHASE_SITE_COOKIE]);
const suiteCookies = (cookies) => (Array.isArray(cookies) ? cookies.filter((cookie) => !OWN_COOKIES.has(cookie?.name)) : cookies);
function patchContextPrototype(context) {
    // A test reads and saves the cookies it and its app set, never
    // Supercov's: an assertion on `cookies()` failed only under measurement,
    // and `storageState({ path })` wrote the scope into the suite's saved
    // login. A `clearCookies()` takes the scope too, and the test's next
    // action puts it back, as every action does.
    patchOnce(context, "cookies", (original) => async function (...args) {
        return suiteCookies(await original.apply(this, args));
    });
    patchOnce(context, "storageState", (original) => async function (options, ...rest) {
        const { path, ...others } = options && typeof options === "object" ? options : {};
        const state = await original.call(this, others, ...rest);
        const own = state && typeof state === "object" ? { ...state, cookies: suiteCookies(state.cookies) } : state;
        if (path) {
            // As Playwright writes it.
            mkdirSync(dirname(resolve(path)), { recursive: true });
            writeFileSync(path, JSON.stringify(own, undefined, 2));
        }
        return own;
    });
    patchOnce(context, "close", (original) => async function (...args) {
        for (const page of this.pages()) {
            await controllerOwning(page)?.snapshotBeforeClose(page).catch(() => undefined);
        }
        return original.apply(this, args);
    });
    for (const page of context.pages())
        patchPagePrototype(page);
    // A worker-scoped context is adopted afresh by each test. Keep one
    // listener for it, reinstalling it if the suite removed its listeners.
    if (!context.listeners?.("page").includes(patchPagePrototype))
        context.on?.("page", patchPagePrototype);
}
function patchPagePrototype(page) {
    patchOnce(page, "close", (original) => async function (...args) {
        await controllerOwning(this)?.snapshotBeforeClose(this).catch(() => undefined);
        return original.apply(this, args);
    });
}
/**
 * Patch the browser types' launch and connect paths on their shared prototype
 * so every browser or context the process creates is tracked, whichever module
 * path imported them. When a test is running its controller registers the new
 * object at once; otherwise the next controller adopts it.
 */
function installBrowserLaunchTracking() {
    const browserType = standardPlaywright.chromium ?? standardPlaywright.firefox ?? standardPlaywright.webkit;
    if (!browserType)
        return;
    for (const method of ["launch", "connect", "connectOverCDP"]) {
        patchOnce(browserType, method, (original) => async function (...args) {
            const browser = await original.apply(this, args);
            trackBrowser(browser);
            return browser;
        });
    }
    patchOnce(browserType, "launchPersistentContext", (original) => async function (...args) {
        const context = await original.apply(this, args);
        const configuredHeaders = args[1]?.extraHTTPHeaders ?? {};
        trackContext(context, configuredHeaders);
        const controller = activeController;
        if (controller)
            await controller.registerContext(context).catch(() => undefined);
        return context;
    });
}
installBrowserLaunchTracking();
const directRuntime = () => globalThis.__SUPERCOV_DIRECT_RUNTIME__ ?? coverageRuntime;
globalThis.__SUPERCOV_ASSERTION_PHASE_BRIDGE__ = (operation, source, callback) => {
    const controller = activeController;
    const runtime = directRuntime();
    if (!controller || !runtime)
        return { handled: false };
    const phase = controller.beginBridgedAssertion(operation, source);
    bridgedAssertionDepth += 1;
    try {
        const value = runtime.withCoverageCarrier({ version: 1, scope: controller.scope, phaseId: phase.id }, callback);
        bridgedAssertionDepth -= 1;
        if (value &&
            typeof value.then === "function")
            return {
                handled: true,
                value: Promise.resolve(value).then((resolved) => {
                    controller.finish(phase);
                    return resolved;
                }, (error) => {
                    controller.finish(phase, error);
                    throw error;
                }),
            };
        controller.finish(phase);
        return { handled: true, value };
    }
    catch (error) {
        bridgedAssertionDepth -= 1;
        controller.finish(phase, error);
        throw error;
    }
};
// The same bridge for an assertion that runs in place: the runtime enters the
// carrier and calls release when the call returns, finish when it settles.
globalThis.__SUPERCOV_ASSERTION_PHASE_OPENER__ = (operation, source) => {
    const controller = activeController;
    if (!controller || !directRuntime())
        return undefined;
    const phase = controller.beginBridgedAssertion(operation, source);
    bridgedAssertionDepth += 1;
    let held = true;
    const release = () => {
        if (held) {
            held = false;
            bridgedAssertionDepth -= 1;
        }
    };
    return {
        carrier: { version: 1, scope: controller.scope, phaseId: phase.id },
        release,
        finish: (error) => {
            release();
            controller.finish(phase, error);
        },
    };
};
function activeCoverageHeaders() {
    const controller = activeController;
    if (!controller)
        return undefined;
    const phaseId = controller.requestPhaseId();
    return {
        [COVERAGE_SCOPE_HEADER]: encodeCoverageScope(controller.scope),
        ...(phaseId ? { [COVERAGE_PHASE_HEADER]: phaseId } : {}),
    };
}
function mergeRequestHeaders(existing, coverage) {
    if (existing instanceof Headers) {
        return { ...Object.fromEntries(existing.entries()), ...coverage };
    }
    if (Array.isArray(existing)) {
        const normalized = {};
        for (let index = 0; index + 1 < existing.length; index += 2) {
            normalized[String(existing[index])] = existing[index + 1];
        }
        return { ...normalized, ...coverage };
    }
    return {
        ...(existing && typeof existing === "object" ? existing : {}),
        ...coverage,
    };
}
function scopedNodeRequestArguments(args) {
    const coverage = activeCoverageHeaders();
    if (!coverage || args.length === 0)
        return args;
    const scoped = [...args];
    const first = scoped[0];
    const startsWithUrl = typeof first === "string" || first instanceof URL;
    const candidate = startsWithUrl ? scoped[1] : first;
    const hasOptions = candidate !== null &&
        typeof candidate === "object" &&
        !(candidate instanceof URL);
    if (hasOptions) {
        const index = startsWithUrl ? 1 : 0;
        const options = candidate;
        scoped[index] = {
            ...options,
            headers: mergeRequestHeaders(options.headers, coverage),
        };
    }
    else if (startsWithUrl) {
        scoped.splice(1, 0, { headers: coverage });
    }
    return scoped;
}
function installNodeRequestScopePropagation() {
    const originalHttpRequest = http.request;
    const originalHttpGet = http.get;
    const originalHttpsRequest = https.request;
    const originalHttpsGet = https.get;
    http.request = ((...args) => Reflect.apply(originalHttpRequest, http, scopedNodeRequestArguments(args)));
    http.get = ((...args) => Reflect.apply(originalHttpGet, http, scopedNodeRequestArguments(args)));
    https.request = ((...args) => Reflect.apply(originalHttpsRequest, https, scopedNodeRequestArguments(args)));
    https.get = ((...args) => Reflect.apply(originalHttpsGet, https, scopedNodeRequestArguments(args)));
    // Existing ESM named imports such as `import { request } from "node:http"`
    // must observe the patched CommonJS-compatible builtin exports too.
    syncBuiltinESMExports();
    if (typeof globalThis.fetch === "function") {
        const originalFetch = globalThis.fetch.bind(globalThis);
        globalThis.fetch = ((input, init) => {
            const coverage = activeCoverageHeaders();
            if (!coverage)
                return originalFetch(input, init);
            const headers = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined));
            for (const [name, value] of Object.entries(coverage))
                headers.set(name, value);
            return originalFetch(input, { ...init, headers });
        });
    }
}
installNodeRequestScopePropagation();
function scopedChildOptions(args, optionIndex) {
    const controller = activeController;
    if (!controller)
        return args;
    const scoped = [...args];
    const existing = scoped[optionIndex] && typeof scoped[optionIndex] === "object"
        ? scoped[optionIndex]
        : {};
    const options = {
        ...existing,
        // An env the caller passed is the child's whole environment; only
        // Supercov's own variables join it. Without one, it inherits ours.
        env: {
            ...(existing.env ?? process.env),
            SUPERCOV_RUN_ID: controller.scope.runId,
            [COVERAGE_CARRIER_ENV]: encodeCoverageCarrier({
                version: 1,
                scope: controller.scope,
                ...(controller.requestPhaseId()
                    ? { phaseId: controller.requestPhaseId() }
                    : {}),
            }),
        },
    };
    if (typeof scoped[optionIndex] === "function")
        scoped.splice(optionIndex, 0, options);
    else
        scoped[optionIndex] = options;
    return scoped;
}
// spawn, fork and execFile take (file, args?, options?, callback?): options
// follow an argument list, or an explicit null or undefined in its place.
function childOptionIndex(method, args) {
    if (method === "spawn" ||
        method === "spawnSync" ||
        method === "fork" ||
        method === "execFile" ||
        method === "execFileSync")
        return Array.isArray(args[1]) || (args[1] == null && args.length > 2) ? 2 : 1;
    return 1;
}
// util.promisify(exec) and util.promisify(execFile) resolve { stdout, stderr }
// through a function Node keeps on the original, and that function calls the
// original. A wrapper carries its own, which calls the wrapper, or a promisified
// call resolves the bare stdout string and skips the wrapper.
const promisifyCustom = Symbol.for("nodejs.util.promisify.custom");
function keepPromisifiedShape(original, wrapper) {
    if (typeof original[promisifyCustom] !== "function")
        return wrapper;
    Object.defineProperty(wrapper, promisifyCustom, {
        configurable: true,
        value: (...args) => {
            let settle;
            let reject;
            const promise = new Promise((ok, fail) => {
                settle = ok;
                reject = fail;
            });
            promise.child = wrapper(...args, (error, stdout, stderr) => {
                if (error !== null) {
                    error.stdout = stdout;
                    error.stderr = stderr;
                    reject(error);
                }
                else
                    settle({ stdout, stderr });
            });
            return promise;
        },
    });
    return wrapper;
}
function installChildProcessScopePropagation() {
    for (const method of [
        "exec",
        "execFile",
        "execFileSync",
        "execSync",
        "fork",
        "spawn",
        "spawnSync",
    ]) {
        const original = childProcess[method];
        childProcess[method] = keepPromisifiedShape(original, function (...args) {
            return Reflect.apply(original, childProcess, scopedChildOptions(args, childOptionIndex(method, args)));
        });
    }
    syncBuiltinESMExports();
}
installChildProcessScopePropagation();
// expect's own matchers that settle in the call, whatever they are given, on
// a value that is no Playwright object: none of them can wait for the page.
// Under `expect.poll`, `.resolves` or `.rejects` the same names wait.
const SETTLED_MATCHERS = new Set([
    "toBe",
    "toBeCloseTo",
    "toBeDefined",
    "toBeFalsy",
    "toBeGreaterThan",
    "toBeGreaterThanOrEqual",
    "toBeInstanceOf",
    "toBeLessThan",
    "toBeLessThanOrEqual",
    "toBeNaN",
    "toBeNull",
    "toBeTruthy",
    "toBeUndefined",
    "toContain",
    "toContainEqual",
    "toEqual",
    "toHaveLength",
    "toHaveProperty",
    "toMatch",
    "toMatchObject",
    "toStrictEqual",
]);
const PLAYWRIGHT_VALUE_TYPES = new Set(["APIResponse", "ElementHandle", "Frame", "FrameLocator", "JSHandle", "Locator", "Page"]);
function isPlaywrightValue(value) {
    if (!value || (typeof value !== "object" && typeof value !== "function"))
        return false;
    try {
        return "_guid" in value || "_frame" in value || "_selector" in value ||
            PLAYWRIGHT_VALUE_TYPES.has(value.constructor?.name);
    }
    catch {
        return true;
    }
}
/**
 * The matchers of an `expect`. `retries` is what an `expect.poll` or a
 * `toPass` retries under: whether it polls, and the timeout its `expect` was
 * given (`expect.poll(fn, { timeout })`, `expect.configure({ timeout })`).
 */
function wrapMatchers(matchers, path = "expect", settles = false, retries = { polls: false, timeout: undefined }) {
    return new Proxy(matchers, {
        get(target, property) {
            // Matcher objects and built-ins can expose getters whose internal slots
            // require the original receiver (for example RegExp.prototype.dotAll).
            // Passing this proxy as the receiver changes observable behaviour.
            const value = Reflect.get(target, property, target);
            const name = String(property);
            if (value &&
                typeof value === "object" &&
                (name === "not" || name === "resolves" || name === "rejects"))
                return wrapMatchers(value, `${path}.${name}`, settles && name === "not", retries);
            if (typeof value !== "function")
                return value;
            return (...args) => {
                const controller = activeController;
                // Where the test called the matcher: the calls it makes of
                // Playwright's objects are named by it.
                if (controller?.waitTimeouts)
                    controller.matcherSite = testSite();
                const settled = settles && SETTLED_MATCHERS.has(name);
                const phase = bridgedAssertionDepth === 0
                    ? controller?.beginAssertion(`${path}.${name}`, undefined, !settled)
                    : undefined;
                // Inside an instrumented assertion, a matcher that can wait
                // takes the assertion's phase to the browser before it starts.
                if (bridgedAssertionDepth > 0 && !settled)
                    controller?.promotePendingAssertion();
                try {
                    const result = Reflect.apply(value, target, args);
                    // A poll, or `toPass`, retries until its own timeout,
                    // whatever the calls in it wait on.
                    if (retries.polls || name === "toPass")
                        controller?.keepRetries(`${path}.${name}`, retries.polls ? retries.timeout : args[0]?.timeout ?? retries.timeout, retries.polls, result);
                    if (result instanceof Promise) {
                        return result.then((resolved) => {
                            if (phase && controller)
                                controller.finish(phase);
                            return resolved;
                        }, (error) => {
                            if (phase && controller)
                                controller.finish(phase, error);
                            throw coverageRuntime.cleanInstrumentationStack(error);
                        });
                    }
                    if (phase && controller)
                        controller.finish(phase);
                    return result;
                }
                catch (error) {
                    if (phase && controller)
                        controller.finish(phase, error);
                    throw coverageRuntime.cleanInstrumentationStack(error);
                }
            };
        },
    });
}
function wrapExpectCallable(callable, polls = false, timeout = undefined) {
    return new Proxy(callable, {
        apply(target, thisArg, argumentsList) {
            const result = Reflect.apply(target, thisArg, argumentsList);
            // `expect.configure(options)`: an `expect` under its timeout.
            if (typeof result === "function")
                return wrapExpectCallable(result, polls, argumentsList[0]?.timeout ?? timeout);
            if (result && typeof result === "object")
                return wrapMatchers(result, "expect", !polls && !isPlaywrightValue(argumentsList[0]), { polls, timeout: polls ? argumentsList[1]?.timeout ?? timeout : timeout });
            return result;
        },
        get(target, property, receiver) {
            const value = Reflect.get(target, property, receiver);
            if (typeof value !== "function")
                return value;
            return wrapExpectCallable(value.bind(target), polls || property === "poll", timeout);
        },
    });
}
export const expect = wrapExpectCallable(baseExpect);
function currentRunId() {
    return (process.env["SUPERCOV_RUN_ID"] ??
        (GENERATED_RUN_ID.startsWith("__") ? "unscoped" : GENERATED_RUN_ID));
}
function executionScope(testInfo) {
    const runId = currentRunId();
    const workerId = `pid-${process.pid}-${processInstanceToken}-worker-${testInfo.workerIndex}`;
    const testKey = createHash("sha256")
        .update(testInfo.testId)
        .digest("hex")
        .slice(0, 24);
    const attemptId = createHash("sha256")
        .update(`${runId}\0${workerId}\0${testInfo.testId}\0${testInfo.retry}`)
        .digest("hex")
        .slice(0, 24);
    return {
        version: 1,
        runId,
        workerId,
        testId: testInfo.testId,
        testKey,
        retry: testInfo.retry,
        attemptId,
        // A strong pass's attempt names its mutant; the scope carries it to
        // the app's server with every request.
        ...(strongMutants.has(testInfo) ? { mutant: strongMutants.get(testInfo) } : {}),
    };
}
// Each strong attempt's mutant (`file#index`, `-` for none), by its TestInfo.
const strongMutants = new WeakMap();
function phaseSourceLine(source) {
    return source?.replace(/:\d+$/, "");
}
/**
 * Playwright's redirected `expect` is the preferred assertion boundary, but
 * its transform loader can bypass Node's resolve hook for project-owned
 * fixture modules. The ahead-of-run frontend therefore keeps a lexical
 * fallback. If both paths observe the same assertion, retain the richer
 * Playwright phase (including action causality) exactly once.
 */
function mergeCollectedPhases(controllerPhases, fallbackPhases) {
    const observed = new Map();
    for (const phase of controllerPhases) {
        if (phase.kind !== "assertion")
            continue;
        const key = `${phase.operation}\0${phaseSourceLine(phase.source) ?? ""}`;
        observed.set(key, (observed.get(key) ?? 0) + 1);
    }
    const remaining = fallbackPhases.filter((phase) => {
        if (phase.kind !== "assertion")
            return true;
        const key = `${phase.operation}\0${phaseSourceLine(phase.source) ?? ""}`;
        const count = observed.get(key) ?? 0;
        if (count === 0)
            return true;
        observed.set(key, count - 1);
        return false;
    });
    return [...controllerPhases, ...remaining];
}
/**
 * Pool runners may cycle-restore a VM immediately after Playwright exits,
 * which can discard or overwrite the normal artifact copy. Each record is
 * written to one uniquely named, one-shot evidence file in the runner's shared
 * directory as well. No test streams into this path.
 */
/**
 * A snapshot's events as columns.
 * A page records each hit once per test as an event of five fields, and its
 * thousands of them were most of a test's record. The engine decodes the
 * columns into exactly these events, in this order.
 */
function appendEvidenceLine(serialized) {
    const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"] ??
        (GENERATED_EVIDENCE_DIRECTORY.startsWith("__")
            ? undefined
            : GENERATED_EVIDENCE_DIRECTORY);
    if (!evidenceDirectory)
        return;
    const resolvedDirectory = resolve(process.cwd(), evidenceDirectory);
    const append = process.env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1"
        ? appendJsonLineDurableSync
        : appendJsonLineSync;
    append(resolve(resolvedDirectory, `playwright-worker-${evidenceWriterIdentity()}-${process.pid}.mcdc.jsonl`), serialized);
}
const instrumentedFixtures = {
    page: async ({ page }, use, testInfo) => {
        const scope = executionScope(testInfo);
        const controller = controllers.get(scope.attemptId);
        if (!controller)
            throw new Error(`Supercov's automatic Playwright collector was not initialized for ${scope.attemptId}`);
        await timed("fixture.pageSetup", () => controller.registerPage(page));
        try {
            await use(controller.wrap(page));
        }
        finally {
            // This fixture still owns a live page. The automatic test fixture tears
            // down after page dependencies and therefore cannot reliably evaluate
            // frames on every Playwright version.
            await timed("fixture.pageTeardown", () => controller.collectRuntimeSnapshots());
        }
    },
    browser: [
        async ({ browser }, use) => {
            await use(new Proxy(browser, {
                get(target, property, receiver) {
                    const controller = activeController;
                    return controller
                        ? Reflect.get(controller.wrap(target), property, receiver)
                        : Reflect.get(target, property, receiver);
                },
            }));
        },
        { scope: "worker" },
    ],
    request: async ({ request }, use) => {
        await use(new Proxy(request, {
            get(target, property, receiver) {
                const controller = activeController;
                return controller
                    ? Reflect.get(controller.wrap(target), property, receiver)
                    : Reflect.get(target, property, receiver);
            },
        }));
    },
    mcdcAutoCollect: [
        async ({}, use, testInfo) => {
            // A strong pass: what this repetition runs, or a skip.
            const strong = await strongClaim(testInfo);
            if (strong === null)
                testInfo.skip(true, "Supercov strong mutation: nothing for this repetition");
            if (strong)
                strongMutants.set(testInfo, strong.mutant);
            const scope = executionScope(testInfo);
            const configuredHeaders = Object.fromEntries(Object.entries(testInfo.project.use.extraHTTPHeaders ?? {}).map(([name, value]) => [name, String(value)]));
            const setupStarted = performance.now();
            const controller = new CoveragePhaseController(scope, configuredHeaders, testInfo.project.use.baseURL);
            if (strong?.kind === "mutant")
                controller.watchWaits({
                    action: testInfo.project.use.actionTimeout ?? 0,
                    navigation: testInfo.project.use.navigationTimeout ?? 0,
                    expect: testInfo.project.expect?.timeout ?? 5_000,
                    toPass: testInfo.project.expect?.toPass?.timeout ?? 0,
                });
            controllers.set(scope.attemptId, controller);
            activeController = controller;
            directRuntime()?.activateCoverageScope(scope);
            // The pages the test starts with, whose evidence is taken while
            // their contexts are registered.
            const startingPages = [...liveTrackedContexts()].flatMap((context) => {
                try {
                    return context.pages();
                }
                catch {
                    return [];
                }
            });
            const [, carried] = await Promise.all([
                timed("fixture.adopt", () => controller.adoptTrackedContexts().catch(() => undefined)),
                timed("fixture.carried", () => controller.takeCarriedEvidence(startingPages).catch(() => undefined)),
            ]);
            if (carried) {
                appendEvidenceLine(`${JSON.stringify({
                    testId: `__supercov_background__:playwright:${scope.attemptId}`,
                    test: "Playwright work between tests",
                    status: "unknown",
                    provenance: { runner: "background", kind: "background", source: "explicit" },
                    role: "background",
                    browser: [columnarEvents(carried)],
                })}\n`);
            }
            const serverOutput = serverEvidencePath(scope);
            mkdirSync(serverEvidenceDirectory(scope), { recursive: true });
            rmSync(serverOutput, { force: true });
            // The attempt's first and last moment: a server's work that names
            // no test is credited by time to the one test running then, and a
            // test is running for all of this, not only during its actions.
            const startedAtMs = Date.now();
            timingCount("fixture.testSetup", performance.now() - setupStarted);
            // A mutant that ran in this worker's own process may have left
            // state in it: the next test gets a new worker.
            let restartWorker = false;
            // A mutant attempt that stalls ends there, a timeout.
            const stall = watchStall(testInfo, strong, (limitAt, testTimeoutAt) => controller.stall(limitAt, testTimeoutAt), (limitAt) => controller.pageWork(limitAt), (limitAt, restore) => controller.extendPast(limitAt, restore));
            try {
                await use();
            }
            finally {
                stall?.stop();
                const teardownStarted = performance.now();
                const endedAtMs = Date.now();
                try {
                    const browser = await controller.collectRuntimeSnapshots();
                    // Emit an artifact even when this test touched no application source.
                    // A complete test-to-coverage matrix must also identify tests that are
                    // removable without changing coverage.
                    const testFile = relative(process.cwd(), testInfo.file)
                        .split(sep)
                        .join("/");
                    const payload = {
                        testId: testInfo.testId,
                        scope,
                        test: testInfo.titlePath.join(" > "),
                        testFile,
                        title: testInfo.title,
                        retry: testInfo.retry,
                        status: testInfo.status ?? "unknown",
                        expectedStatus: testInfo.expectedStatus,
                        provenance: inferTestProvenance({
                            runner: "playwright",
                            file: testFile,
                            project: testInfo.project.name,
                            explicitKind: process.env["SUPERCOV_TEST_KIND"],
                            tags: testTags(testInfo.tags, testInfo.titlePath),
                        }),
                        phases: mergeCollectedPhases(controller.phases, directRuntime()?.takeNodeAssertionPhases(scope) ?? []),
                        ...(controller.workerEvidenceMissing ? { attribution: "partial" } : {}),
                        browser: browser.map(columnarEvents),
                        span: [startedAtMs, endedAtMs],
                    };
                    appendEvidenceLine(`${recordLine(payload)}\n`);
                }
                finally {
                    strongFinish(testInfo, strong, { attemptId: scope.attemptId, pageTimeout: controller.mutantRanAway === true, ...stallDetails(stall) });
                    const ranHere = ranInWorker(strong, scope.attemptId);
                    restartWorker = ranHere && testInfo.status === "passed";
                    if (keepsWorker(strong, ranHere, testInfo.status))
                        testInfo.expectedStatus = testInfo.status;
                    await timed("controller.dispose", () => controller.dispose());
                    timingCount("fixture.testTeardown", performance.now() - teardownStarted);
                    timingReport(testInfo.title);
                    directRuntime()?.activateCoverageScope();
                    if (activeController === controller)
                        activeController = undefined;
                    controllers.delete(scope.attemptId);
                }
            }
            if (restartWorker)
                throw new Error("Supercov strong mutation: the mutant ran in this worker's process, so the next test runs in a new worker");
        },
        { auto: true },
    ],
};
// A strong pass declares each test it needs as many times as it may run it
// (playwrightStrong.mjs): on Playwright's test type, before the test object
// every spec uses is made.
installCopies(base);
const instrumentedTest = base.extend(instrumentedFixtures);
export const test = instrumentedTest;
// `export *` passes no default on, and `import test from "@playwright/test"`
// is Playwright's own default export: such a spec found none and failed with
// `(0 , _test.default) is not a function`.
export default instrumentedTest;
/**
 * A Playwright `test` object: callable, and carrying the API a spec drives.
 * Facades export several -- one per fixture set -- and every one of them must
 * collect. Instrumenting only the discovered export left a real suite's
 * storefront fixture entirely unmeasured: its 20 tests ran with no controller,
 * so nothing they executed was ever read back.
 */
function isPlaywrightTest(value) {
    return typeof value === "function" &&
        typeof value.extend === "function" &&
        typeof value.describe === "function" &&
        typeof value.use === "function";
}
/**
 * Re-export one of the facade's values. A test object is extended with the
 * collector's fixtures; the overrides compose with the facade's own (`page`
 * receives the facade's page and wraps it), so a custom browser fixture keeps
 * working and is measured. Anything else passes through untouched.
 */
export function __supercovAdapterExport(value) {
    if (!isPlaywrightTest(value))
        return value;
    return value === base ? instrumentedTest : value.extend(instrumentedFixtures);
}
/*__SUPERCOV_ADAPTER_EXPORTS__*/
