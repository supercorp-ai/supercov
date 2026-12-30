"use strict";
const { askBuiltin, builtin, heldFile, maps, part, pathOf } = require("./processStart.cjs");
// Node's test runner takes `child_process`'s functions as it loads, so those
// are changed first, as they are when the program asks for `node:test`.
askBuiltin("test");
const { AsyncLocalStorage } = require("node:async_hooks");
const native = require("node:test");
const { pathToFileURL } = require("node:url");
const vm = require("node:vm");
const { beginBufferedServerEvidence, coverageCarrier, flushBufferedServerEvidence, followNodeTests, takeNodeAssertionPhases, withCoverageCarrier, withStackRoom, } = require("./runtime.mjs");
const { inTheCheckout, registeredAs, registrationLocation, runnerExecutionScope, stackAsWritten, writeRunnerEvidence, } = require("./runnerEvidence.cjs");
const { strongJob } = require("./strongJob.cjs");

followNodeTests();

// Milliseconds, by a clock taken before a test can replace it. Reading the
// global `performance` would load all of `node:perf_hooks` in every process.
const { hrtime, nextTick } = process;
const promiseOf = Promise.resolve.bind(Promise);
function clock() {
    const [seconds, nanoseconds] = hrtime();
    return seconds * 1e3 + nanoseconds / 1e6;
}
function callbackIndex(args) {
    for (let index = args.length - 1; index >= 0; index -= 1)
        if (typeof args[index] === "function")
            return index;
    return -1;
}
// By this one's name `tellsAll` (runnerEvidence.cjs) knows the frame below a
// test's or a suite's.
function callBody(callback, receiver, args) {
    return Reflect.apply(callback, receiver, args);
}
function testName(args, callback) {
    return typeof args[0] === "string" ? args[0] : callback.name || "anonymous test";
}
function testOptions(args, index) {
    const candidate = args.slice(0, index).find((value) => value && typeof value === "object" && !Array.isArray(value));
    return candidate;
}
// node:test derives a test's reported location from the direct caller of the
// registration call, and the adapter is that caller: every failing test
// reported "test at .../nodeTest.cjs". A compiled trampoline carrying the
// user's call site as its script origin registers the test instead, so the
// runner sees the location a direct call would have produced. The padded
// second line puts the call expression at the user's exact line and column.
const registrationCalls = new Map();
function compiledCall(filename, source, parameters, lineOffset) {
    try {
        return vm.compileFunction(source, [...parameters, "original", "args"], { filename, lineOffset });
    }
    catch {
        return undefined;
    }
}
// Where a file's text may register a test. What it finds that registers none
// is never called, and what it does not find is compiled when it is.
const REGISTRATIONS = /\b(?:describe|expectFailure|it|only|skip|suite|test|todo)\(/g;
// One trampoline for all of them: V8 takes about as long to make it as it
// takes for the one call of the trampoline for one.
function compileRegistrations(filename, calls) {
    // An ES module is held by its URL.
    const { code } = heldFile(filename) ?? heldFile(pathToFileURL(filename).href) ?? {};
    if (code === undefined)
        return;
    const places = [];
    let source = "switch (place) {";
    let line = 1;
    let start = 0;
    for (const { index } of code.matchAll(REGISTRATIONS)) {
        const last = line;
        for (let end = code.indexOf("\n", start); end !== -1 && end < index; end = code.indexOf("\n", start)) {
            line += 1;
            start = end + 1;
        }
        if (line === last)
            continue;
        source += `case ${places.length}: return (${"\n".repeat(line - last)}${" ".repeat(index - start)}original(...args));`;
        places.push(`${line}:${index - start + 1}`);
    }
    const call = compiledCall(filename, `${source}}`, ["place"], 0);
    if (call !== undefined)
        for (const [index, place] of places.entries())
            calls.set(place, calls.get(place) ?? ((original, args) => call(index, original, args)));
}
function registrationAt({ file, line, column }) {
    if (!file || line === undefined || column === undefined || line < 2)
        return undefined;
    const filename = pathOf(file) ?? file;
    let calls = registrationCalls.get(filename);
    if (calls === undefined)
        registrationCalls.set(filename, calls = new Map());
    const place = `${line}:${column}`;
    // A file that registers from a third place registers from many.
    if (!calls.has(place) && calls.size === 2)
        compileRegistrations(filename, calls);
    if (!calls.has(place))
        calls.set(place, compiledCall(filename, `return (\n${" ".repeat(Math.max(0, column - 1))}original(...args));`, [], line - 2));
    return calls.get(place);
}
// A failing test's stack was captured while Supercov's wrappers were on the
// call path and while the code ran inside the mirrored workspace. Neither is
// part of the user's program: drop adapter frames and map workspace paths
// back to the source project so the report matches an uninstrumented run.
const restoredErrors = new WeakSet();
function restoreUserError(error, depth = 0) {
    if (depth > 4 ||
        !error ||
        typeof error !== "object" ||
        restoredErrors.has(error))
        return error;
    restoredErrors.add(error);
    try {
        if (typeof error.stack === "string")
            error.stack = stackAsWritten(error.stack);
        if (typeof error.message === "string")
            error.message = inTheCheckout(error.message);
    }
    catch {
        // Frozen or accessor-backed errors keep their original form.
    }
    try {
        restoreUserError(error.cause, depth + 1);
        if (Array.isArray(error.errors))
            for (const aggregated of error.errors)
                restoreUserError(aggregated, depth + 1);
    }
    catch {
        // A throwing accessor never replaces the user's error.
    }
    return error;
}
// The describe/suite blocks a test is registered in: their names, outermost
// first, what they mark the tests in them as, and the one file of the
// project's that led to them, where one did. A test is named by them as
// Vitest, Jest and Playwright name theirs, so two tests with one name in
// different suites stay apart, and `tests affected --names` gives what
// --test-name-pattern matches. A store rather than a stack: an async suite
// registers tests after it awaits.
const suites = new AsyncLocalStorage();
// The tests whose bodies have started, by their scope and by their context.
const started = new WeakMap();
/** The test whose code is running, or else the suite, where there is either. */
const enclosing = () => started.get(coverageCarrier().scope) ?? suites.getStore();
// A suite marked todo or skip marks every test inside it, as node:test counts
// them: `describe.todo` tests run, and are todo whatever they do.
const MARKS = { skip: "skipped", todo: "todo" };
// `test.skip` and the like, each a registration of its own.
const VARIANTS = ["skip", "todo", "only", "expectFailure"];
function markOf(options, mark) {
    if (mark === "skipped" || options?.skip)
        return "skipped";
    if (mark === "todo" || options?.todo)
        return "todo";
    return undefined;
}
function suiteName(args, callback) {
    return typeof args[0] === "string" ? args[0] : callback.name || "<anonymous>";
}
function wrappedSuite(original, mark) {
    const wrapped = function supercovNodeSuite(...args) {
        const index = callbackIndex(args);
        if (index < 0)
            return Reflect.apply(original, this, args);
        const callback = args[index];
        const outer = suites.getStore();
        const around = enclosing();
        const { caller, only } = registrationLocation(supercovNodeSuite, around?.only);
        const suite = {
            path: [...(outer?.path ?? []), suiteName(args, callback)],
            mark: outer?.mark ?? markOf(testOptions(args, index), mark),
            only,
        };
        if (around)
            around.goesOn = true;
        const next = [...args];
        next[index] = function supercovNodeSuiteCallback(...callbackArgs) {
            return suites.run(suite, () => callBody(callback, this, callbackArgs));
        };
        // node:test reports a suite at its direct caller, as it does a test.
        const registration = registrationAt(caller);
        if (registration)
            return registration(this === undefined ? original : original.bind(this), next);
        return Reflect.apply(original, this, next);
    };
    for (const property of VARIANTS) {
        const member = original[property];
        if (typeof member === "function")
            Object.defineProperty(wrapped, property, {
                configurable: true,
                enumerable: true,
                value: wrappedSuite(member, MARKS[property]),
            });
    }
    return wrapped;
}
// A test is over once its hooks have run, and nothing of Node's says so but
// what it does next: starting another test or a hook, or handing the event
// loop on. A hook of Supercov's own on each test said it too, and Node makes a
// whole test of a hook. So what the last test to finish recorded waits for
// that, and by then its context has the result Node gives it.
let finished;
let awaited = false;
function writeFinished() {
    const write = finished;
    finished = undefined;
    write?.();
}
function whenOver(write) {
    writeFinished();
    finished = write;
    if (awaited)
        return;
    awaited = true;
    nextTick(() => {
        awaited = false;
        writeFinished();
    });
}
// The tests that have started and are not over. Node gives up one whose time
// has run out, and one whose own hook throws, which keeps the rest of its
// hooks from running, Supercov's among them: it is written as the process ends.
const unfinished = new Set();
globalThis.__SUPERCOV_BUFFER_FLUSHERS__.add(() => {
    writeFinished();
    for (const { givenUp, write } of unfinished)
        if (givenUp())
            write();
});
// A failed t.assert.ok(value) needs the line of the call. Use Node's
// assert to read that line on failure. Calling the context's own method
// twice would count the assertion twice against t.plan().
const checked = new WeakSet();
function contextAssertions(assert) {
    if (!maps.holding || checked.has(assert))
        return assert;
    checked.add(assert);
    const ok = Object.getOwnPropertyDescriptor(assert, "ok");
    if (ok?.writable && typeof ok.value === "function" && ok.value.name === "ok") {
        assert.ok = new Proxy(ok.value, {
            apply: function contextOk(target, receiver, args) {
                try {
                    return Reflect.apply(target, receiver, args);
                }
                catch (error) {
                    if (args.length && !args[0] && args[1] == null && error?.generatedMessage) {
                        const text = part("./sourceMaps.cjs").assertionText(builtin("node:assert"), args[0], contextOk);
                        if (text !== undefined)
                            error.message = text;
                    }
                    if (args[1] !== error && error?.code === "ERR_ASSERTION")
                        Error.captureStackTrace(error, contextOk);
                    throw error;
                }
            },
        });
    }
    else
        for (const file of maps.held.values())
            part("./moduleHooks.cjs").beforeNodeAsserts(file);
    return assert;
}
// What a test does through its context is seen on the class all contexts are
// of: the one a test is given, its `this` and `getTestContext()` are one.
// A context whose test has not started, as a beforeEach hook has it, is Node's.
let contextClass;
let addAfterHook;
function adaptContexts(context) {
    const prototype = Object.getPrototypeOf(context);
    if (prototype === contextClass)
        return;
    contextClass = prototype;
    addAfterHook = prototype.after;
    for (const name of Object.getOwnPropertyNames(prototype)) {
        const { value: native, get } = Object.getOwnPropertyDescriptor(prototype, name);
        const adapted = (member) => Object.defineProperty(prototype, name, { __proto__: null, ...member });
        // These are Node's own, which a measured file may call.
        if (name === "assert" && get)
            adapted({ get() {
                    return contextAssertions(Reflect.apply(get, this, []));
                } });
        else if (typeof native !== "function" || ENDS_WITH_BODY.has(name))
            continue;
        else if (name === "test")
            adapted({ value: wrappedRegistration(native, true) });
        else if (["after", "before", "afterEach", "beforeEach"].includes(name))
            adapted({ value: restoringHook(native, name, true) });
        else
            adapted({ value(...args) {
                    const running = started.get(this);
                    if (running && MARKS[name])
                        running.status = MARKS[name];
                    else if (running)
                        running.goesOn = true;
                    return Reflect.apply(native, this, args);
                } });
    }
}
// Methods of a context that leave nothing to do after the test's body. One not
// known here does, as hooks, subtests and a plan it waits for do.
const ENDS_WITH_BODY = new Set(["constructor", "diagnostic", "log", "runOnly", "waitFor"]);
// Whether a hook was registered that runs after each test: such a test's time
// has the hook's in it.
let afterEachTest = false;
function wrappedRegistration(original, ofContext = false, forcedStatus = undefined) {
    const wrapped = function supercovNodeTest(...args) {
        const index = callbackIndex(args);
        // `test.todo("name")` and `it.todo("name")` have no body and are still
        // tests the runner counts.
        const callback = index < 0 ? {} : args[index];
        const parent = ofContext ? started.get(this) : undefined;
        const around = parent ?? enclosing();
        if (around)
            around.goesOn = true;
        const { caller, test: location, only } = registrationLocation(supercovNodeTest, around?.only);
        const register = (given) => {
            const registration = registrationAt(caller);
            return registration
                ? registration(this === undefined ? original : original.bind(this), given)
                : Reflect.apply(original, this, given);
        };
        if (ofContext && !parent)
            return register(args);
        const suite = suites.getStore();
        const identity = {
            runner: "node:test",
            name: parent
                ? testName(args, callback)
                : [...(suite?.path ?? []), testName(args, callback)].join(" > "),
            ...(parent ? { parent: parent.scope } : {}),
            ...location,
            // Source-map producers disagree about whether a call expression maps to
            // its first token or the first token on its source line. The line and
            // dynamic test name are stable across ahead-of-run and build-tool
            // transforms; the mapped column is not. Canonicalize it so the same test
            // keeps one identity when esbuild, Babel, SWC, or TypeScript rewrites it.
            ...(location.line === undefined ? {} : { column: 1 }),
        };
        // Allocate at registration, never callback completion: concurrent tests
        // can finish in any order. Count each source/name within its parent.
        if (!parent) {
            const counted = Symbol.for("supercov.nodeTestRegistrations");
            globalThis[counted] = (globalThis[counted] ?? 0) + 1;
        }
        const known = registeredAs(identity);
        identity.registrationOrdinal = known.count++;
        const scope = runnerExecutionScope(identity, known);
        const options = testOptions(args, index < 0 ? args.length : index);
        const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
        const marked = suite?.mark ?? markOf(options, forcedStatus);
        if (index < 0) {
            writeRunnerEvidence(identity, marked ?? "passed", scope, evidenceDirectory);
            return register(args);
        }
        // A strong pass's job runs its own tests; a subtest runs with its
        // parent, as it does without Supercov.
        const job = strongJob();
        if (job && !parent && !job.selects(identity.file, scope.testId)) {
            const skipped = [...args];
            skipped[index] = () => { };
            const at = skipped.findIndex((value, place) => place < index && value === options);
            if (at >= 0)
                skipped[at] = { ...options, skip: true };
            else
                skipped.splice(index, 0, { skip: true });
            return Reflect.apply(original, this, skipped);
        }
        if (marked)
            writeRunnerEvidence(identity, marked, scope, evidenceDirectory);
        const next = [...args];
        const execute = (context, done) => {
            writeFinished();
            // A test or its hooks may intentionally modify Supercov's public
            // environment while testing integrations. Keep this attempt's transport
            // destination fixed to the value present when the test was registered.
            beginBufferedServerEvidence(scope);
            // How long the test took, its t.after callbacks included: a
            // strong pass orders a mutant's test files and sets its limits
            // by it, and took every node:test test for 1 s without it.
            const begun = clock();
            const job = strongJob();
            // A strong pass's job stops at its first failure.
            if (job?.stopped && !marked) {
                writeRunnerEvidence(identity, "skipped", scope, evidenceDirectory);
                return context.skip();
            }
            const running = {
                scope,
                only,
                // A todo test runs, and stays todo whether its body passes or fails.
                status: marked ?? "passed",
                goesOn: options?.plan !== undefined,
                givenUp,
                write,
            };
            started.set(scope, running);
            started.set(context, running);
            unfinished.add(running);
            adaptContexts(context);
            function failed() {
                if (running.status !== "todo")
                    running.status = "failed";
            }
            // Only while it runs: Node aborts the signal of every test that is over.
            function givenUp() {
                const given = Boolean(context.error || context.signal?.aborted);
                if (given)
                    failed();
                return given;
            }
            function write(took) {
                unfinished.delete(running);
                let { status } = running;
                // Node fails a test after its body too, for a hook, a subtest
                // or a plan, and passes one that was expected to fail.
                // Before 20.12 and 21.7 its context does not say.
                if ((status === "passed" || status === "failed") && (context.passed || context.error))
                    status = context.passed ? "passed" : "failed";
                if (status === "failed")
                    job?.fail();
                const reached = flushBufferedServerEvidence(scope, Boolean(evidenceDirectory));
                writeRunnerEvidence(identity, status, scope, evidenceDirectory, takeNodeAssertionPhases(scope), reached, false, took);
            }
            let ended = false;
            const finishBody = () => {
                if (ended)
                    return;
                ended = true;
                const over = () => {
                    const took = clock() - begun;
                    whenOver(() => write(took));
                };
                // User t.after callbacks run after the body. Register last so
                // their assertions and cleanup probes are part of this attempt.
                // Node runs no more hooks of a test it has given up.
                if (!givenUp() && (running.goesOn || afterEachTest))
                    Reflect.apply(addAfterHook, context, [over]);
                else
                    over();
            };
            try {
                if (callback.length >= 2) {
                    const callbackDone = (error) => {
                        if (error) {
                            failed();
                            restoreUserError(error);
                        }
                        finishBody();
                        done?.(error);
                    };
                    return withStackRoom(() => withCoverageCarrier({ version: 1, scope }, () => callBody(callback, context, [context, callbackDone])));
                }
                const result = withStackRoom(() => withCoverageCarrier({ version: 1, scope }, () => callBody(callback, context, [context])));
                if (result && typeof result.then === "function")
                    return promiseOf(result).then((value) => {
                        finishBody();
                        return value;
                    }, (error) => {
                        failed();
                        finishBody();
                        throw restoreUserError(error);
                    });
                finishBody();
                return result;
            }
            catch (error) {
                failed();
                finishBody();
                throw restoreUserError(error);
            }
        };
        // node:test uses callback arity to distinguish promise/synchronous tests
        // from the legacy done-callback form. Preserve it exactly.
        next[index] = callback.length >= 2
            ? function supercovNodeTestDoneCallback(context, done) {
                return execute(context, done);
            }
            : function supercovNodeTestCallback(context) {
                return execute(context);
            };
        return register(next);
    };
    for (const property of VARIANTS) {
        const member = original[property];
        if (typeof member === "function")
            Object.defineProperty(wrapped, property, {
                configurable: true,
                enumerable: true,
                value: wrappedRegistration(member, ofContext, MARKS[property]),
            });
    }
    return wrapped;
}
// Shared hooks get their own setup scope. Their execution is visible but is
// never silently copied into every test. t.after and other per-test hooks are
// the test's whose context they are registered through.
function restoringHook(original, hookName, ofContext = false) {
    return function supercovNodeTestHook(...args) {
        const index = callbackIndex(args);
        const owned = ofContext ? started.get(this) : undefined;
        if (index < 0 || (ofContext && !owned)) return Reflect.apply(original, this, args);
        const scope = owned?.scope;
        const callback = args[index];
        const around = owned ?? enclosing();
        if (around)
            around.goesOn = true;
        if (hookName === "afterEach")
            afterEachTest = true;
        const { test: location } = registrationLocation(supercovNodeTestHook, around?.only);
        let invocation = 0;
        const execute = (receiver, context, done) => {
            writeFinished();
            const identity = { runner: "node:test", role: "setup", name: `[${hookName}] ${callback.name || "anonymous"}`,
                ...location, registrationOrdinal: invocation++ };
            const owner = scope ?? runnerExecutionScope(identity);
            const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
            if (!scope) beginBufferedServerEvidence(owner);
            let emitted = false;
            const finish = error => {
                if (scope || emitted) return;
                emitted = true;
                writeRunnerEvidence(identity, error ? "failed" : "passed", owner, evidenceDirectory,
                    takeNodeAssertionPhases(owner), flushBufferedServerEvidence(owner, Boolean(evidenceDirectory)));
            };
            try {
                const result = withCoverageCarrier({ version: 1, scope: owner }, () =>
                    callback.length >= 2 ? callback.call(receiver, context, error => {
                        finish(error);
                        done?.(error ? restoreUserError(error) : undefined);
                    }) : callback.call(receiver, context));
                if (callback.length >= 2) return result;
                if (result && typeof result.then === "function")
                    return promiseOf(result).then(value => { finish(); return value; },
                        error => { finish(error); throw restoreUserError(error); });
                finish();
                return result;
            } catch (error) { finish(error); throw restoreUserError(error); }
        };
        const next = [...args];
        next[index] = callback.length >= 2
            ? function supercovNodeTestHookDoneCallback(context, done) { return execute(this, context, done); }
            : function supercovNodeTestHookCallback(context) { return execute(this, context); };
        return Reflect.apply(original, this, next);
    };
}
const test = wrappedRegistration(native.test);
// node:test hangs its whole API off `test` (test.mock, test.describe,
// test.expectFailure, test.getTestContext...), and `require("node:test")` is
// `test`. What the adapter does not wrap stays the runtime's own, read as Node
// has it: `mock`, `snapshot` and `assert` are made when one first asks.
const adapted = {
    test,
    it: wrappedRegistration(native.it),
    describe: wrappedSuite(native.describe),
    // Node 18 has no `suite`.
    suite: native.suite && wrappedSuite(native.suite),
    before: restoringHook(native.before, "before"),
    after: restoringHook(native.after, "after"),
    beforeEach: restoringHook(native.beforeEach, "beforeEach"),
    afterEach: restoringHook(native.afterEach, "afterEach"),
};
for (const property of Object.keys(native.test)) {
    if (property in test && !(property in adapted))
        continue;
    Object.defineProperty(test, property, property in adapted
        ? { configurable: true, enumerable: true, writable: true, value: adapted[property] }
        : Object.getOwnPropertyDescriptor(native.test, property));
}

module.exports = test;
