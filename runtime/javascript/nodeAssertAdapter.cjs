"use strict";
const loose = require("node:assert");
const { relative, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { part } = require("./processStart.cjs");
const { withNodeAssertionPhase } = require("./runtime.mjs");
const ASSERTION_METHODS = new Set([
    "deepEqual",
    "deepStrictEqual",
    "doesNotMatch",
    "doesNotReject",
    "doesNotThrow",
    "equal",
    "fail",
    "ifError",
    "match",
    "notDeepEqual",
    "notDeepStrictEqual",
    "notEqual",
    "notStrictEqual",
    "ok",
    "partialDeepStrictEqual",
    "rejects",
    "strictEqual",
    "throws",
]);
function assertionSource(boundary) {
    // Omit our own frames by function identity, not basename: a user's helper
    // may itself be called runtime.mjs or nodeAssertAdapter.cjs. Never search
    // deeper for a plausible-looking caller when the immediate frame is opaque.
    // A loader may have transformed this file without composing source maps.
    // Qualify stack coordinates so they cannot masquerade as the original
    // source positions emitted by lexical probes and used for oracle matching.
    try {
        const place = calledFrom(boundary);
        if (!place)
            return undefined;
        const file = place.file.startsWith("file:") ? fileURLToPath(place.file) : place.file;
        const roots = [process.env.SUPERCOV_PROJECT_ROOT, process.env.SUPERCOV_SOURCE_PROJECT_ROOT, process.cwd()].filter(Boolean);
        for (const root of roots) {
            const path = relative(root, file);
            if (path !== ".." && !path.startsWith(`..${sep}`) && !/^(?:[A-Za-z]:|[\\/])/.test(path))
                return `runtime-stack:${path.split(sep).join("/")}:${place.line}:${place.column}`;
        }
        return `runtime-stack:${file.split(sep).join("/")}:${place.line}:${place.column}`;
    }
    catch {
        // Custom stack formatters must not change the user's assertion outcome.
        return undefined;
    }
}
function calledFrom(boundary) {
    const { framesAbove, placeOf } = part("./runnerEvidence.cjs");
    const sites = framesAbove(boundary, Math.min(Error.stackTraceLimit, 1));
    if (sites !== undefined)
        return sites.length > 0 ? placeOf(sites[0]) : undefined;
    const error = {};
    Error.captureStackTrace(error, boundary);
    if (typeof error.stack !== "string")
        return undefined;
    const entry = error.stack.split("\n")[1]?.trim();
    const match = entry && /(?:^at (?:async )?| \()((?:file:\/\/\/|\/|[A-Za-z]:[\\/]).*):(\d+):(\d+)\)?$/.exec(entry);
    return match ? { file: match[1], line: match[2], column: match[3] } : undefined;
}
function wrapAssertion(original, operation, run = Reflect.apply) {
    return new Proxy(original, {
        apply: function assertionApply(target, thisArgument, argumentsList) {
            return withNodeAssertionPhase(operation, () => assertionSource(assertionApply), () => run(target, thisArgument, argumentsList, assertionApply));
        },
    });
}
// A failed `assert(value)` says what was called, which Node reads where the
// function was called from: here (sourceMaps.cjs). Node's words go in as the
// author's would, or, where there are none, what Node says without them.
function truthy(target, thisArgument, argumentsList, above) {
    const [value, message] = argumentsList;
    if (value || argumentsList.length === 0 || (message !== undefined && message !== null))
        return Reflect.apply(target, thisArgument, argumentsList);
    const text = part("./sourceMaps.cjs").assertionText(target, value, above);
    if (text === undefined)
        throw new loose.AssertionError({ actual: value, expected: true, operator: "==", stackStartFn: above });
    try {
        return Reflect.apply(target, thisArgument, [value, text]);
    }
    catch (error) {
        error.generatedMessage = true;
        throw error;
    }
}
// `assert.match` and `assert.doesNotMatch` run one function of Node's, as
// `rejects` and `throws` do, and before the `Assert` class (22.19, 24.6) that
// tells them apart by the function on `assert` itself, which is the adapter's
// here: every `match` was judged as a `doesNotMatch`, and a missing rejection
// reported as a missing exception. `match` finds Node's own there while it
// runs; the others wait for a promise, so what they report is corrected.
const byIdentity = loose.Assert ? {} : {
    match(target, thisArgument, argumentsList) {
        const adapted = Reflect.getOwnPropertyDescriptor(loose, "match");
        Reflect.defineProperty(loose, "match", { ...adapted, value: target });
        try {
            return Reflect.apply(target, thisArgument, argumentsList);
        }
        finally {
            Reflect.defineProperty(loose, "match", adapted);
        }
    },
    rejects: ofRejection,
    doesNotReject: ofRejection,
};
async function ofRejection(target, thisArgument, argumentsList) {
    try {
        return await Reflect.apply(target, thisArgument, argumentsList);
    }
    catch (error) {
        if (error instanceof loose.AssertionError && error.operator === target.name)
            for (const text of ["stack", "message"])
                error[text] = error[text].replace(/(?<=Missing expected |Got unwanted )exception/, "rejection");
        throw error;
    }
}
function wrapAssertInstance(instance, operation) {
    const cache = new Map();
    return new Proxy(instance, {
        get(target, property, receiver) {
            const value = Reflect.get(target, property, receiver);
            if (typeof value !== "function" || !ASSERTION_METHODS.has(String(property)))
                return value;
            const existing = cache.get(property);
            if (existing)
                return existing;
            const wrapped = wrapAssertion(value.bind(target), `${operation}.${String(property)}`, property === "ok" ? truthy : undefined);
            cache.set(property, wrapped);
            return wrapped;
        },
    });
}
function wrappedAssertConstructor(original, operation) {
    return new Proxy(original, {
        construct(target, argumentsList, newTarget) {
            return wrapAssertInstance(Reflect.construct(target, argumentsList, newTarget), operation);
        },
    });
}
function createNodeAssertAdapter(native, moduleName) {
    const adapter = wrapAssertion(native, `${moduleName}.ok`, truthy);
    const nativeRecord = native;
    for (const property of Reflect.ownKeys(nativeRecord)) {
        if (["name", "length", "prototype", "arguments", "caller"].includes(String(property)))
            continue;
        const descriptor = Reflect.getOwnPropertyDescriptor(nativeRecord, property);
        if (!descriptor)
            continue;
        let value = descriptor.value;
        if (typeof value === "function" && ASSERTION_METHODS.has(String(property)))
            value = wrapAssertion(value, `${moduleName}.${String(property)}`, property === "ok" ? truthy : byIdentity[property]);
        else if (property === "Assert" && typeof value === "function")
            value = wrappedAssertConstructor(value, `${moduleName}.Assert`);
        try {
            Reflect.defineProperty(adapter, property, {
                ...descriptor,
                value,
            });
        }
        catch {
            // Exotic builtin descriptors are not required for assertion dispatch.
        }
    }
    return adapter;
}
function setStrictAssertAdapter(adapter, strict) {
    Reflect.defineProperty(adapter, "strict", {
        configurable: true,
        enumerable: true,
        value: strict,
        writable: true,
    });
}

module.exports = { createNodeAssertAdapter, setStrictAssertAdapter };
