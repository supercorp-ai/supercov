// Strong mutation for Playwright (docs/design/strong-mutation.md, browser
// tests against a server).
//
// One invocation of the command runs the whole plan. Every test some mutant
// needs is declared several times over as the spec loads (its copies, each
// in a describe of its own, `[supercov copy <k>]`), so that one worker runs
// them one after another with the browser it already has; a copy takes its
// work when it starts: the next mutant whose candidate it is, in a queue on
// disk that every worker and every invocation of the pass share. A mutant
// goes from candidate to candidate as copies take it, and stops at its first
// kill; nothing waits for a stage to end, and no worker restarts for a
// mutant, nor after one fails its test (`keepsWorker`; one that runs out of
// time, whose test may still be running, ends its worker). A test's first run
// in each invocation is a control, with no mutant: the pass's baseline the
// first time; and after a kill, the test's next run is one too, the check
// that it still passes without the mutant on the same server, which
// confirms the kill. A harness may start several
// invocations at once, each with a share of the tests; they share the pass's
// files and decide the same way.
//
// The order (docs/design/strong-mutation.md, "Which candidate first"): a
// mutant's candidates are ordered cheapest to a kill first (each test's time
// over how likely it is to kill: those whose own evidence infected it are
// taken as likelier), so a slow test comes last; a file's copies run in
// sweeps, the k-th copy of each of its tests in turn, cheapest test first;
// and a copy takes, of the mutants waiting for its test, the one with the
// fewest earlier candidates still to try, the one its test infected, and the
// one closest to a verdict, in that order. So a slow test runs a mutant once
// its cheaper candidates let it live, and a file's tests finish one mutant
// before the next rather than one test's mutants before the next test's.
//
// The attempt's mutant goes into its scope, which reaches the app's server
// with every request (header, cookies, child processes) and the page through
// an init script. A mutant the server must start with (its code ran in work
// no request named or waited for, or is a server module's top level, or ran
// for a request that named no test, or its switch is evaluated as a server
// module loads) is run alone afterwards, in an invocation of its own with
// SUPERCOV_ACTIVE_MUTANT set, which the engine starts for each `restart`
// record the judge writes (javascript_run.rs). So do a kill (or a timeout)
// that ran beside another mutant's attempt or whose control failed (one test
// at a time), and the mutants one invocation had no room for.
//
// An attempt with a mutant has a time limit: its test's baseline (the
// longest of its measured run and every control of this pass that passed) ×
// the pass's timeout factor (1.5, `--timeout-factor`) + 5 s, StrykerJS's
// limit, or the test's own timeout where that is shorter. Playwright's test
// timeout is set to it, so an action or an `expect` that waits for what the
// mutant broke ends there; an attempt that ran out of it is a `timeout`,
// confirmed as a kill is.
//
// Such an attempt ends sooner where it has stalled (`watchStall`): past every
// time a run of its test that passed took (its baseline × the factor + 1 s),
// waiting on a Playwright call that cannot end by its own timeout before the
// limit (a click with no timeout, an `expect` given 15 s), with its pages
// quiet (no request sent or answered for a second) and nothing left in them
// that could end the wait before the limit (`pendingBefore`): no timer,
// animation frame or ending animation due before it, no request unanswered,
// no open WebSocket, no worker. Nothing it waits on can make it fail before
// the limit, nothing the page has yet to do can make it pass, and no passing
// run took that long: the limit would end it as a `timeout` all the same,
// later. Where the page could still end the wait (it polls on a timer), the
// attempt runs to its limit: its verdict is whatever that run gives.
//
// This module holds what the config, the fixture (playwright.mjs) and the
// reporter (playwrightStrongReporter.mjs) share.
import { appendFileSync, existsSync, mkdirSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { basename, dirname, resolve, sep } from "node:path";
import { playwrightTestId, specFile } from "./provenance.cjs";

const TIMEOUT_FACTOR = 1.5;
const TIMEOUT_CONSTANT_MS = 5_000;
// Past its baseline × the factor + this, an attempt has outlasted every run
// of its test that passed: on a large app's suite, 5,831 attempts that passed
// took at most 0.5 s past their baseline.
const STALL_CONSTANT_MS = 1_000;
// How long an attempt's pages must have sent and answered no request.
const QUIET_MS = 1_000;
// How often a stalled attempt is looked for.
const STALL_POLL_MS = 100;
// How long after a wait's own timeout its failure takes to end the test.
const OWN_END_GRACE_MS = 1_000;
// How long a page has to say what it has yet to do; one that cannot answer is
// busy.
export const PAGE_ANSWER_MS = 1_000;
// How soon a stall the page could still end, with nothing due at a known
// time (a request unanswered, a socket open), is looked at again.
const DOUBT_RETRY_MS = 500;
// Playwright's calls that wait for a navigation, under its navigation timeout.
const NAVIGATIONS = new Set(["goto", "reload", "goBack", "goForward", "waitForURL", "waitForNavigation", "waitForLoadState"]);
// An API request's own timeout where nothing sets one (Playwright's default).
const REQUEST_TIMEOUT_MS = 30_000;
const DEFAULT_DURATION_MS = 1_000;
// How much likelier to kill a mutant a test is taken to be where its own
// evidence infected it than where it only reached it: what orders a mutant's
// candidates, with their times.
const INFECTED_LIKELIER = 4;
const POLL_MS = 50;
// Playwright makes every test case of every file it loads before the first
// test runs, in the runner: an invocation holds about this many copies, and
// the mutants past them run in a further invocation.
const COPIES_PER_INVOCATION = 20_000;
// A test whose control fails this often in one invocation is not run again
// there: its mutants wait for a later invocation.
const CONTROL_FAILURES = 2;
// The copies a test gets for a cold failure's retry: the control after it
// and the attempt again.
const COLD_RETRY_COPIES = 2;

/** What a page writes to its console when its mutant passed the hit limit. */
export const PAGE_TIMEOUT_MARKER = "SUPERCOV_MUTANT_TIMEOUT";

/** A copy's describe: `[supercov copy <k>]`, k from 1. */
const COPY_TITLE = /^\[supercov copy (\d+)\]$/;
// The most costly tests a status file names.
const COSTLY_SHOWN = 3;
export function copyTitle(copy) {
    return `[supercov copy ${copy}]`;
}

/**
 * How many test cases one invocation holds: `COPIES_PER_INVOCATION`, or
 * `SUPERCOV_PLAYWRIGHT_COPIES`.
 */
export function copiesPerInvocation() {
    const asked = Number(process.env["SUPERCOV_PLAYWRIGHT_COPIES"]);
    return Number.isInteger(asked) && asked > 0 ? asked : COPIES_PER_INVOCATION;
}

/** The pass this process belongs to, or `undefined` outside strong mode. */
export function strongPass() {
    const planPath = process.env["SUPERCOV_STRONG_PLAN"];
    const resultsPath = process.env["SUPERCOV_STRONG_RESULTS"];
    if (!planPath || !resultsPath)
        return undefined;
    const restart = process.env["SUPERCOV_STRONG_RESTART"] || undefined;
    const name = restart ? basename(restart).replace(/\.json$/, "") : "main";
    const shared = resolve(dirname(resultsPath), "playwright");
    return {
        planPath,
        resultsPath,
        restart,
        name,
        // What every invocation of every round shares: the baselines, the
        // verdicts given, each process's status.
        shared,
        round: resolve(shared, name),
    };
}

const keys = new Map();
export function key(text) {
    const said = String(text);
    let found = keys.get(said);
    if (found === undefined) {
        found = createHash("sha256").update(said).digest("hex").slice(0, 24);
        keys.set(said, found);
    }
    return found;
}

export function writeJson(path, value) {
    mkdirSync(dirname(path), { recursive: true });
    const draft = `${path}.${process.pid}.draft`;
    writeFileSync(draft, JSON.stringify(value));
    renameSync(draft, path);
}

export function readJson(path) {
    return JSON.parse(readFileSync(path, "utf8"));
}

function readJsonOr(path, fallback) {
    try {
        return readJson(path);
    }
    catch {
        return fallback;
    }
}

/** Each entry of a directory of the pass, or none. */
export function entries(directory) {
    try {
        return readdirSync(directory).sort();
    }
    catch {
        return [];
    }
}

/** Makes a directory that marks something done once: `false` where it was already made. */
export function mark(path) {
    try {
        mkdirSync(path);
        return true;
    }
    catch (error) {
        if (error?.code === "ENOENT") {
            mkdirSync(dirname(path), { recursive: true });
            return mark(path);
        }
        if (error?.code === "EEXIST")
            return false;
        throw error;
    }
}

/**
 * How long a test takes without a mutant: the longest of its measured run
 * and every control of it that passed in this pass, in any worker or round
 * (a test whose time varies is given its slowest), and a second at least.
 */
export function baselineMsOf(pass, original, test) {
    let longest = Math.max(DEFAULT_DURATION_MS, test.durationMs ?? 0);
    for (const name of entries(`${pass.shared}/durations/${key(original)}`))
        longest = Math.max(longest, Number(name.split("-")[1]) || 0);
    return longest;
}

/** A mutant attempt's time limit from its test's baseline: StrykerJS's `timeoutMS`. */
export function limitOf(baselineMs, factor) {
    return Math.ceil(baselineMs * factor + TIMEOUT_CONSTANT_MS);
}

/** What a timeout's reason says where the attempt ran to its limit past a stall its pages could have ended. */
export const CONFIRMED_AT_LIMIT = "it ran to its limit to confirm";

/** What a verdict says of an attempt that ran out of its time limit, or stalled before it. */
function limitReason(attempt) {
    const seconds = (ms) => `${(ms / 1000).toFixed(1)} s`;
    const waiting = attempt.waitingOn ? `, waiting on ${attempt.waitingOn}` : "";
    if (attempt.stalledAtMs !== undefined)
        return `stopped at ${seconds(attempt.stalledAtMs)} of its ${seconds(attempt.limitMs)} time limit, past every run of the test that passed (${attempt.timeoutFactor} × its ${seconds(attempt.baselineMs)} baseline + ${STALL_CONSTANT_MS / 1000} s), its pages quiet with nothing due before the limit${waiting}, which cannot end before the limit`;
    const why = attempt.limitMs < limitOf(attempt.baselineMs, attempt.timeoutFactor)
        ? "the test's own timeout"
        : `${attempt.timeoutFactor} × its ${seconds(attempt.baselineMs)} baseline + ${TIMEOUT_CONSTANT_MS / 1000} s`;
    // It stalled where its pages could still end the wait: the limit, not
    // the stall, decided it.
    const confirmed = attempt.doubtedAtMs !== undefined
        ? `; it stalled at ${seconds(attempt.doubtedAtMs)}, with ${attempt.doubtedBy} that could still end the wait, so ${CONFIRMED_AT_LIMIT}`
        : "";
    return `ran past its time limit of ${seconds(attempt.limitMs)} (${why})${waiting}${confirmed}`;
}

/**
 * When a Playwright call the test made ends by its own timeout, from when it
 * began: `Infinity` where it has none. `method` is the call, `args` what it
 * was given; `request` says it is an API request's; `timeouts` are the test's
 * defaults (`action`, `navigation`; 0 for none). An `expect` on a locator
 * reaches Playwright as `_expect`, with the timeout it runs under.
 */
export function ownDeadline({ method, args, startedAt, request, timeouts }) {
    const after = (ms) => (ms > 0 ? startedAt + ms : Infinity);
    if (method === "waitForTimeout")
        return startedAt + (Number(args[0]) || 0);
    const options = [...args].reverse().find((arg) => arg !== null && typeof arg === "object" && typeof arg.timeout === "number");
    if (options)
        return after(options.timeout);
    if (request)
        return after(timeouts.action > 0 ? Math.min(timeouts.action, REQUEST_TIMEOUT_MS) : REQUEST_TIMEOUT_MS);
    if (NAVIGATIONS.has(method))
        return after(timeouts.navigation || timeouts.action);
    return after(timeouts.action);
}

/**
 * A Playwright call as a timeout's reason names it (a bundled
 * Playwright's `_Locator` is a `Locator`): `Locator.click (#save)`, `expect(#save) to.be.visible`, `expect to.have.url`,
 * `Page.waitForURL`.
 */
export function describeCall(object, method, args) {
    const selector = typeof object?._selector === "string" ? object._selector : undefined;
    const said = method === "_expect"
        ? `expect${selector ? `(${selector})` : ""} ${args[0]}`
        : `${(object?.constructor?.name ?? "Playwright").replace(/^_+/, "")}.${method}${selector ? ` (${selector})` : ""}`;
    return said.length > 160 ? `${said.slice(0, 159)}…` : said;
}

/**
 * The call a stalled attempt waits on, or `undefined`: the newest Playwright
 * call, one the test's own code made, has not returned, no call still running can end by its
 * own timeout before `limitAt`, and its pages have been quiet since
 * `quietSince` for a second.
 */
export function stalledOn({ waits, newest, limitAt, quietSince, now }) {
    // The newest call is the test's own (a fixture's setup, such as a new
    // page, is no wait of the test's).
    if (!newest || !waits.has(newest) || !newest.fromTest)
        return undefined;
    if (now - quietSince < QUIET_MS)
        return undefined;
    for (const wait of waits) {
        if (wait.deadline < limitAt)
            return undefined;
    }
    return newest;
}

/**
 * When a mutant attempt may run to, past its limit, for the test's own waits
 * to end by their own timeouts: the latest of them, where every call the
 * test is waiting on started before `limitAt` and has a timeout of its own.
 * Playwright needs time after that deadline to report the failure, even
 * when the matcher expires just before the mutant limit. Keep the test's
 * own timeout and never extend a wait that could run forever.
 */
export function ownEndPast({ waits, limitAt, testTimeoutAt }) {
    if (waits.size === 0)
        return undefined;
    let end = -Infinity;
    for (const wait of waits) {
        if (!Number.isFinite(wait.deadline) || !(wait.startedAt < limitAt))
            return undefined;
        end = Math.max(end, wait.deadline);
    }
    if (end + OWN_END_GRACE_MS <= limitAt)
        return undefined;
    if (testTimeoutAt !== undefined && end + OWN_END_GRACE_MS > testTimeoutAt)
        return undefined;
    return end;
}

/**
 * What a page could still do that may end a wait before `limitAt`, as one
 * phrase, and when to ask again (`retryAt`); `undefined` where nothing can.
 * `frames` is each frame's answer to `watchPageWork`'s query: its earliest
 * due timer, animation frame or ending animation (`due`, ms since the epoch,
 * or null) and its open sockets; `null` where the frame has no watch (an
 * empty one, `about:blank`, has nothing to run), `PAGE_BUSY` where it did not
 * answer in time, `PAGE_GONE` where its document went away meanwhile.
 * `requests` are those sent and not yet answered, `workers` the page workers
 * running.
 */
export function pendingBefore({ frames, requests, workers, limitAt, now }) {
    const again = { retryAt: now + DOUBT_RETRY_MS };
    if (requests > 0)
        return { because: `${requests} unanswered request(s)`, ...again };
    if (workers > 0)
        return { because: `${workers} worker(s) running in its pages`, ...again };
    let due = Infinity;
    for (const { url, answer } of frames) {
        if (answer === PAGE_BUSY)
            return { because: "a page that did not answer", ...again };
        if (answer === PAGE_GONE)
            return { because: "a page loading a new document", ...again };
        if (answer === null || answer === undefined) {
            if (url === "about:blank" || url === "")
                continue;
            return { because: `a frame with no watch on its timers (${url})`, ...again };
        }
        if (answer.sockets > 0)
            return { because: `${answer.sockets} open WebSocket(s)`, ...again };
        if (typeof answer.due === "number")
            due = Math.min(due, answer.due);
    }
    if (due < limitAt)
        return { because: `a timer due in ${(Math.max(0, due - now) / 1000).toFixed(1)} s`, retryAt: Math.max(due, now) + STALL_POLL_MS };
    return undefined;
}
/** A frame that did not answer in time. */
export const PAGE_BUSY = "busy";
/** A frame whose document went away while it was asked. */
export const PAGE_GONE = "gone";

/**
 * Keeps what a document has yet to do that could change it: its timers,
 * animation frames and idle callbacks, its WebSockets; an init script,
 * before the page's own scripts. `globalThis[Symbol.for("supercov.pageWork")]()`
 * answers with the earliest of them due (a running animation that ends
 * counts at its end; media that plays, now) and the sockets open. The page's
 * functions keep their behaviour: each call goes to the browser's own, with
 * what it was given.
 */
export function watchPageWork() {
    const watchKey = Symbol.for("supercov.pageWork");
    if (globalThis[watchKey])
        return;
    const timers = new Map();
    const frames = new Set();
    const sockets = new Set();
    const own = {};
    for (const name of ["setTimeout", "setInterval", "clearTimeout", "clearInterval", "requestAnimationFrame", "cancelAnimationFrame", "requestIdleCallback", "cancelIdleCallback"])
        own[name] = globalThis[name];
    const forget = (id) => timers.delete(id);
    const timer = (kind) => function (handler, delay, ...rest) {
        const ms = Math.max(0, Number(delay) || 0);
        const entry = { at: Date.now() + ms, every: kind === "setInterval" ? ms : undefined, loose: typeof handler !== "function" };
        let id;
        const run = entry.loose || entry.every !== undefined
            ? handler
            : function (...args) {
                forget(id);
                return handler.apply(this, args);
            };
        id = own[kind].call(globalThis, run, delay, ...rest);
        timers.set(id, entry);
        return id;
    };
    globalThis.setTimeout = timer("setTimeout");
    globalThis.setInterval = timer("setInterval");
    // The browser's ids are one pool: either clears either.
    for (const name of ["clearTimeout", "clearInterval"]) {
        globalThis[name] = function (id) {
            forget(id);
            return own[name].call(globalThis, id);
        };
    }
    const callback = (request, cancel, kind) => {
        if (typeof own[request] !== "function")
            return;
        globalThis[request] = function (handler, ...rest) {
            let id;
            const run = typeof handler === "function"
                ? function (...args) {
                    frames.delete(`${kind}${id}`);
                    return handler.apply(this, args);
                }
                : handler;
            id = own[request].call(globalThis, run, ...rest);
            frames.add(`${kind}${id}`);
            return id;
        };
        globalThis[cancel] = function (id) {
            frames.delete(`${kind}${id}`);
            return own[cancel].call(globalThis, id);
        };
    };
    callback("requestAnimationFrame", "cancelAnimationFrame", "frame");
    callback("requestIdleCallback", "cancelIdleCallback", "idle");
    if (typeof globalThis.WebSocket === "function") {
        globalThis.WebSocket = new Proxy(globalThis.WebSocket, {
            construct(target, args, newTarget) {
                const socket = Reflect.construct(target, args, newTarget);
                sockets.add(socket);
                socket.addEventListener("close", () => sockets.delete(socket));
                return socket;
            },
        });
    }
    Object.defineProperty(globalThis, watchKey, {
        configurable: true,
        value: () => {
            const now = Date.now();
            let due = frames.size > 0 ? now : Infinity;
            for (const [id, entry] of timers) {
                if (entry.every !== undefined)
                    due = Math.min(due, entry.at > now || entry.every === 0 ? Math.max(entry.at, now) : entry.at + Math.ceil((now - entry.at) / entry.every) * entry.every);
                // A string's timer is not seen to run: past its time by a
                // second, it ran.
                else if (entry.loose && entry.at < now - 1_000)
                    timers.delete(id);
                else
                    due = Math.min(due, Math.max(entry.at, now));
            }
            const document = globalThis.document;
            for (const animation of document?.getAnimations?.() ?? []) {
                const timing = animation.playState === "running" ? animation.effect?.getComputedTiming?.() : undefined;
                if (timing && Number.isFinite(timing.endTime))
                    due = Math.min(due, now + Math.max(0, timing.endTime - (Number(timing.localTime) || 0)) / (Math.abs(animation.playbackRate) || 1));
            }
            for (const media of document?.querySelectorAll?.("video, audio") ?? []) {
                if (!media.paused && !media.ended)
                    due = now;
            }
            let open = 0;
            for (const socket of sockets) {
                if (socket.readyState === 3)
                    sockets.delete(socket);
                else
                    open += 1;
            }
            return { due: Number.isFinite(due) ? due : null, sockets: open };
        },
    });
}

/** When, from its start, a mutant attempt has outlasted every passing run of its test. */
export function stallWindowOf(baselineMs, factor) {
    return Math.ceil(baselineMs * factor + STALL_CONSTANT_MS);
}

/**
 * Ends a mutant attempt as a timeout once it has stalled (`stalledOn`, asked
 * of `look(limitAt)` every tenth of a second from the end of its window, which
 * counts from the first call the test's own code made, `since`), and nothing
 * its pages have yet to do could end the wait before the limit (`doubt(limitAt)`,
 * `pendingBefore`'s answer): its test's timeout is set to what it has already
 * run. A stall its pages could still end is looked at again when that is due,
 * and meanwhile the attempt goes on. The watch says when it stopped and on
 * what (`stalled`), when it first stalled where its pages could still end the
 * wait and why (`doubted`), and, where it went on to its limit, what it last
 * waited on (`waiting`). `stop()` ends the watch.
 */
export function watchStall(testInfo, claimed, look, doubt, extend) {
    if (claimed?.kind !== "mutant")
        return undefined;
    const from = claimed.startedAt + stallWindowOf(claimed.baselineMs, claimed.timeoutFactor);
    if (from >= claimed.limitAt)
        return undefined;
    const windowMs = stallWindowOf(claimed.baselineMs, claimed.timeoutFactor);
    const watch = { stalled: undefined, doubted: undefined, waiting: undefined, extended: undefined, timer: undefined, stopped: false };
    const testTimeoutAt = claimed.testTimeoutMs > 0 ? claimed.claimedAt + claimed.testTimeoutMs : undefined;
    // A test whose body has ended (it failed, ran out of time, or its
    // fixtures are being torn down: Playwright sets its duration then) waits
    // on nothing of its own: what its teardown closes is not what it waited
    // on.
    const ended = () => watch.stopped || testInfo.status !== "passed" || testInfo.duration > 0;
    const later = (ms) => {
        watch.timer = setTimeout(check, Math.max(STALL_POLL_MS, ms));
    };
    const check = () => {
        if (ended())
            return;
        const { stalled, waiting, since, ownEnd } = look(claimed.limitAt, testTimeoutAt);
        watch.waiting = waiting;
        // Every call the test waits on ends by its own timeout past the
        // limit: the attempt runs until then, and the test's own outcome
        // decides (`ownEndPast`). Once they end, the limit holds again.
        // Past the hold on its timeout, where the attempt has one.
        const raise = rawTimeouts.get(testInfo) ?? testInfo.setTimeout?.bind(testInfo);
        if (!watch.extended && ownEnd !== undefined && raise && extend && Date.now() < claimed.limitAt) {
            watch.extended = { untilAt: ownEnd + OWN_END_GRACE_MS };
            raise(watch.extended.untilAt - claimed.claimedAt);
            // Restore the limit on early completion. Once a wait reaches
            // its own deadline, keep the time to report its failure.
            extend(Math.min(claimed.limitAt, ownEnd), () => {
                watch.extended = undefined;
                raise(claimed.limitAt - claimed.claimedAt);
            });
        }
        if (watch.extended) {
            later(STALL_POLL_MS);
            return;
        }
        // The window counts from the test's first call of its own, not from
        // its claim: setting up its page in a new worker on a loaded machine
        // took seconds, which no baseline holds.
        const pastWindow = Date.now() >= since + windowMs;
        if (!stalled || !pastWindow) {
            later(STALL_POLL_MS);
            return;
        }
        doubt(claimed.limitAt).then((pending) => {
            if (ended())
                return;
            if (pending) {
                watch.doubted ??= { atMs: Date.now() - claimed.startedAt, waitingOn: stalled };
                watch.doubted.because = pending.because;
                later(pending.retryAt - Date.now());
                return;
            }
            // Still stalled on the same call, once its pages answered.
            if (look(claimed.limitAt).stalled !== stalled) {
                later(STALL_POLL_MS);
                return;
            }
            watch.stalled = { atMs: Date.now() - claimed.startedAt, waitingOn: stalled };
            testInfo.setTimeout(Math.max(1, Date.now() - claimed.claimedAt));
        }, () => later(STALL_POLL_MS));
    };
    watch.timer = setTimeout(check, Math.max(0, from - Date.now()));
    watch.stop = () => {
        watch.stopped = true;
        clearTimeout(watch.timer);
    };
    return watch;
}

/** What a stall watch adds to its attempt's end. */
export function stallDetails(watch) {
    if (watch?.stalled)
        return { stalledAtMs: watch.stalled.atMs, waitingOn: watch.stalled.waitingOn };
    const doubted = watch?.doubted ? { doubtedAtMs: watch.doubted.atMs, doubtedBy: watch.doubted.because } : {};
    return { ...(watch?.waiting ? { waitingOn: watch.waiting } : {}), ...doubted };
}

/**
 * The files whose tests must not run side by side: those whose tests the
 * measured run ran, two or more of them, and never at once (by their
 * spans), and, where the spans tell nothing (a file with one test, or none
 * spanned), those the project runs one test at a time (not
 * `fullyParallel`). A file whose tests overlapped runs side by side. The
 * strong pass runs the others one test at a time; its workers are the
 * project's own.
 */
function serialFilesOf(plan, tests, fullyParallel) {
    const byFile = new Map();
    for (const { file } of Object.values(tests)) {
        if (!byFile.has(file))
            byFile.set(file, []);
    }
    for (const test of plan.tests) {
        if (tests[playwrightId(test)] && Array.isArray(test.span))
            byFile.get(tests[playwrightId(test)].file).push(test.span);
    }
    const serialFiles = [];
    for (const [file, spans] of byFile) {
        if (spans.length < 2) {
            if (!fullyParallel)
                serialFiles.push(file);
            continue;
        }
        spans.sort((a, b) => a[0] - b[0]);
        if (spans.every((span, at) => at === 0 || spans[at - 1][1] <= span[0]))
            serialFiles.push(file);
    }
    return serialFiles.sort();
}

/**
 * The projects others depend on (`dependencies`, `teardown`): their tests,
 * a login that stores the session others start from, run as they are in
 * every invocation, with no mutant, whether or not a mutant needs them. A
 * mutant's candidate among them is never run with it.
 */
function setupProjectsOf(config) {
    const names = new Set();
    for (const project of Array.isArray(config?.projects) ? config.projects : []) {
        for (const name of project.dependencies ?? [])
            names.add(name);
        if (project.teardown)
            names.add(project.teardown);
    }
    return [...names].sort();
}

/** Whether the project runs a file's tests side by side: every project, or the config, says `fullyParallel`. */
function fullyParallelOf(config) {
    const projects = Array.isArray(config?.projects) && config.projects.length ? config.projects : [{}];
    return projects.every((project) => project.fullyParallel ?? config?.fullyParallel ?? false);
}

/** The project others start from that a plan test is in, by its name (`<project> > <file> > ...`). */
function inSetupProject(test, setupProjects) {
    const name = test.name ?? "";
    return setupProjects.find((project) => project && name.startsWith(`${project} > `));
}

// A plan test's id as Playwright knows it: a Rust wasm run names a test by
// its file too (`<file>::<id>`).
function playwrightId(test) {
    return test.file && test.id.startsWith(`${test.file}::`) ? test.id.slice(test.file.length + 2) : test.id;
}

/** A spec file as both the runner and a test's declaration name it: its real path. */
const realFiles = new Map();
function realFile(path) {
    if (!realFiles.has(path)) {
        let real = path;
        try {
            real = realpathSync(path);
        }
        catch {
            real = path;
        }
        realFiles.set(path, real);
    }
    return realFiles.get(path);
}

/** What a test's copies are counted by where it is declared: its spec file and title. */
function declarationKey(file, title) {
    return `${realFile(file)}\0${title}`;
}

/**
 * The pass's work, worked out in the runner from the plan (or the job the
 * round runs): each mutant to run with its candidate tests in the order it
 * takes them (cheapest to a kill first: by measured time, those whose own
 * evidence infected it counted as likelier), each test's queue of mutants (those
 * it is the likeliest killer of first), and how many copies each test needs:
 * one for each mutant that may take it, one more for each control a kill may
 * call for, and the first control. A candidate in a project others start
 * from is never run with the mutant: the mutant's verdict says so.
 */
function buildPass(pass, root, config) {
    const plan = readJson(pass.planPath);
    const tests = {};
    plan.tests.forEach((test) => {
        if (test.runner === "playwright" && test.file)
            tests[playwrightId(test)] = { file: test.file, title: test.title ?? null, durationMs: test.durationMs ?? null, jobs: 0, planId: test.id };
    });
    // `workers` set only where the round runs one test at a time.
    const concurrency = { workers: undefined, serialFiles: serialFilesOf(plan, tests, fullyParallelOf(config)) };
    const job = pass.restart ? readJson(pass.restart) : null;
    const kind = job?.kind ?? "main";
    const immediate = [];
    const restarts = [];
    const deferred = [];
    const otherRunners = { ...(job?.otherRunners ?? {}) };
    const setupOnly = { ...(job?.setupOnly ?? {}) };
    const setupProjects = setupProjectsOf(config);
    const mutants = [];
    if (job && job.kind !== "main") {
        for (const entry of job.mutants) {
            const all = [...entry.tests, ...(entry.rest ?? [])].filter((id) => tests[id]);
            mutants.push({ id: entry.id, mutant: entry.mutant, tests: [...new Set(all)], reason: entry.reason, ...(entry.serverRan ? { serverRan: true } : {}) });
        }
        // A serial round runs one test at a time: what it kills, nothing
        // beside it did.
        if (kind === "serial")
            concurrency.workers = 1;
    }
    else {
        // A main round's later invocation runs the mutants the one before had
        // no room for, as the main round would.
        const only = job ? new Set(job.mutants.map((mutant) => mutant.id)) : undefined;
        // The copy's own list: the mutant at each index must be the run's, and
        // one the instrumenter could not place has no switch to turn on.
        const listed = readJsonOr(`${root}/.supercov/frontend-evidence/mutants.json`, {}).files ?? {};
        const idOf = (file, entry) => entry.id ||
            `${file}:${entry.start?.[0]}:${entry.start?.[1]}-${entry.end?.[0]}:${entry.end?.[1]}:${entry.mutator}:${entry.replacement}`;
        const indexes = new Map();
        for (const [file, fileEntries] of Object.entries(listed))
            fileEntries.forEach((entry, index) => indexes.set(idOf(file, entry), { index, entry }));
        for (const mutant of plan.mutants) {
            if (mutant.decided || (only && !only.has(mutant.id)))
                continue;
            // A Rust mutant (Rust compiled to wasm) is switched by its index in
            // its file's list, as the pass's build placed it.
            const found = mutant.language === "rust" ? { index: mutant.index, entry: {} } : indexes.get(mutant.id);
            if (!found || found.entry.unplaceable) {
                immediate.push({
                    id: mutant.id,
                    status: found ? "unplaceable" : "error",
                    reason: found ? `no switch could be placed (${found.entry.unplaceable})` : "the copy lists no such mutant: the source changed since the run",
                    tests: 0,
                    durationMs: 0,
                });
                continue;
            }
            // Its candidates, and which of them infected it.
            const own = [];
            const others = new Set();
            const setup = new Set();
            for (const candidate of mutant.candidates) {
                const test = plan.tests[candidate.test];
                const project = test && tests[playwrightId(test)] && inSetupProject(test, setupProjects);
                if (project)
                    setup.add(project);
                else if (test && tests[playwrightId(test)])
                    own.push({ id: playwrightId(test), infected: candidate.reason === "infected" });
                else if (test)
                    others.add(test.runner);
            }
            if (others.size)
                otherRunners[mutant.id] = [...others].sort();
            if (setup.size)
                setupOnly[mutant.id] = [...setup].sort();
            if (!own.length) {
                const unrun = unrunReason(otherRunners[mutant.id], setupOnly[mutant.id], "its candidates");
                immediate.push(unrun
                    ? { id: mutant.id, status: "error", reason: unrun, tests: 0, durationMs: 0 }
                    : { id: mutant.id, status: "survived", reason: "no-runnable-candidate", tests: 0, durationMs: 0 });
                continue;
            }
            // Cheapest to a kill first: each test's measured time (one the
            // run timed none of counts as a second, the least a baseline
            // is), over how likely it is to kill, a test whose own evidence
            // infected it `INFECTED_LIKELIER` times likelier than one that
            // only reached it; the plan's order between equals. So a test
            // that infected it goes first unless it is that much slower,
            // and a slow test goes last.
            const costOf = (test) => (tests[test.id].durationMs ?? DEFAULT_DURATION_MS) * (test.infected ? 1 : INFECTED_LIKELIER);
            own.sort((a, b) => costOf(a) - costOf(b));
            const infected = [...new Set(own.filter((test) => test.infected).map((test) => test.id))];
            const ordered = [...new Set(own.map((test) => test.id))];
            const switched = `${mutant.file}#${found.index}`;
            // A switch the copy evaluates as its module loads (an arrow
            // mutated whole at a module's top level), in a module a server
            // ran: the server made the original once, for every request,
            // whatever mutant a request names.
            const serverWide = mutant.serverWide ?? (found.entry.static && mutant.serverRan ? "module-level" : undefined);
            if (serverWide) {
                restarts.push({ id: mutant.id, mutant: switched, tests: ordered, reason: serverWide });
                continue;
            }
            mutants.push({ id: mutant.id, mutant: switched, tests: ordered, infected, ...(mutant.passedBefore ? { passedBefore: mutant.passedBefore } : {}), ...(mutant.serverRan ? { serverRan: true } : {}) });
        }
    }
    // What a survivor's verdict says of the candidates it was not run with.
    for (const entry of mutants) {
        const unrun = unrunReason(otherRunners[entry.id], setupOnly[entry.id], "its other candidates");
        if (unrun)
            entry.unrun = unrun;
    }
    // Each test's queue, and the copies the round's mutants need, as many as
    // an invocation holds; the mutants past them wait for the next.
    const limit = copiesPerInvocation();
    const queues = new Map();
    let copies = 0;
    const entries = {};
    for (const entry of mutants) {
        // Two copies a candidate (an attempt, and a control should it
        // kill), one more where it is not the first (a sweep it may wait
        // out), and each test's first run and a cold failure's retry (its
        // control and the attempt again).
        const added = entry.tests.reduce((sum, id, at) => sum + 2 + (at > 0 ? 1 : 0) + (queues.has(id) ? 0 : COLD_RETRY_COPIES + 1), 0);
        if (copies && copies + added > limit && kind === "main") {
            deferred.push({ id: entry.id });
            continue;
        }
        copies += added;
        entries[entry.id] = entry;
        entry.tests.forEach((id, at) => {
            if (!queues.has(id))
                queues.set(id, []);
            queues.get(id).push({ id: entry.id, at });
        });
    }
    const declared = {};
    // What orders a sweep of a file's copies: each test's measured time.
    const costs = {};
    for (const [id, queue] of queues) {
        // The likeliest killers' mutants first; the plan's order between
        // equals. A copy takes from it by each mutant's standing then.
        queue.sort((a, b) => a.at - b.at);
        const test = tests[id];
        test.jobs = queue.length;
        test.queue = queue.map((job) => job.id);
        const where = declarationKey(resolve(root, test.file), test.title);
        // A copy for each sweep the test may wait out: one for each mutant
        // with a candidate before it; and a cold failure's retry.
        const later = queue.filter((job) => job.at > 0).length;
        declared[where] = Math.max(declared[where] ?? 0, 2 * queue.length + later + 1 + COLD_RETRY_COPIES);
        costs[where] = Math.max(costs[where] ?? 0, test.durationMs ?? DEFAULT_DURATION_MS);
    }
    return {
        pass: pass.name,
        kind,
        job,
        // A round whose server runs one mutant everywhere has no control: the
        // test cannot run without it there.
        everywhere: kind === "alone",
        // One mutant an invocation: each runner takes one as it starts, and
        // the processes it starts (its web server) run with it on.
        batch: kind === "alone" && Boolean(job?.batch),
        // A main round's first control of a test is its baseline.
        baselines: kind === "main",
        // A mutant attempt's time limit: its test's baseline × this + 5 s.
        timeoutFactor: Number(plan.timeoutFactor) > 0 ? Number(plan.timeoutFactor) : TIMEOUT_FACTOR,
        tests,
        declared,
        costs,
        entries,
        setupProjects,
        concurrency,
        immediate,
        restarts,
        otherRunners,
        setupOnly,
        deferred,
    };
}

/**
 * Why a mutant no Playwright test killed has no verdict of `survived`: the
 * candidates this pass does not run with it (`lead` names them), or
 * `undefined` where it runs every one.
 */
export function unrunReason(others, setup, lead) {
    const parts = [];
    if (others?.length)
        parts.push(`${lead} ran under ${others.join(", ")}, which this pass does not run`);
    if (setup?.length)
        parts.push(`${lead} are in the project${setup.length > 1 ? "s" : ""} ${setup.map((name) => JSON.stringify(name)).join(", ")}, which the others start from and which run${setup.length > 1 ? "" : "s"} without a mutant`);
    return parts.length ? parts.join("; ") : undefined;
}

/** The round's work: built and written by the runner, read by its judge. */
let passCache;
export function loadPass(pass) {
    passCache ??= readJson(`${pass.round}/pass.json`);
    return passCache;
}

/**
 * What a worker reads: the round's shape (`worker.json`: the tests, their
 * copies and how they run side by side), each test's queue of mutants
 * (`queues/<test>.json`) and each mutant it takes (`mutants/<mutant>.json`),
 * never the plan.
 */
function writeRoundFiles(pass, work) {
    const tests = {};
    for (const [id, test] of Object.entries(work.tests)) {
        if (!test.jobs)
            continue;
        tests[id] = { file: test.file, title: test.title, durationMs: test.durationMs, jobs: test.jobs };
        writeJson(`${pass.round}/queues/${key(id)}.json`, test.queue);
    }
    for (const entry of Object.values(work.entries))
        writeJson(`${pass.round}/mutants/${key(entry.id)}.json`, entry);
    writeJson(`${pass.round}/worker.json`, {
        kind: work.kind,
        everywhere: work.everywhere,
        batch: work.batch,
        baselines: work.baselines,
        timeoutFactor: work.timeoutFactor,
        tests,
        declared: work.declared,
        costs: work.costs,
        setupProjects: work.setupProjects,
        concurrency: work.concurrency,
    });
}

let workerCache;
function loadWorker(pass) {
    workerCache ??= readJson(`${pass.round}/worker.json`);
    return workerCache;
}

const queueCache = new Map();
function queueOf(pass, test) {
    if (!queueCache.has(test))
        queueCache.set(test, { ids: readJsonOr(`${pass.round}/queues/${key(test)}.json`, []), done: 0 });
    return queueCache.get(test);
}

const mutantCache = new Map();
function mutantOf(pass, id) {
    if (!mutantCache.has(id))
        mutantCache.set(id, readJson(`${pass.round}/mutants/${key(id)}.json`));
    return mutantCache.get(id);
}

// `playwright test`'s options that take a value, one that may (it takes the
// next argument unless that is an option), and the one that takes every
// argument up to the next option: what tells a file filter from an option's
// value.
const VALUED_OPTIONS = new Set(["--browser", "-c", "--config", "-g", "--grep", "-G", "--grep-invert", "--global-timeout", "-j", "--workers", "--last-failed-file", "--max-failures", "--output", "--repeat-each", "--reporter", "--retries", "--run-agents", "--shard", "--test-list", "--test-list-invert", "--timeout", "--trace", "--tsconfig", "--ui-host", "--ui-port", "--update-source-method"]);
const OPTIONAL_VALUE_OPTIONS = new Set(["--debug", "--only-changed", "-u", "--update-snapshots"]);
const VARIADIC_OPTIONS = new Set(["--project"]);

/** The file filters a `playwright test` command line names (the arguments after `test`). */
export function fileFilters(args) {
    const filters = [];
    for (let at = 0; at < args.length; at++) {
        const argument = args[at];
        if (argument === "--")
            break;
        if (!argument.startsWith("-")) {
            filters.push(argument);
            continue;
        }
        if (argument.includes("="))
            continue;
        if (VALUED_OPTIONS.has(argument))
            at += 1;
        else if (OPTIONAL_VALUE_OPTIONS.has(argument) || VARIADIC_OPTIONS.has(argument)) {
            while (at + 1 < args.length && !args[at + 1].startsWith("-")) {
                at += 1;
                if (!VARIADIC_OPTIONS.has(argument))
                    break;
            }
        }
    }
    return filters;
}

/** A filter that matches one spec file, by its path from the project root, whatever the separator. */
export function specFilter(file) {
    const parts = file.split(/[\\/]/).map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
    return `/(?:^|[\\\\/])${parts.join("[\\\\/]")}$/`;
}

/** A spec file's text declares a serial describe. */
const SERIAL_DECLARATION = /\.describe\.serial\b|\bmode\s*:\s*["'`]serial["'`]/;

/**
 * The spec files the pass spreads over its invocations: those with a serial
 * describe whose tests some mutant still to run is a candidate of. Worked
 * out once a pass, from its plan and the files' text, by the first
 * invocation to start; the rest read it.
 */
function spreadFiles(pass, root) {
    const saved = `${pass.shared}/spread-files.json`;
    const known = readJsonOr(saved, undefined);
    if (known)
        return known;
    const plan = readJson(pass.planPath);
    const candidates = new Set();
    for (const mutant of plan.mutants) {
        if (mutant.decided || mutant.serverWide)
            continue;
        for (const candidate of mutant.candidates) {
            const test = plan.tests[candidate.test];
            if (test?.runner === "playwright" && test.file)
                candidates.add(test.file);
        }
    }
    const files = [...candidates].filter((file) => {
        try {
            return SERIAL_DECLARATION.test(readFileSync(resolve(root, file), "utf8"));
        }
        catch {
            return false;
        }
    }).sort();
    writeJson(saved, files);
    return files;
}

/**
 * Spreads a pass's serial spec files over every invocation that names spec
 * files: a harness that shares tests out to several `playwright test`
 * processes (slots, each with a server and a database of its own) keeps a
 * file with a serial describe whole, in one of them, and that one slot ran
 * every mutant of the file while the others ended early. The strong pass runs
 * a serial describe as a default one and takes a mutant's claim on a test
 * pass-wide, so the file runs in each slot, which takes its own mutants of it
 * from the shared queue. Playwright reads its file filters from the command
 * line before it loads any config, so the preload adds them to `argv`
 * (`argv[2]` is `test`), before Playwright parses it. A command that names
 * no file runs every file already; `--list` is left as it is (a harness
 * shares its tests out from it). The files added, or none.
 */
export function spreadSerialFiles(argv, root) {
    const pass = strongPass();
    if (!pass || argv[2] !== "test" || argv.includes("--list"))
        return [];
    if (!fileFilters(argv.slice(3)).length)
        return [];
    const files = spreadFiles(pass, root);
    // The files the command did not name itself: this invocation runs them
    // for the pass, after the harness gave them to another.
    const named = fileFilters(argv.slice(3)).map((filter) => resolve(filter.replace(/(:\d+)+$/, "")));
    const own = (file) => {
        const path = resolve(root, file);
        return named.some((filter) => path === filter || path.startsWith(`${filter}${sep}`));
    };
    globalThis[SPREAD_ONLY] = { files: files.filter((file) => !own(file)), named };
    argv.splice(3, 0, ...files.map(specFilter));
    return files;
}

const SPREAD_ONLY = Symbol.for("supercov.spreadOnly");

/**
 * Which spread files this invocation runs for the pass only (its command
 * did not name them), written for its workers once the round's work is
 * known: none where no mutant no candidate let live yet waits for a test of
 * the invocation's own files (a later round's survivors-to-be), where
 * running them in every invocation is what spreading is for.
 */
function writeSpreadOnly(pass, work, root) {
    const said = globalThis[SPREAD_ONLY];
    let files = said?.files ?? [];
    if (files.length) {
        const spread = new Set(files);
        const ownTest = (id) => {
            const file = work.tests[id]?.file;
            if (!file || spread.has(file))
                return false;
            const path = resolve(root, file);
            return said.named.some((filter) => path === filter || path.startsWith(`${filter}${sep}`));
        };
        const freshOwnWork = Object.values(work.entries).some((entry) => !entry.passedBefore && entry.tests.some(ownTest));
        if (!freshOwnWork)
            files = [];
    }
    writeJson(`${pass.round}/spread-only/${process.pid}.json`, files);
}

/**
 * The spread files this invocation runs though its command did not name
 * them (`spreadSerialFiles`), by their path from the project root.
 */
let spreadOnlyFiles;
function spreadOnly(pass, file) {
    spreadOnlyFiles ??= new Set(readJsonOr(`${pass.round}/spread-only/${invocation()}.json`, []));
    return spreadOnlyFiles.has(file);
}

/**
 * Whether this process lists the tests (`playwright test --list`) rather
 * than run them: it reads no plan and writes nothing, and lists the
 * project's tests as they are, once each.
 */
function listing() {
    return process.argv.includes("--list");
}

/** Whether this process runs the strong pass's tests: not outside it, and not to list them. */
export function copying() {
    return Boolean(strongPass()) && !listing();
}

/**
 * The generated config in strong mode: no retries (a retry would be a copy
 * of its own), no failure limit (a killed mutant fails a test), the
 * project's own workers (one in a serial round), and the strong reporter
 * alone.
 */
export function strongConfig(normalized, root, reporterPath) {
    if (listing())
        return normalized;
    const pass = strongPass();
    let concurrency;
    if (process.env.TEST_WORKER_INDEX === undefined) {
        // Every invocation of the round (a harness may start several at
        // once, each with a share of the tests) works out the same work from
        // the same plan and writes it alike; none removes what another
        // wrote. The round's directory is new with the round.
        const work = buildPass(pass, root, normalized);
        // This invocation, for its workers: they share its server.
        process.env["SUPERCOV_PLAYWRIGHT_INVOCATION"] = String(process.pid);
        writeJson(`${pass.round}/pass.json`, work);
        writeRoundFiles(pass, work);
        if (work.kind === "main")
            writeSpreadOnly(pass, work, root);
        passCache = work;
        if (work.batch)
            takeAloneMutant(pass, work, root);
        concurrency = work.concurrency;
    }
    else {
        concurrency = loadWorker(pass).concurrency;
    }
    const strongProject = (project) => ({ ...project, repeatEach: 1, retries: 0 });
    return {
        ...normalized,
        ...(Array.isArray(normalized.projects) ? { projects: normalized.projects.map(strongProject) } : {}),
        repeatEach: 1,
        retries: 0,
        maxFailures: 0,
        ...(concurrency.workers ? { workers: concurrency.workers } : {}),
        // The strong reporter alone: `mutants test --json` owns stdout.
        reporter: [[reporterPath]],
    };
}

/**
 * In a round of mutants a server must start with, each invocation's runner
 * takes the next one no other took, and switches it on for every process it
 * starts from here (`webServer`, its workers): several mutants run alone at
 * once, one per invocation of a harness that starts several. An invocation
 * with none left runs nothing.
 */
function takeAloneMutant(pass, work, root) {
    const fileOf = (id) => realFile(resolve(root, work.tests[id]?.file ?? ""));
    const named = namedSpecs(Object.keys(work.tests).map(fileOf));
    const here = (entry) => !named || entry.tests.some((id) => named.has(fileOf(id)));
    for (const entry of work.job.mutants) {
        if (!here(entry) || !mark(`${pass.round}/alone/${key(entry.id)}`))
            continue;
        process.env["SUPERCOV_ACTIVE_MUTANT"] = entry.mutant;
        writeJson(`${pass.round}/invocations/${process.pid}.json`, { id: entry.id, mutant: entry.mutant });
        return;
    }
    writeJson(`${pass.round}/invocations/${process.pid}.json`, { id: null });
}

/**
 * The plan's spec files this invocation's command line names, as a harness
 * that shares the tests out names them (`a.spec.ts:12`, or a folder of
 * them); `undefined` where it names none of them (every test is its).
 */
function namedSpecs(specs) {
    const named = new Set();
    for (const arg of process.argv.slice(2)) {
        if (arg.startsWith("-"))
            continue;
        const path = realFile(resolve(arg.replace(/(:\d+)+$/, "")));
        for (const spec of specs) {
            if (spec === path || spec.startsWith(`${path}${sep}`))
                named.add(spec);
        }
    }
    return named.size ? named : undefined;
}

/** The mutant this invocation runs, in a round of one mutant an invocation. */
let aloneMutant;
function invocationMutant(pass) {
    aloneMutant ??= readJsonOr(`${pass.round}/invocations/${invocation()}.json`, { id: null }).id;
    return aloneMutant;
}

/**
 * Declares each test of the round as many times as its copies: Playwright's
 * test declaration, wrapped, on the prototype every `test` object (and each
 * one `test.extend` makes later) binds. Copies keep the test's title and
 * place (a `file:line` filter takes them all); each is in a describe of its
 * own, `[supercov copy <k>]`, so that its full title is new. A serial
 * describe runs as a default one: in order, in one worker, but a failed test
 * (a kill) does not skip the rest; a test that leans on an earlier one's
 * state is caught by its control.
 *
 * A worker runs a file's tests in the order they are declared, so the
 * copies are arranged in sweeps as they are declared (`arrange`): after the
 * tests themselves, every test's first copy, cheapest test first, then
 * every test's second copy, and so on, beside the tests of their describe.
 */
export function installCopies(baseTest) {
    if (!copying())
        return false;
    const symbol = Object.getOwnPropertySymbols(baseTest).find((one) => one.description === "testType");
    const prototype = symbol && Object.getPrototypeOf(baseTest[symbol]);
    const declare = prototype?._createTest;
    const describe = prototype?._describe;
    const configure = prototype?._configure;
    if (typeof declare !== "function" || typeof describe !== "function" || typeof configure !== "function")
        throw new Error("Supercov's strong pass cannot declare copies of tests with this version of Playwright");
    if (prototype.__supercovCopies)
        return true;
    Object.defineProperty(prototype, "__supercovCopies", { value: true });
    prototype._createTest = function (type, location, title, fnOrDetails, fn) {
        declare.call(this, type, location, title, fnOrDetails, fn);
        if (type === "skip" || type === "fixme")
            return;
        const suite = this._currentSuite?.(location, "test()");
        const file = suite?._requireFile ?? location?.file;
        // A serial describe's test is copied with its describe, whole.
        if (declaringGroup) {
            if (!declaringGroup.sealed)
                declaringGroup.titles.push(title);
            serialGroups.set(declarationKey(file, title), declaringGroup);
            return;
        }
        const copies = copiesOf(file, title);
        if (copies < 2)
            return;
        const cost = costOf(file, title);
        for (let copy = 1; copy < copies; copy++) {
            describe.call(this, "default", location, copyTitle(copy), () => declare.call(this, type, location, title, fnOrDetails, fn));
            const made = Array.isArray(suite?._entries) ? suite._entries[suite._entries.length - 1] : undefined;
            if (made)
                sweeps.set(made, { copy, cost });
        }
        arrange(suite);
    };
    prototype._describe = function (type, location, ...rest) {
        if (type !== "serial" && type !== "serial.only")
            return describe.call(this, type, location, ...rest);
        const parent = this._currentSuite?.(location, "describe()");
        declaredSerial(parent?._requireFile ?? location?.file);
        const callback = rest[rest.length - 1];
        // One nested in a group is declared, and copied, with that group.
        if (declaringGroup || typeof callback !== "function")
            return describe.call(this, type, location, ...rest);
        // Its tests may lean on what the ones before them left (a page from
        // its `beforeAll`, a record the first test made): it is copied whole,
        // its callback run again, so each copy has the state of its own, and
        // runs in serial mode, one mutant through all of its tests
        // (`groupClaim`). A copy of one of its tests alone met what other
        // copies had left: on a web app's suite a copy of "create a new
        // poll" found the guest's one open poll already taken, stalled on
        // the dialog that said so, and was taken for a kill.
        const group = { id: `${realFile(location?.file ?? "")}:${location?.line}:${location?.column}`, titles: [], sealed: false };
        declaringGroup = group;
        try {
            describe.call(this, type, location, ...rest);
        }
        finally {
            declaringGroup = undefined;
        }
        group.sealed = true;
        const file = parent?._requireFile ?? location?.file;
        // A copy for each mutant or control any of its tests may take.
        const copies = 1 + group.titles.reduce((sum, title) => sum + copiesOf(file, title) - 1, 0);
        group.copies = copies;
        const cost = group.titles.reduce((sum, title) => sum + costOf(file, title), 0);
        for (let copy = 1; copy < copies; copy++) {
            declaringGroup = group;
            try {
                describe.call(this, type, location, copyTitle(copy), () => describe.call(this, type, location, ...rest));
            }
            finally {
                declaringGroup = undefined;
            }
            const made = Array.isArray(parent?._entries) ? parent._entries[parent._entries.length - 1] : undefined;
            if (made)
                sweeps.set(made, { copy, cost });
        }
        arrange(parent);
    };
    prototype._configure = function (location, options) {
        if (options?.mode === "serial")
            declaredSerial(this._currentSuite?.(location, "test.describe.configure()")?._requireFile ?? location?.file);
        // A serial group stays serial: its copies run each in order, and stop at a failure.
        const asDefault = options?.mode === "serial" && !declaringGroup;
        return configure.call(this, location, asDefault ? { ...options, mode: "default" } : options);
    };
    return true;
}

/**
 * The spec files that declare a serial describe, as this process loaded
 * them (the runner loads every file before its first test): a harness that
 * keeps such a file's tests together gives it to one invocation, and the
 * progress lines say what that costs.
 */
const SERIAL_FILES = Symbol.for("supercov.serialFiles");
function declaredSerial(file) {
    globalThis[SERIAL_FILES] ??= new Set();
    if (file)
        globalThis[SERIAL_FILES].add(realFile(file));
}

/** Whether this process loaded `file` (a real path) with a serial describe in it. */
export function serialFile(file) {
    return Boolean(globalThis[SERIAL_FILES]?.has(realFile(file)));
}

/**
 * The serial describes this process declared, each a group: an id (where it
 * is declared), its tests' titles in order, and whether its first
 * declaration is done. By each of its tests' declaration keys.
 */
const serialGroups = new Map();
let declaringGroup;

/** The serial group a test is declared in, if any. */
export function groupOf(file, title) {
    return file ? serialGroups.get(declarationKey(file, title)) : undefined;
}

let declaredCopies;
function copiesOf(file, title) {
    if (!file)
        return 1;
    declaredCopies ??= readJsonOr(`${strongPass().round}/worker.json`, { declared: {}, costs: {} });
    return declaredCopies.declared[declarationKey(file, title)] ?? 1;
}

/** A test's measured time, which places its copies in each sweep. */
function costOf(file, title) {
    return declaredCopies.costs?.[declarationKey(file, title)] ?? DEFAULT_DURATION_MS;
}

/** Each copy's describe: which copy it is and its test's cost. */
const sweeps = new WeakMap();

/**
 * Puts a describe's entries in sweeps: what is not a copy first, as
 * declared, then the copies by their number, the cheapest test's first,
 * the declared order between equals. The worker runs a file's tests in this
 * order (it loads the file itself), so a file's tests take one mutant each
 * in turn rather than one test all its mutants before the next test starts,
 * and a slow test runs last in each sweep. A Playwright whose suites keep
 * their entries otherwise is left as declared.
 */
export function arrange(suite) {
    const list = suite?._entries;
    if (!Array.isArray(list))
        return;
    const placed = list.map((entry, at) => ({ entry, at, sweep: sweeps.get(entry) ?? { copy: 0, cost: 0 } }));
    placed.sort((a, b) => a.sweep.copy - b.sweep.copy || a.sweep.cost - b.sweep.cost || a.at - b.at);
    placed.forEach((place, at) => {
        list[at] = place.entry;
    });
}

/** How a test did with no mutant: `passed`, `failed`, or `undefined` before it ended. */
export function baselineOf(pass, original) {
    try {
        return readJson(`${pass.shared}/baseline/${key(original)}`);
    }
    catch {
        return undefined;
    }
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

/**
 * Where a test is, the same for each of its copies and in every invocation:
 * its project and title path, without its copy's describe. The reporter, from
 * a test case.
 */
export function placeOf(test) {
    return JSON.stringify(withoutCopy(test.titlePath().slice(1)).path);
}

/** A title path without its copy's describe, and which copy it is: 0 for the test as declared. */
export function withoutCopy(path) {
    // Around the test (a test's own copy), or around its serial describe.
    const at = path.findLastIndex((title, index) => index < path.length - 1 && COPY_TITLE.test(title));
    const found = at >= 0 ? COPY_TITLE.exec(path[at]) : null;
    return found ? { path: [...path.slice(0, at), ...path.slice(at + 1)], copy: Number(found[1]) } : { path, copy: 0 };
}

/** The test the plan names for a copy, as its invocation's reporter wrote it. */
async function originalTestId(pass, testInfo) {
    const { path, copy } = withoutCopy(testInfo.titlePath);
    if (!copy)
        return playwrightTestId(testInfo.testId);
    const file = `${pass.round}/originals/${key(playwrightTestId(JSON.stringify([testInfo.project.name, ...path])))}`;
    for (let waited = 0; waited < 10_000; waited += POLL_MS) {
        if (existsSync(file))
            return readJson(file);
        await sleep(POLL_MS);
    }
    return undefined;
}

function alive(pid) {
    try {
        process.kill(pid, 0);
        return true;
    }
    catch (error) {
        return error?.code === "EPERM";
    }
}

/**
 * One test of `file` at a time, across the round's workers: the file's lock,
 * a directory, held by this worker's process until the test ends. A lock
 * whose holder died is taken over.
 */
async function lockFile(pass, file) {
    // Per invocation: another invocation's tests reach a server of their own.
    const locks = `${pass.round}/locks/${invocation()}`;
    const lock = `${locks}/${key(file)}`;
    mkdirSync(locks, { recursive: true });
    for (;;) {
        if (mark(lock)) {
            writeFileSync(`${lock}/owner`, String(process.pid));
            return lock;
        }
        let owner;
        try {
            owner = Number(readFileSync(`${lock}/owner`, "utf8"));
        }
        catch {
            owner = undefined;
        }
        if (owner && owner !== process.pid && !alive(owner))
            rmSync(lock, { recursive: true, force: true });
        await sleep(POLL_MS);
    }
}

/** Where an invocation keeps its attempt of a test case: several may run the same test. */
export function attemptPath(pass, at, testId) {
    return `${pass.round}/attempts/${at}-${key(testId)}.json`;
}

export function invocation() {
    return process.env["SUPERCOV_PLAYWRIGHT_INVOCATION"] ?? "0";
}

/**
 * Whether a test's next run in this invocation has no mutant: a kill of it
 * here waits for one to confirm it, or a run of it without one failed here
 * and none passed since. A test's first run here takes a mutant: an attempt
 * that passes needs no run without it, and one that fails is judged by the
 * control after it (`settleAttempt`), so a test whose mutants all live costs
 * no control at all (docs/design/strong-mutation.md, "Controls").
 */
function needsControl(pass, test) {
    if (entries(`${pass.round}/pending/${invocation()}/${key(test)}`).length > 0)
        return true;
    return !ready(pass, test) && entries(`${pass.round}/unreliable/${invocation()}/${key(test)}`).length > 0;
}

/** Whether a run of `test` without a mutant passed on this invocation's server. */
function ready(pass, test) {
    return existsSync(readyPath(pass, invocation(), test));
}

/** Whether a run of `test` passed on this invocation's server, with a mutant or without. */
function warm(pass, test) {
    return ready(pass, test) || existsSync(`${pass.round}/warm/${invocation()}/${key(test)}`);
}

/** Whether no copy of any test took a mutant yet in this round, and no earlier pass ran it. */
function untried(pass, id, entry) {
    return !entry.passedBefore && entries(`${pass.round}/claims/${key(id)}`).length === 0;
}

/** Whether no candidate let a mutant live yet, in this pass or an earlier one. */
function fresh(pass, id, entry) {
    return !entry.passedBefore && passedWith(pass, id).size === 0;
}

/**
 * Where a mutant is held while a cold attempt's failure waits for its
 * control (`settleAttempt`): no other copy takes it meanwhile.
 */
function heldPath(pass, id, test) {
    return `${pass.round}/held/${key(id)}/${key(test)}`;
}

/** A mutant a test runs again in this invocation, its cold attempt's failure released by the control after it. */
function retryPath(pass, at, test, id) {
    return `${pass.round}/retry/${at}/${key(test)}/${key(id)}`;
}

/**
 * The mutant a copy of `test` runs again, once, where its cold attempt
 * failed and the control after it ran: its claim on the test stays, and its
 * mark (`.again`) is what takes it.
 */
function takeRetry(pass, test) {
    const retries = `${pass.round}/retry/${invocation()}/${key(test)}`;
    for (const name of entries(retries)) {
        const id = readJsonOr(`${retries}/${name}/id`, undefined);
        if (id === undefined || settled(pass, id))
            continue;
        if (mark(`${retries}/${name}/again`))
            return id;
    }
    return undefined;
}

function readyPath(pass, at, test) {
    return `${pass.round}/ready/${at}/${key(test)}`;
}

function claimPath(pass, id, test) {
    return `${pass.round}/claims/${key(id)}/${key(test)}`;
}

/**
 * Whether a mutant needs no more attempts: a verdict given, killed, or held
 * for a later round, or for now while a cold attempt's failure waits for its
 * control.
 */
function settled(pass, id) {
    const at = key(id);
    return existsSync(`${pass.shared}/verdicts/${at}`) || existsSync(`${pass.round}/killed/${at}`) || entries(`${pass.round}/held/${at}`).length > 0;
}

/**
 * Whether another attempt runs the mutant now, and since when: the earliest
 * start of those running, or `undefined` where none does.
 */
function inFlightSince(pass, id) {
    let since;
    for (const entry of entries(`${pass.round}/inflight/${key(id)}`)) {
        if (!alive(Number(entry.split("-")[0])))
            continue;
        let started;
        try {
            started = Number(readFileSync(`${pass.round}/inflight/${key(id)}/${entry}`, "utf8")) || 0;
        }
        catch {
            // It ended as this looked.
            continue;
        }
        since = since === undefined ? started : Math.min(since, started);
    }
    return since;
}

/**
 * The next mutant for a copy of `test`: of its queue, one not settled, not
 * yet tried against it and run by no other attempt now, the best by its
 * standing (`standingOf`). Taken by making its mark, which only one copy
 * can. Where even the best has a candidate before `test` still to try (a
 * cheaper test, or one likelier to kill it), the copy takes none while the
 * test's copies left (`copiesLeft`, after this one) still cover every mutant
 * waiting for it and a control for each: the test's next copy, a sweep
 * later, looks again. So a slow test's copies go to the mutants its cheaper
 * candidates let live, and it runs every mutant all the same before its
 * copies are spent.
 */
function takeJob(pass, shape, test, only, limitMs, copiesLeft, freshOnly = false) {
    const queue = queueOf(pass, test);
    // A test that fails without any mutant is no candidate: it holds back
    // no later one.
    const failed = new Map();
    const unrunnable = (other) => {
        if (!failed.has(other))
            failed.set(other, baselineOf(pass, other) === "failed");
        return failed.get(other);
    };
    let busy;
    for (;;) {
        busy = [];
        let best;
        let waiting = 0;
        for (let at = queue.done; at < queue.ids.length; at++) {
            const id = queue.ids[at];
            if (only !== undefined && id !== only)
                continue;
            if (existsSync(claimPath(pass, id, test)) || settled(pass, id)) {
                // Nothing undoes either: no copy looks at it again.
                if (at === queue.done)
                    queue.done += 1;
                continue;
            }
            // A spread file in an invocation the harness did not give it to
            // takes only mutants no copy took yet, anywhere, with no
            // progress from an earlier pass (likely to fail it, soon
            // decided); the rest wait for the invocation that runs it as its
            // own, so that this one reaches its own files. Its first claim is
            // what it looks at, not a candidate passing, which a run without
            // the mutant first (a cold test) would leave unseen for a while.
            if (freshOnly && !untried(pass, id, mutantOf(pass, id)))
                continue;
            waiting += 1;
            const since = inFlightSince(pass, id);
            if (since !== undefined) {
                // One that has run longer than this test's limit may hang:
                // a second attempt would only wait as long.
                if (Date.now() - since < limitMs)
                    busy.push(id);
                continue;
            }
            const standing = standingOf(pass, shape, id, test, at, unrunnable);
            if (!best || before(standing, best.standing))
                best = { id, standing };
        }
        if (!best)
            break;
        const controls = entries(`${pass.round}/pending/${invocation()}/${key(test)}`).length;
        // The copies kept back cover each mutant waiting and a control for
        // each, and a cold failure's retry.
        if (only === undefined && best.standing[0] > 0 && copiesLeft >= 2 * waiting + controls + COLD_RETRY_COPIES)
            return undefined;
        if (mark(claimPath(pass, best.id, test)))
            return best.id;
        // Another copy took it first: choose again.
    }
    // Every mutant left runs elsewhere now: one of them here too, rather
    // than leave this test's copies unused while its attempt runs.
    for (const id of busy) {
        if (only === undefined && !settled(pass, id) && (!freshOnly || untried(pass, id, mutantOf(pass, id))) && mark(claimPath(pass, id, test)))
            return id;
    }
    return undefined;
}

/**
 * Where a mutant stands for a copy of `test`, best first: how many of its
 * candidates before `test` are still to try (none: its cheaper candidates
 * let it live, and this test is the next that may kill it), whether `test`
 * infected it, how long its candidates still to try take (the closest to a
 * verdict first), and its place in the test's queue.
 */
function standingOf(pass, shape, id, test, at, unrunnable) {
    const entry = mutantOf(pass, id);
    const passed = passedWith(pass, id);
    const place = entry.tests.indexOf(test);
    let earlier = 0;
    let leftMs = 0;
    entry.tests.forEach((other, index) => {
        if (passed.has(key(other)) || unrunnable(other))
            return;
        leftMs += shape.tests[other]?.durationMs ?? DEFAULT_DURATION_MS;
        if (index < place)
            earlier += 1;
    });
    return [earlier, entry.infected?.includes(test) ? 0 : 1, leftMs, at];
}

function before(a, b) {
    for (let at = 0; at < a.length; at++) {
        if (a[at] !== b[at])
            return a[at] < b[at];
    }
    return false;
}

/** Whether a test has mutants left to take, or kills to confirm, in this invocation. */
function workLeft(pass, test) {
    if (entries(`${pass.round}/pending/${invocation()}/${key(test)}`).length)
        return true;
    const retries = `${pass.round}/retry/${invocation()}/${key(test)}`;
    if (entries(retries).some((name) => !existsSync(`${retries}/${name}/again`)))
        return true;
    const queue = queueOf(pass, test);
    for (let at = queue.done; at < queue.ids.length; at++) {
        const id = queue.ids[at];
        if (!existsSync(claimPath(pass, id, test)) && !settled(pass, id))
            return true;
    }
    return false;
}

/**
 * The work left in this invocation's tests, for the progress lines: how
 * many mutants wait for each test it runs (not settled, not yet tried
 * against it), how long that takes at the test's baseline, and the costliest
 * few tests, those whose runs left take longest. `held` are the tests the
 * invocation runs.
 */
export function queuedWork(pass, work, held, serial = new Set()) {
    const settledNow = new Set([...entries(`${pass.shared}/verdicts`), ...entries(`${pass.round}/killed`)]);
    const claimed = new Map();
    const tests = [];
    // Each serial file's mutants waiting for any of its tests.
    const serialWaiting = new Map();
    let ms = 0;
    // Every serial file this invocation runs, whether or not a mutant waits
    // for it here now: which invocations run a file is what says it is
    // confined to one.
    for (const id of held) {
        if (serial.has(id) && work.tests[id] && !serialWaiting.has(work.tests[id].file))
            serialWaiting.set(work.tests[id].file, new Set());
    }
    for (const id of held) {
        const test = work.tests[id];
        let waiting = 0;
        for (const mutant of test?.queue ?? []) {
            const at = key(mutant);
            if (settledNow.has(at))
                continue;
            if (!claimed.has(at))
                claimed.set(at, new Set(entries(`${pass.round}/claims/${at}`)));
            if (claimed.get(at).has(key(id)))
                continue;
            waiting += 1;
            if (serial.has(id))
                serialWaiting.get(test.file).add(at);
        }
        if (!waiting)
            continue;
        const baselineMs = baselineMsOf(pass, id, test);
        ms += waiting * baselineMs;
        tests.push({ title: test.title ?? id, waiting, baselineMs, limitMs: limitOf(baselineMs, work.timeoutFactor) });
    }
    tests.sort((a, b) => b.waiting * b.baselineMs - a.waiting * a.baselineMs || a.title.localeCompare(b.title));
    const serialFiles = [...serialWaiting].map(([file, mutants]) => ({ file, mutants: mutants.size })).sort((a, b) => a.file.localeCompare(b.file));
    return { ms, tests: tests.slice(0, COSTLY_SHOWN), ...(serialFiles.length ? { serial: serialFiles } : {}) };
}

/**
 * Notes that an attempt runs, and whether another mutant's attempt runs
 * beside it in this invocation (its server): each attempt that starts looks
 * at those running, and marks them and itself, so of two that overlap one
 * sees the other.
 */
function startRunning(pass, testId, mutant) {
    const running = `${pass.round}/running/${invocation()}`;
    const mine = `${process.pid}-${key(testId)}`;
    writeJson(`${running}/${mine}`, { mutant, testId });
    let beside = false;
    for (const entry of entries(running)) {
        if (entry === mine || entry.endsWith(".draft") || !alive(Number(entry.split("-")[0])))
            continue;
        const other = readJsonOr(`${running}/${entry}`, undefined);
        if (!other || other.mutant === mutant || (other.mutant === "-" && mutant === "-"))
            continue;
        beside = true;
        mark(`${pass.round}/beside/${invocation()}-${key(other.testId)}`);
    }
    return { running: `${running}/${mine}`, beside };
}

/** Each held attempt's own setter of its timeout, past the hold (`watchStall`). */
const rawTimeouts = new WeakMap();
/**
 * Holds a mutant attempt to its time limit (`timeout`, from the test's
 * start): the test's own `test.setTimeout()` and `test.slow()` may shorten
 * it, never lengthen it. Its baseline ran with them, so its time already
 * says how long they let it take.
 */
function holdTimeout(testInfo, timeout) {
    const setTimeout = testInfo.setTimeout.bind(testInfo);
    rawTimeouts.set(testInfo, setTimeout);
    setTimeout(timeout);
    testInfo.setTimeout = (asked) => setTimeout(asked > 0 ? Math.min(asked, timeout) : timeout);
    // `test.slow()` in a test's body (Playwright's own modifier): it
    // triples the time, which is held to the limit again.
    const modifier = testInfo._modifier;
    if (typeof modifier !== "function")
        return;
    testInfo._modifier = function (type, ...rest) {
        const result = modifier.call(this, type, ...rest);
        if (type === "slow")
            setTimeout(Math.min(this.timeout, timeout));
        return result;
    };
}

/** What each copy of a serial group runs, by group and copy, as its first test to start took it. */
const groupClaims = new Map();

/**
 * The tests of a serial group the round runs, in their declared order: their
 * ids, from the titles the group declared in `file`.
 */
function membersOf(shape, group, file) {
    group.members ??= group.titles
        .map((title) => Object.keys(shape.tests).find((id) => shape.tests[id].title === title && realFile(shape.tests[id].file) === realFile(file)))
        .filter(Boolean);
    return group.members;
}

/**
 * What a copy of a serial group runs, decided once, by its first test to
 * start, for every test of the copy: `skip` (nothing left for it, or one of
 * its tests cannot be trusted here), a `control` (a kill or a cold failure
 * of one of its tests waits for one: the whole group runs without a mutant,
 * as the test ran with its predecessors' state), or one mutant (from its
 * tests' queues, in their order), which each of its tests runs with: in a
 * run of the mutated program its first test also runs it, and leaves the
 * state the next one meets.
 */
function groupClaim(pass, shape, group, testInfo) {
    const copy = withoutCopy(testInfo.titlePath).copy;
    const at = `${group.id}#${copy}`;
    if (groupClaims.has(at))
        return groupClaims.get(at);
    const members = membersOf(shape, group, specFile(testInfo));
    let claim = { kind: "skip" };
    const unreliable = (member) => entries(`${pass.round}/unreliable/${invocation()}/${key(member)}`).length >= CONTROL_FAILURES;
    if (members.length === 0 || members.some(unreliable))
        claim = { kind: "skip" };
    else if (!shape.everywhere && members.some((member) => needsControl(pass, member)))
        claim = members.some((member) => workLeft(pass, member)) ? { kind: "control" } : { kind: "skip" };
    // A test that fails without a mutant leaves its group's state unknown.
    else if (!members.some((member) => baselineOf(pass, member) === "failed")) {
        const only = shape.batch ? invocationMutant(pass) ?? null : undefined;
        let id;
        for (const member of members) {
            id = only === undefined ? takeRetry(pass, member) : undefined;
            if (id)
                break;
        }
        const copiesLeft = (group.copies ?? 1) - 1 - copy;
        for (const member of members) {
            if (id)
                break;
            const limitMs = limitOf(baselineMsOf(pass, member, shape.tests[member]), shape.timeoutFactor);
            const freshOnly = !shape.everywhere && only === undefined && spreadOnly(pass, shape.tests[member].file);
            id = takeJob(pass, shape, member, only, limitMs, copiesLeft, freshOnly);
        }
        if (id) {
            const entry = mutantOf(pass, id);
            // Its other candidates in the group run it here too.
            for (const member of members) {
                if (entry.tests.includes(member))
                    mark(claimPath(pass, id, member));
            }
            claim = { kind: "mutant", id, mutant: entry.mutant };
        }
    }
    groupClaims.set(at, claim);
    return claim;
}

/**
 * The attempt of a serial group's test in a copy whose claim is `claim`:
 * none (`skip`), its baseline or a control, or the copy's mutant, with this
 * test's time limit. A test of the group that is no candidate of the mutant
 * runs it all the same (a `bystander`): the tests after it meet the state it
 * leaves; it fails only for the mutant's doing, and then kills it as any
 * test does, confirmed by a control of the group.
 */
function groupAttempt(pass, shape, claim, original, test, configured) {
    if (claim.kind === "skip")
        return undefined;
    if (claim.kind === "control")
        return shape.baselines && baselineOf(pass, original) === undefined
            ? { kind: "baseline", id: null, mutant: "-" }
            : { kind: "control", id: null, mutant: "-" };
    const baselineMs = baselineMsOf(pass, original, test);
    const derived = limitOf(baselineMs, shape.timeoutFactor);
    const limitMs = configured > 0 ? Math.min(derived, configured) : derived;
    const cold = !shape.everywhere && !warm(pass, original);
    const bystander = !mutantOf(pass, claim.id).tests.includes(original);
    return { kind: "mutant", id: claim.id, mutant: claim.mutant, baselineMs, limitMs, timeoutFactor: shape.timeoutFactor, ...(cold ? { cold } : {}), ...(bystander ? { bystander } : {}) };
}

// The CLI marks the stop before it takes down browsers and servers.
// The round's judge checks this too, but workers can write verdicts
// immediately, before the judge ever sees their attempts.
function stopping(pass) {
    return existsSync(resolve(dirname(pass.resultsPath), "stopped-at"));
}

/**
 * What this copy of a test does: `undefined` outside strong mode, `null` to
 * skip, else its attempt: a control (no mutant, `-`) or the mutant it took
 * (`file#index`), and its time limit. A file whose tests the measured run
 * never ran side by side runs one at a time here too.
 */
export async function strongClaim(testInfo) {
    const pass = strongPass();
    if (!pass)
        return undefined;
    if (stopping(pass))
        return null;
    const started = Date.now();
    const shape = loadWorker(pass);
    // A project others start from runs as it is.
    if (shape.setupProjects.includes(testInfo.project.name))
        return undefined;
    const original = await originalTestId(pass, testInfo);
    const test = original && shape.tests[original];
    const group = groupOf(specFile(testInfo), testInfo.title);
    // A test of a serial group that no mutant needs still runs, as it is:
    // the tests after it lean on what it leaves.
    if (!test)
        return group ? undefined : null;
    const configured = testInfo.timeout;
    // Waiting is not the test's time.
    testInfo.setTimeout(0);
    const unreliable = `${pass.round}/unreliable/${invocation()}/${key(original)}`;
    if (!group && entries(unreliable).length >= CONTROL_FAILURES)
        return null;
    let attempt;
    if (group) {
        attempt = groupAttempt(pass, shape, groupClaim(pass, shape, group, testInfo), original, test, configured);
        if (!attempt)
            return null;
        if (attempt.kind === "mutant") {
            mark(`${pass.round}/inflight/${key(attempt.id)}`);
            writeFileSync(`${pass.round}/inflight/${key(attempt.id)}/${process.pid}-${key(playwrightTestId(testInfo.testId))}`, String(Date.now()));
        }
    }
    else if (!shape.everywhere && needsControl(pass, original)) {
        // The test's first run in this invocation, the first since it failed
        // here, or the first since a kill here: without a mutant, the
        // round's baseline or a kill's control.
        if (!workLeft(pass, original))
            return null;
        attempt = shape.baselines && baselineOf(pass, original) === undefined
            ? { kind: "baseline", id: null, mutant: "-" }
            : { kind: "control", id: null, mutant: "-" };
    }
    else {
        // A later round's test that failed without any mutant in the main one.
        if (baselineOf(pass, original) === "failed")
            return null;
        const baselineMs = baselineMsOf(pass, original, test);
        const derived = limitOf(baselineMs, shape.timeoutFactor);
        // The test's own timeout, where shorter, ends it first anyway.
        const limitMs = configured > 0 ? Math.min(derived, configured) : derived;
        // This copy's number, and the test's copies after it in this
        // invocation: what a copy that waits a sweep may spend.
        const copy = withoutCopy(testInfo.titlePath).copy;
        const copiesLeft = copiesOf(specFile(testInfo), testInfo.title) - 1 - copy;
        const only = shape.batch ? invocationMutant(pass) ?? null : undefined;
        const again = only === undefined ? takeRetry(pass, original) : undefined;
        const freshOnly = !shape.everywhere && only === undefined && spreadOnly(pass, test.file);
        const id = again ?? takeJob(pass, shape, original, only, limitMs, copiesLeft, freshOnly);
        if (!id)
            return null;
        const entry = mutantOf(pass, id);
        // Cold: no run of the test passed on this server yet, with or
        // without a mutant. Its failure may be the server's first request
        // to a page, not the mutant's: it is tried again once a control has
        // passed.
        const cold = !shape.everywhere && !warm(pass, original);
        if (cold && again === undefined && copiesLeft >= 1 && fresh(pass, id, entry)) {
            // A mutant no candidate let live yet is as likely as not to fail
            // its first (its cheapest likely killer): a failure there, cold,
            // would run it twice. The test runs without it first, and takes
            // it next (`takeRetry`), where a copy is left for that.
            mark(retryPath(pass, invocation(), original, id));
            writeJson(`${retryPath(pass, invocation(), original, id)}/id`, id);
            attempt = shape.baselines && baselineOf(pass, original) === undefined
                ? { kind: "baseline", id: null, mutant: "-" }
                : { kind: "control", id: null, mutant: "-" };
        }
        else {
            attempt = { kind: "mutant", id, mutant: entry.mutant, baselineMs, limitMs, timeoutFactor: shape.timeoutFactor, ...(cold ? { cold } : {}) };
            mark(`${pass.round}/inflight/${key(id)}`);
            writeFileSync(`${pass.round}/inflight/${key(id)}/${process.pid}-${key(playwrightTestId(testInfo.testId))}`, String(Date.now()));
        }
    }
    const lock = shape.concurrency.workers !== 1 && shape.concurrency.serialFiles.includes(test.file)
        ? await lockFile(pass, test.file)
        : undefined;
    // The test's time from here: a mutant's its limit, which ends whatever
    // the test waits on there (an action, an `expect` with a timeout of its
    // own); a control's, the baseline's above all, as configured.
    if (attempt.kind === "mutant")
        holdTimeout(testInfo, Date.now() - started + attempt.limitMs);
    else if (configured > 0)
        testInfo.setTimeout(Date.now() - started + configured);
    const { running, beside } = startRunning(pass, playwrightTestId(testInfo.testId), attempt.mutant);
    const startedAt = Date.now();
    const claimed = {
        original,
        title: test.title,
        testId: playwrightTestId(testInfo.testId),
        invocation: invocation(),
        worker: process.pid,
        kind: attempt.kind,
        id: attempt.id,
        mutant: attempt.mutant,
        // A mutant's: when its limit ends it, and when its claim began,
        // which the test's timeout counts from (`watchStall`).
        ...(attempt.kind === "mutant" ? { baselineMs: attempt.baselineMs, limitMs: attempt.limitMs, timeoutFactor: attempt.timeoutFactor, limitAt: startedAt + attempt.limitMs, claimedAt: started, testTimeoutMs: configured, ...(attempt.cold ? { cold: true } : {}) } : {}),
        startedAt,
        lock,
        running,
        besideAtStart: beside,
    };
    writeJson(attemptPath(pass, invocation(), playwrightTestId(testInfo.testId)), claimed);
    return claimed;
}

const TEST_TIMEOUT = /Test timeout of \d+ms exceeded/;

export function stripAnsi(text) {
    return String(text).replace(/\u001b\[[0-9;]*m/g, "");
}

/** An error's message, on one line, short enough to keep. */
export function firstWords(message) {
    const text = stripAnsi(message ?? "").replace(/\s+/g, " ").trim();
    return text.length > 300 ? `${text.slice(0, 299)}…` : text;
}

/**
 * How an attempt ended, from its errors: `passed`, `failed` (an assertion or
 * an action failed, or the test threw), `timed-out` (its time ran out first:
 * Playwright's timeout, or an `expect` it cut short, which says so, came
 * before any other error; what failed after it failed for it), or
 * `skipped`; and why it failed.
 */
export function outcomeOf(status, errors) {
    const timeout = (error) => TEST_TIMEOUT.test(stripAnsi(error?.message ?? ""));
    const reported = errors.find((error) => !timeout(error)) ?? errors[0];
    const message = reported ? firstWords(reported.message ?? reported.value) : undefined;
    if (status === "passed")
        return { outcome: "passed" };
    if (status === "skipped")
        return { outcome: "skipped" };
    // Stopped from outside (the budget, a signal): it neither passed nor
    // failed, and settles nothing.
    if (status === "interrupted")
        return { outcome: "interrupted" };
    if (errors.length > 0 && timeout(errors[0]))
        return { outcome: "timed-out", message };
    return { outcome: "failed", message };
}

/** Writes a mutant's verdict into the results as soon as it is known, once. */
export function giveVerdict(pass, record) {
    if (!mark(`${pass.shared}/verdicts/${key(record.id)}`))
        return false;
    appendFileSync(pass.resultsPath, `${JSON.stringify(record)}\n`);
    return true;
}

/** The candidate tests of a mutant that passed with it. */
function passedWith(pass, id) {
    return new Set(entries(`${pass.round}/passed/${key(id)}`));
}

/**
 * The mutants an attempt ran on its server, in work one of its requests set
 * off (`noteRequestHit` in runtime.mjs): their switches, `file#index`.
 */
export function ranByRequests(pass) {
    const ran = new Set();
    const path = `${pass.resultsPath}.reached.jsonl`;
    if (!existsSync(path))
        return ran;
    for (const line of readFileSync(path, "utf8").split("\n")) {
        try {
            ran.add(JSON.parse(line).mutant);
        }
        catch {
            // A line a process was still writing, or none.
        }
    }
    return ran;
}

/**
 * Whether a survivor of a shared server is in doubt: its candidates' servers
 * ran its code when measured, and no attempt of it ran it here. The request
 * that reached its code did not carry the attempt's mutant (`unreached`): its
 * verdict is the one it gets alone, with the server started with it.
 */
export function unreached(kind, entry, ran) {
    return kind !== "alone" && entry.serverRan === true && !ran.has(entry.mutant);
}

/** A mutant every candidate test lets live, now that one more passed with it: its verdict. */
function surviveIfDone(pass, id) {
    if (settled(pass, id) || existsSync(`${pass.round}/confirm/${key(id)}`) || existsSync(`${pass.round}/doubt/${key(id)}`))
        return;
    const entry = mutantOf(pass, id);
    // The round's judge sends it to run alone.
    if (unreached(loadWorker(pass).kind, entry, ranByRequests(pass)))
        return;
    const passed = passedWith(pass, id);
    // Every candidate passed with it: one that failed without it is left to
    // the round's judge, once its controls are all known.
    if (!entry.tests.every((test) => passed.has(key(test))))
        return;
    const ran = entry.tests.length;
    giveVerdict(pass, entry.unrun
        ? { id, status: "error", reason: `no Playwright test killed it, and ${entry.unrun}`, tests: ran, durationMs: 0 }
        : { id, status: "survived", ...(entry.reason ? { reason: reasonOf(loadWorker(pass).kind, entry.reason) } : {}), tests: ran, durationMs: 0 });
}

export const WHY = {
    "background": "its code ran in server work no request was waiting for",
    "module-level": "it is a server module's top-level code",
    "by-time": "its code ran for a request that named no test",
    "unfinished": "not every candidate test ran in the shared pass",
    "unfinished-twice": "not every candidate test ran in two rounds of tests side by side",
    "confirm": "a test killed it beside other mutants' attempts",
    "doubt": "the test that killed it failed without it too, on the same server",
    "unreached": "its candidates passed on the shared server, yet no attempt of theirs ran it there: the requests that reached its code did not carry their test's mutant",
};
export const EVERYWHERE = ["background", "module-level", "by-time", "unreached"];

/** What a verdict from a later round says of it. */
export function reasonOf(kind, reason) {
    if (kind === "alone")
        return `ran alone${EVERYWHERE.includes(reason) ? ", with the server started with it switched on" : ""}: ${WHY[reason] ?? reason}`;
    if (kind === "serial")
        return `ran one test at a time: ${WHY[reason] ?? reason}`;
    return undefined;
}

/**
 * The attempt's end: its outcome kept, and what it settles. A control that
 * passes confirms the kills before it on this server; one that fails puts
 * them in doubt. A mutated attempt that fails kills its mutant (confirmed by
 * the test's next control, where the round has controls); one that passes
 * may be its mutant's last candidate. `details` says what the fixture saw:
 * the attempt's id and whether its page said the mutant ran away.
 */
export function strongFinish(testInfo, claimed, details) {
    const pass = strongPass();
    if (!pass || !claimed)
        return;
    const { outcome, message } = outcomeOf(testInfo.status, testInfo.errors ?? []);
    settleAttempt(pass, { ...claimed, ...details, outcome, message });
}

/**
 * What an attempt that ended settles: the fixture's, or the reporter's for
 * an attempt whose worker ended before its fixture could (a mutant that
 * crashed it).
 */
export function settleAttempt(pass, attempt) {
    rmSync(attempt.running, { force: true });
    if (attempt.lock)
        rmSync(attempt.lock, { recursive: true, force: true });
    const beside = attempt.besideAtStart || existsSync(`${pass.round}/beside/${attempt.invocation}-${key(attempt.testId)}`);
    const ended = { ...attempt, beside, endedAt: Date.now() };
    if (attempt.kind === "mutant")
        rmSync(`${pass.round}/inflight/${key(attempt.id)}/${attempt.worker}-${key(attempt.testId)}`, { force: true });
    if (stopping(pass))
        ended.outcome = "interrupted";
    writeJson(attemptPath(pass, attempt.invocation, attempt.testId), ended);
    if (ended.outcome === "interrupted")
        return ended;
    const test = attempt.original;
    const shape = loadWorker(pass);
    if (attempt.kind !== "mutant") {
        settleControl(pass, ended, shape);
        return ended;
    }
    const entry = mutantOf(pass, attempt.id);
    const verdict = (status, reason) => ({ id: attempt.id, status, killedBy: test, reason: `${reason}${suffix(shape, entry)}`, tests: 1, durationMs: ended.endedAt - ended.startedAt });
    if (attempt.pageTimeout === true) {
        mark(`${pass.round}/killed/${key(attempt.id)}`);
        giveVerdict(pass, verdict("timeout", "evaluated past its hit limit"));
        return ended;
    }
    if (ended.outcome === "passed") {
        mark(`${pass.round}/passed/${key(attempt.id)}/${key(test)}`);
        mark(`${pass.round}/warm/${attempt.invocation}/${key(test)}`);
        // One mutant an invocation: a survivor waits for the judge, who
        // knows whether its server ran it.
        if (!shape.batch)
            surviveIfDone(pass, attempt.id);
        return ended;
    }
    if (ended.outcome !== "failed" && ended.outcome !== "timed-out")
        return ended;
    // A cold attempt's failure (no run of the test without a mutant had
    // passed on this server before it): the next control says whether the
    // test passes here at all, and the mutant runs it again after, warm. It
    // decides nothing itself; meanwhile no other copy takes the mutant.
    if (attempt.cold && !shape.everywhere) {
        mark(heldPath(pass, attempt.id, test));
        writeJson(`${pass.round}/pending/${attempt.invocation}/${key(test)}/${key(attempt.id)}`, { id: attempt.id, test, cold: true, endedAt: ended.endedAt });
        return ended;
    }
    // A kill, or a timeout (it ran out of its limit): no other copy takes
    // the mutant now, and either is confirmed alike.
    const { status, reason } = verdictOf(ended);
    mark(`${pass.round}/killed/${key(attempt.id)}`);
    if (beside)
        mark(`${pass.round}/confirm/${key(attempt.id)}`);
    else if (shape.everywhere)
        giveVerdict(pass, verdict(status, reason));
    else {
        // Confirmed by the test's next control on this server.
        writeJson(`${pass.round}/pending/${attempt.invocation}/${key(test)}/${key(attempt.id)}`, { id: attempt.id, test, status, message: reason, endedAt: ended.endedAt, durationMs: ended.endedAt - ended.startedAt });
    }
    return ended;
}

/** A mutant attempt that failed or ran out of its limit: its verdict's status and reason. */
export function verdictOf(attempt) {
    if (attempt.outcome === "timed-out")
        return { status: "timeout", reason: limitReason(attempt) };
    return { status: "killed", reason: attempt.message ?? "the test failed" };
}

function suffix(shape, entry) {
    const said = reasonOf(shape.kind, entry.reason);
    return said ? `; ${said}` : "";
}

/**
 * A run with no mutant: the test's baseline (the first in a main round), or
 * a control after a kill. Passing, it lets the test take mutants in this
 * invocation and confirms the kills before it on this server; failing, it
 * puts them in doubt, and a test that fails so twice in an invocation is not
 * run there again.
 */
function settleControl(pass, ended, shape) {
    const test = ended.original;
    const passed = ended.outcome === "passed";
    if (ended.kind === "baseline" || shape.baselines) {
        // A test passes without a mutant once a control passed; it fails
        // without one where none did.
        if (passed)
            writeJson(`${pass.shared}/baseline/${key(test)}`, "passed");
        else if (ended.outcome !== "skipped" && baselineOf(pass, test) === undefined)
            writeJson(`${pass.shared}/baseline/${key(test)}`, "failed");
    }
    const pending = `${pass.round}/pending/${ended.invocation}/${key(test)}`;
    for (const name of entries(pending)) {
        const kill = readJsonOr(`${pending}/${name}`, undefined);
        // A kill that ended after this control started waits for the next.
        if (!kill || kill.endedAt > ended.startedAt)
            continue;
        rmSync(`${pending}/${name}`, { force: true });
        if (kill.cold) {
            // Its test runs it again (`takeJob`), after this control: warm,
            // or where the test fails here without any mutant.
            mark(retryPath(pass, ended.invocation, test, kill.id));
            writeJson(`${retryPath(pass, ended.invocation, test, kill.id)}/id`, kill.id);
            rmSync(heldPath(pass, kill.id, test), { recursive: true, force: true });
            continue;
        }
        if (passed && !ended.beside) {
            const entry = mutantOf(pass, kill.id);
            giveVerdict(pass, { id: kill.id, status: kill.status, killedBy: kill.test, reason: `${kill.message}${suffix(shape, entry)}`, tests: 1, durationMs: kill.durationMs });
        }
        else
            mark(`${pass.round}/doubt/${key(kill.id)}`);
    }
    if (passed) {
        mark(readyPath(pass, ended.invocation, test));
        // Its time, for its mutants' limits.
        mark(`${pass.shared}/durations/${key(test)}`);
        writeFileSync(`${pass.shared}/durations/${key(test)}/${ended.worker}-${ended.endedAt - ended.startedAt}`, "");
        return;
    }
    if (ended.outcome === "skipped")
        return;
    rmSync(readyPath(pass, ended.invocation, test), { recursive: true, force: true });
    mark(`${pass.round}/unreliable/${ended.invocation}/${key(test)}`);
    writeFileSync(`${pass.round}/unreliable/${ended.invocation}/${key(test)}/${ended.worker}-${Date.now()}`, "");
}

/**
 * Whether the attempt's mutant ran in this worker's own process: code the
 * test itself runs, in a process the strong pass otherwise keeps. Such a
 * worker is not used again.
 */
export function ranInWorker(claimed, attemptId) {
    if (!claimed || claimed.kind !== "mutant")
        return false;
    const strong = globalThis[Symbol.for("supercov.strongMutation")];
    return Boolean(strong?.requestHits?.get?.(`${attemptId}\0${claimed.mutant}`));
}

/**
 * Whether a mutant attempt that failed keeps its worker for the next copy:
 * Playwright ends a worker after a test fails, to start the next test in a
 * new one with a new browser, and on a large app's e2e suite a failed
 * attempt was one in seven. The failure is the mutant's, in the app it was
 * switched on in, and the worker's process ran none of it (`ranInWorker`),
 * so the worker is as before. An attempt that ran out of time (or that the
 * pass ended as stalled) ends its worker, as Playwright would: its test's
 * body may still be running, and nothing stops it. On Rallly a stalled
 * attempt's `expect().toPass()` went on clicking and filling the page its
 * serial describe shares, under the next copies, and three of its controls
 * then failed without a mutant. The attempt is marked as
 * expected to end so (`expectedStatus`), which Playwright reads after the
 * test's fixtures are torn down; its verdict is read from its status, as
 * before. A control that fails (no mutant) still ends its worker, and so
 * does an attempt whose mutant ran in the worker's own process. A kill is
 * confirmed by its test's next control on the same server, as before: a
 * worker the failure did leave unfit fails that control, and puts the kill
 * in doubt.
 */
export function keepsWorker(claimed, ranHere, status) {
    return claimed?.kind === "mutant" && !ranHere && status === "failed";
}

/**
 * Switches a document's mutant on before its scripts run: an init script.
 * Every copy of the runtime in the page reads the state from here.
 */
export function activatePageMutant({ file, index, marker }) {
    const stateKey = Symbol.for("supercov.strongMutation");
    let strong = globalThis[stateKey];
    if (strong === undefined) {
        strong = { slots: new Map(), file: undefined, index: -1, hits: 0, limit: 1e6 };
        Object.defineProperty(globalThis, stateKey, { value: strong, configurable: true });
    }
    const previous = strong.slots.get(strong.file);
    if (previous !== undefined)
        previous.a = -1;
    strong.file = file;
    strong.index = index;
    strong.hits = 0;
    const slot = strong.slots.get(file);
    if (slot !== undefined)
        slot.a = index;
    strong.onTimeout = () => {
        try {
            console.error(marker);
        }
        catch {
            // A page that replaced its console.
        }
    };
}
