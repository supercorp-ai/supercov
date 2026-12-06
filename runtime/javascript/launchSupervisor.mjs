import childProcess from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { appendFileSync, mkdirSync, readdirSync, readFileSync, renameSync, statSync, writeFileSync } from "node:fs";
import Module, { syncBuiltinESMExports } from "node:module";
import { dirname, isAbsolute, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { types } from "node:util";

// In a container Supercov's `docker` launcher mounts the run's directory
// into, its user (root) owns what it creates there; a directory made with
// the usual mask would keep the run, outside, from removing what goes in it.
function makeDirectory(directory) {
    if (process.env.SUPERCOV_CONTAINER !== "1")
        return mkdirSync(directory, { recursive: true });
    const previous = process.umask(0);
    try {
        return mkdirSync(directory, { recursive: true, mode: 0o777 });
    }
    finally {
        process.umask(previous);
    }
}

const HOST_PATH_KEYS = ["hostPath", "source", "src", "localPath"];
const GUEST_PATH_KEYS = [
    "guestPath",
    "target",
    "destination",
    "containerPath",
];
const CACHE_IDENTITY = /^(?:warmup|snapshot|cache)(?:key|tag|id)$/i;
const patchedBuilders = new WeakSet();
const exportedValues = new WeakSet();
const capabilityProxies = new WeakMap();
const importedCapabilityProxies = new WeakMap();
const importedMemberProxies = new WeakMap();
let installed = false;
let remoteLaunchSequence = 0;

function isClassConstructor(value) {
    if (typeof value !== "function")
        return false;
    try {
        return /^class(?:\s|\{)/u.test(Function.prototype.toString.call(value));
    }
    catch {
        return false;
    }
}
// A pid is not an identity: pool VMs restored from one snapshot run clones
// of this very process with the same pid, and their appends to one file over
// a shared mount tear each other's lines. The log name carries a token, and
// an append that finds the file a different size than this writer left it
// has met a clone and rotates to a fresh file. The token mixes time in as
// well as randomness because clones may also share their entropy state.
function writerToken() {
    let random = "";
    try {
        random = randomBytes(3).toString("hex");
    }
    catch {
        random = Math.floor(Math.random() * 16777215).toString(16);
    }
    return `${random}${process.hrtime.bigint().toString(36).slice(-5)}`;
}
let executionLog = { token: writerToken(), path: undefined, size: 0 };
function executionLogPath(path, token = executionLog.token) {
    const shard = (process.env["SUPERCOV_EXECUTION_LOG_SHARD"] ?? "host").replace(/[^A-Za-z0-9_.-]/g, "_");
    const suffix = `.${shard}.${process.pid}-${token}.jsonl`;
    return path.endsWith(".jsonl")
        ? `${path.slice(0, -".jsonl".length)}${suffix}`
        : `${path}${suffix}`;
}
/** Append one event to the run's execution log, as the supervisor does. */
export function recordExecution(value) {
    record(value);
}
function record(value) {
    const configuredPath = process.env["SUPERCOV_EXECUTION_LOG"];
    if (!configuredPath)
        return;
    try {
        let path = executionLogPath(configuredPath);
        if (executionLog.path === path) {
            let currentSize = 0;
            try {
                currentSize = statSync(path).size;
            }
            catch {
                currentSize = 0;
            }
            if (currentSize !== executionLog.size) {
                executionLog = { token: writerToken(), path: undefined, size: 0 };
                path = executionLogPath(configuredPath);
            }
        }
        const line = `${JSON.stringify({
            at: new Date().toISOString(),
            pid: process.pid,
            ppid: process.ppid,
            ...value,
        })}\n`;
        makeDirectory(dirname(path));
        appendFileSync(path, line);
        executionLog = { token: executionLog.token, path, size: executionLog.size + Buffer.byteLength(line) };
    }
    catch {
        // Process tracing is diagnostic and must never change test behavior.
    }
}
function safeArgument(value) {
    if (value.length <= 160 && !value.includes("\n") && !value.includes("\r"))
        return value;
    return {
        bytes: Buffer.byteLength(value),
        sha256: createHash("sha256").update(value).digest("hex"),
    };
}
function commandSummary(argv) {
    return {
        executable: argv[0] ? safeArgument(argv[0]) : undefined,
        arguments: argv.slice(1, 9).map(safeArgument),
        argumentCount: Math.max(0, argv.length - 1),
    };
}
function stringProperty(value, keys) {
    for (const key of keys) {
        const candidate = value[key];
        if (typeof candidate === "string" && candidate.length > 0)
            return candidate;
    }
    return undefined;
}
function containsPath(parent, child) {
    const local = relative(resolve(parent), resolve(child));
    if (local === "")
        return "";
    if (local.startsWith("..") || isAbsolute(local))
        return undefined;
    return local;
}
/**
 * Find a host-to-guest mount that makes the isolated project visible to a
 * remote executor. This deliberately recognizes data shape, not a provider or
 * package name.
 */
export function discoverWorkspaceMapping(value, hostRoot, depth = 0) {
    if (!value || typeof value !== "object" || depth > 5)
        return undefined;
    if (Array.isArray(value)) {
        for (const item of value.slice(0, 200)) {
            const mapping = discoverWorkspaceMapping(item, hostRoot, depth + 1);
            if (mapping)
                return mapping;
        }
        return undefined;
    }
    const candidate = value;
    const hostPath = stringProperty(candidate, HOST_PATH_KEYS);
    const guestPath = stringProperty(candidate, GUEST_PATH_KEYS);
    if (hostPath && guestPath) {
        const local = containsPath(hostPath, hostRoot);
        if (local !== undefined) {
            return {
                hostRoot: resolve(hostRoot),
                guestRoot: local ? resolve(guestPath, local) : resolve(guestPath),
            };
        }
    }
    for (const nested of Object.values(candidate).slice(0, 200)) {
        const mapping = discoverWorkspaceMapping(nested, hostRoot, depth + 1);
        if (mapping)
            return mapping;
    }
    return undefined;
}
function scopeCacheValue(value, fingerprint) {
    const suffix = `supercov-${fingerprint.slice(0, 20)}`;
    return value.includes(suffix) ? value : `${value}-${suffix}`;
}
/** Clone only branches that contain a recognized cache/snapshot identity. */
export function scopeCapabilityCache(value, fingerprint, depth = 0) {
    if (!value || typeof value !== "object" || depth > 5)
        return { value, changed: [] };
    if (Array.isArray(value)) {
        const changed = [];
        let cloned;
        for (let index = 0; index < value.length; index += 1) {
            const nested = scopeCapabilityCache(value[index], fingerprint, depth + 1);
            if (nested.changed.length > 0) {
                cloned ??= [...value];
                cloned[index] = nested.value;
                changed.push(...nested.changed.map((path) => `[${index}]${path}`));
            }
        }
        return { value: cloned ?? value, changed };
    }
    const source = value;
    let clone;
    const changed = [];
    for (const key of Reflect.ownKeys(source)) {
        if (typeof key !== "string")
            continue;
        const nestedValue = source[key];
        if (CACHE_IDENTITY.test(key) && typeof nestedValue === "string") {
            clone ??= { ...source };
            clone[key] = scopeCacheValue(nestedValue, fingerprint);
            changed.push(key);
            continue;
        }
        const nested = scopeCapabilityCache(nestedValue, fingerprint, depth + 1);
        if (nested.changed.length > 0) {
            clone ??= { ...source };
            clone[key] = nested.value;
            changed.push(...nested.changed.map((path) => `${key}.${path}`));
        }
    }
    return { value: clone ?? value, changed };
}
function replaceRoot(value, mapping) {
    const hostRoot = mapping.hostRoot.replaceAll("\\", "/").replace(/\/$/, "");
    const guestRoot = mapping.guestRoot.replaceAll("\\", "/").replace(/\/$/, "");
    const normalized = value.replaceAll("\\", "/");
    const hostUrl = pathToFileURL(mapping.hostRoot).href.replace(/\/$/, "");
    const guestUrl = pathToFileURL(mapping.guestRoot).href.replace(/\/$/, "");
    if (normalized === hostRoot)
        return guestRoot;
    if (normalized.startsWith(`${hostRoot}/`))
        return `${guestRoot}/${normalized.slice(hostRoot.length + 1)}`;
    if (value === hostUrl)
        return guestUrl;
    if (value.startsWith(`${hostUrl}/`))
        return `${guestUrl}/${value.slice(hostUrl.length + 1)}`;
    return value;
}
function appendNodeImport(existing, registerUrl) {
    const addition = `--import=${registerUrl}`;
    if (existing?.includes(addition))
        return existing;
    return [existing, addition].filter(Boolean).join(" ");
}
function coverageVariables(environment) {
    return Object.fromEntries(Object.entries(environment).filter(([key, value]) => key.startsWith("SUPERCOV_") && value !== undefined));
}
/** Build an environment whose paths remain valid inside the discovered VM. */
export function guestCoverageEnvironment(mapping, coverageEnvironment = process.env, existingEnvironment = {}) {
    const translated = Object.fromEntries(Object.entries(coverageVariables(coverageEnvironment)).map(([key, value]) => [
        key,
        value === undefined ? value : replaceRoot(value, mapping),
    ]));
    const registerUrl = pathToFileURL(resolve(mapping.guestRoot, ".supercov/node_modules/register.mjs")).href;
    return {
        ...existingEnvironment,
        ...translated,
        SUPERCOV_PROJECT_ROOT: mapping.guestRoot,
        SUPERCOV_CJS_INTERCEPT: "1",
        SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: "1",
        NODE_OPTIONS: appendNodeImport(existingEnvironment.NODE_OPTIONS, registerUrl),
    };
}
function launchOptions(value) {
    if (!value || typeof value !== "object" || Array.isArray(value))
        return false;
    const candidate = value;
    return ((Array.isArray(candidate.argv) &&
        candidate.argv.every((item) => typeof item === "string")) ||
        (Array.isArray(candidate.cmd) &&
            candidate.cmd.every((item) => typeof item === "string")) ||
        typeof candidate.command === "string");
}
function launchArgv(value) {
    if (Array.isArray(value.argv))
        return value.argv;
    if (Array.isArray(value.cmd))
        return value.cmd;
    return [String(value.command)];
}
// A plain map of environment variables, as `run(argv, { ...process.env })`
// passes one: string values under variable names, at least one of them in
// capitals, and nothing an options object would carry. A name is anything
// without `=`: Windows' own environment has `ProgramFiles(x86)`, and a map
// copied from it was taken for options and its guest left unconfigured.
function environmentMap(value) {
    const entries = Object.entries(value);
    return (entries.length > 0 &&
        entries.every(([name, item]) => typeof item === "string" && /^[^=\0]+$/.test(name)) &&
        entries.some(([name]) => /^[A-Z_][A-Z0-9_]*$/.test(name)) &&
        !launchOptions(value));
}
function injectRemoteLaunch(options, mapping) {
    const coverage = {
        ...process.env,
        SUPERCOV_EXECUTION_LOG_SHARD: `${process.pid}-${++remoteLaunchSequence}`,
    };
    if (environmentMap(options))
        return guestCoverageEnvironment(mapping, coverage, options);
    // The SDK's own name for a command's environment: `env`, `environment`
    // or, as E2B spells it, `envs`. A new one is called `env`.
    const environmentKey = ["env", "environment", "envs"].find((key) => key in options) ?? "env";
    const existing = options[environmentKey];
    return {
        ...options,
        [environmentKey]: guestCoverageEnvironment(mapping, coverage, existing && typeof existing === "object"
            ? existing
            : {}),
    };
}
function wrapResult(value, mapping) {
    if (value instanceof Promise)
        return value.then((result) => wrapCapabilityObject(result, mapping));
    return wrapCapabilityObject(value, mapping);
}

// A Proxy `get` trap must return the exact value of a non-configurable,
// non-writable own data property (and `undefined` for a non-configurable
// accessor without a getter). Constructors commonly expose `prototype` this
// way. Returning another capability proxy is a TypeError before user code can
// run, as seen with PrismaSessionStorage during a VM bake.
function fixedProxyValue(target, property) {
    const descriptor = Reflect.getOwnPropertyDescriptor(target, property);
    if (!descriptor || descriptor.configurable)
        return { fixed: false };
    if ("value" in descriptor && !descriptor.writable)
        return { fixed: true, value: descriptor.value };
    if (!("value" in descriptor) && descriptor.get === undefined)
        return { fixed: true, value: undefined };
    return { fixed: false };
}

function wrapImportedMember(member, receiver, invoke) {
    let members = importedMemberProxies.get(receiver);
    if (!members) {
        members = new WeakMap();
        importedMemberProxies.set(receiver, members);
    }
    const cached = members.get(member);
    if (cached)
        return cached;
    const proxy = new Proxy(member, {
        apply(target, _thisArgument, args) {
            return invoke(target, receiver, args);
        },
        construct(target, args, newTarget) {
            return wrapImportedCapability(Reflect.construct(target, args, newTarget));
        },
    });
    members.set(member, proxy);
    return proxy;
}
/**
 * A remote SDK can hide its first executable launch inside a configuration
 * callback (for example an image warmup hook). Decorate callbacks in ordinary
 * configuration data so capability objects delivered later receive the same
 * provider-neutral launch supervision as objects returned directly by the SDK.
 * Accessors and class instances are deliberately left alone.
 */
export function wrapCapabilityCallbacks(value, mapping, depth = 0, seen = new WeakMap()) {
    if (typeof value === "function") {
        // A class is a nominal value as well as a callable capability. Replacing
        // it with a Proxy changes strict constructor identity in registries such
        // as Lexical, ORMs and dependency-injection containers. Static builder
        // methods are supervised at the export boundary; classes passed through
        // ordinary configuration must remain the exact original value.
        if (isClassConstructor(value))
            return value;
        const cached = seen.get(value);
        if (cached)
            return cached;
        const original = value;
        const wrapped = function supercovCapabilityCallback(...args) {
            return wrapResult(Reflect.apply(original, this, args.map((argument) => wrapCapabilityObject(argument, mapping))), mapping);
        };
        seen.set(value, wrapped);
        return wrapped;
    }
    if (!value || typeof value !== "object" || depth > 5)
        return value;
    const cached = seen.get(value);
    if (cached)
        return cached;
    const prototype = Object.getPrototypeOf(value);
    if (!Array.isArray(value) && prototype !== Object.prototype && prototype !== null)
        return value;
    const clone = Array.isArray(value)
        ? [...value]
        : Object.create(prototype);
    seen.set(value, clone);
    let changed = false;
    for (const key of Reflect.ownKeys(value).slice(0, 200)) {
        const descriptor = Object.getOwnPropertyDescriptor(value, key);
        if (!descriptor || !("value" in descriptor))
            continue;
        const wrapped = wrapCapabilityCallbacks(descriptor.value, mapping, depth + 1, seen);
        if (wrapped !== descriptor.value)
            changed = true;
        Object.defineProperty(clone, key, { ...descriptor, value: wrapped });
    }
    if (!changed) {
        seen.set(value, value);
        return value;
    }
    return clone;
}
/**
 * Follow an opaque image/pool/machine-style object graph. Any method accepting
 * an argv-shaped options object receives the translated Supercov environment.
 */
export function wrapCapabilityObject(value, mapping) {
    if ((!value || typeof value !== "object") && typeof value !== "function")
        return value;
    if (isClassConstructor(value)) {
        patchBuilder(value);
        return value;
    }
    const object = value;
    const cached = capabilityProxies.get(object);
    if (cached)
        return cached;
    const proxy = new Proxy(object, {
        get(target, property) {
            const fixed = fixedProxyValue(target, property);
            if (fixed.fixed)
                return fixed.value;
            // Use the real target as the receiver so SDK getters backed by private
            // fields keep their brand check. Method calls are likewise bound below.
            const member = Reflect.get(target, property, target);
            if (typeof member !== "function")
                return member;
            return (...args) => {
                let callArguments = args;
                let index = args.findIndex(launchOptions);
                let positionalCommand;
                if (index < 0 &&
                    typeof property === "string" &&
                    /^(?:exec|execute|launch|run|spawn)$/i.test(property)) {
                    const commandIndex = args.findIndex((argument) => typeof argument === "string" ||
                        (Array.isArray(argument) && argument.every((item) => typeof item === "string")));
                    if (commandIndex >= 0) {
                        const command = args[commandIndex];
                        positionalCommand = Array.isArray(command)
                            ? command
                            : [String(command), ...(Array.isArray(args[commandIndex + 1]) ? args[commandIndex + 1] : [])];
                        index = args.findIndex((argument, argumentIndex) => argumentIndex > commandIndex &&
                            Boolean(argument) &&
                            typeof argument === "object" &&
                            !Array.isArray(argument));
                    }
                }
                if (index >= 0) {
                    const original = args[index];
                    callArguments = [...args];
                    callArguments[index] = injectRemoteLaunch(original, mapping);
                    record({
                        event: "remote-launch",
                        command: commandSummary(positionalCommand ?? launchArgv(original)),
                        guestRoot: mapping.guestRoot,
                    });
                }
                else if (typeof property === "string" &&
                    /env/i.test(property) &&
                    args.length === 1 &&
                    args[0] &&
                    typeof args[0] === "object" &&
                    environmentMap(args[0])) {
                    // A builder that takes the command's environment by itself
                    // (`withEnvironment(env)`) before it starts the command.
                    callArguments = [injectRemoteLaunch(args[0], mapping)];
                    record({
                        event: "remote-launch",
                        command: commandSummary([property]),
                        guestRoot: mapping.guestRoot,
                    });
                }
                return wrapResult(Reflect.apply(member, target, callArguments), mapping);
            };
        },
    });
    capabilityProxies.set(object, proxy);
    return proxy;
}
/**
 * Proxy a value imported by a first-party ESM launcher. The proxy remains
 * provider-neutral: it waits until arguments reveal a host/guest mount, then
 * delegates to the same capability graph used for CommonJS exports.
 */
export function wrapImportedCapability(value) {
    if ((!value || typeof value !== "object") && typeof value !== "function")
        return value;
    if (isClassConstructor(value)) {
        patchBuilder(value);
        patchMountMethods(value);
        return value;
    }
    const object = value;
    const cached = importedCapabilityProxies.get(object);
    if (cached)
        return cached;
    const invoke = (callable, receiver, args) => {
        const hostRoot = process.env["SUPERCOV_PROJECT_ROOT"];
        const mapping = hostRoot
            ? args.map((argument) => discoverWorkspaceMapping(argument, hostRoot)).find(Boolean)
            : undefined;
        if (mapping) {
            const fingerprint = process.env["SUPERCOV_EXECUTION_FINGERPRINT"] ?? "unversioned";
            const scopedArguments = args.map((argument) => scopeCapabilityCache(argument, fingerprint));
            const supervisedArguments = scopedArguments.map((entry) => wrapCapabilityCallbacks(entry.value, mapping));
            record({
                event: "workspace-capability",
                hostRoot: mapping.hostRoot,
                guestRoot: mapping.guestRoot,
                cacheIdentities: scopedArguments.flatMap((entry) => entry.changed),
            });
            return wrapResult(Reflect.apply(callable, receiver, supervisedArguments), mapping);
        }
        return wrapImportedCapability(Reflect.apply(callable, receiver, args));
    };
    const proxy = new Proxy(object, {
        get(target, property) {
            const fixed = fixedProxyValue(target, property);
            if (fixed.fixed)
                return fixed.value;
            const member = Reflect.get(target, property, target);
            if (isClassConstructor(member)) {
                patchBuilder(member);
                return member;
            }
            if (typeof member !== "function")
                return wrapImportedCapability(member);
            return wrapImportedMember(member, target, invoke);
        },
        ...(typeof value === "function"
            ? {
                apply(target, thisArgument, args) {
                    return invoke(target, thisArgument, args);
                },
                construct(target, args, newTarget) {
                    const result = Reflect.construct(target, args, newTarget);
                    return wrapImportedCapability(result);
                },
            }
            : {}),
    });
    importedCapabilityProxies.set(object, proxy);
    return proxy;
}
const patchedMountMethods = new WeakSet();
/**
 * A builder made with `new` (`new GenericContainer(image)`) takes its mounts
 * on an instance method, `withBindMounts([{ source, target }])`. The class
 * itself must stay the exact value it is -- registries compare constructors
 * -- so its mount methods are patched in place instead: called with a mount
 * of the workspace, the builder they return is followed, and its later calls
 * (`withEnvironment`, `start`) see the mapping. Called without one, they do
 * what they always did.
 */
function patchMountMethods(builder) {
    for (let prototype = builder.prototype; prototype && prototype !== Object.prototype; prototype = Object.getPrototypeOf(prototype)) {
        for (const name of Object.getOwnPropertyNames(prototype)) {
            if (!/mount/i.test(name))
                continue;
            const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
            if (!descriptor ||
                typeof descriptor.value !== "function" ||
                !descriptor.writable ||
                patchedMountMethods.has(descriptor.value))
                continue;
            const original = descriptor.value;
            const patched = function supercovMountMethod(...args) {
                const hostRoot = process.env["SUPERCOV_PROJECT_ROOT"];
                const mapping = hostRoot
                    ? args.map((argument) => discoverWorkspaceMapping(argument, hostRoot)).find(Boolean)
                    : undefined;
                const result = Reflect.apply(original, this, args);
                if (!mapping)
                    return result;
                record({
                    event: "workspace-capability",
                    hostRoot: mapping.hostRoot,
                    guestRoot: mapping.guestRoot,
                    cacheIdentities: [],
                });
                return wrapResult(result, mapping);
            };
            patchedMountMethods.add(patched);
            Object.defineProperty(prototype, name, { ...descriptor, value: patched });
        }
    }
}
function patchBuilder(builder) {
    if (patchedBuilders.has(builder))
        return;
    const descriptor = Object.getOwnPropertyDescriptor(builder, "build");
    if (!descriptor || typeof descriptor.value !== "function" || !descriptor.writable)
        return;
    const original = descriptor.value;
    Object.defineProperty(builder, "build", {
        ...descriptor,
        value: function supercovCapabilityBuild(...args) {
            const hostRoot = process.env["SUPERCOV_PROJECT_ROOT"];
            const mapping = hostRoot
                ? discoverWorkspaceMapping(args[0], hostRoot)
                : undefined;
            if (!mapping)
                return Reflect.apply(original, this, args);
            const fingerprint = process.env["SUPERCOV_EXECUTION_FINGERPRINT"] ?? "unversioned";
            const scoped = scopeCapabilityCache(args[0], fingerprint);
            const callArguments = [
                wrapCapabilityCallbacks(scoped.value, mapping),
                ...args.slice(1),
            ];
            record({
                event: "workspace-capability",
                hostRoot: mapping.hostRoot,
                guestRoot: mapping.guestRoot,
                cacheIdentities: scoped.changed,
            });
            return wrapResult(Reflect.apply(original, this, callArguments), mapping);
        },
    });
    patchedBuilders.add(builder);
}
// The walk reads an object's first 200 own keys. `Reflect.ownKeys` lists all
// of them, a string per index first: an exported Buffer or table of tens of
// thousands of entries cost a process milliseconds to drop all but 200. Own
// keys list indices first, ascending, so these two answer without the list:
// a typed array of 200 or more holds numbers at its first 200 keys, which the
// walk passes over; an array (not a proxy, whose traps the list would run)
// with its first 200 indices present has exactly those as its first keys.
const EXPORT_KEY_LIMIT = 200;
const FIRST_INDEX_KEYS = Array.from({ length: EXPORT_KEY_LIMIT }, (_, index) => String(index));
const typedArrayLength = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), "length").get;
function firstOwnKeys(object) {
    if (ArrayBuffer.isView(object)) {
        if (!types.isDataView(object) &&
            Reflect.apply(typedArrayLength, object, []) >= EXPORT_KEY_LIMIT)
            return [];
    }
    else if (Array.isArray(object) &&
        !types.isProxy(object) &&
        object.length >= EXPORT_KEY_LIMIT) {
        let present = 0;
        while (present < EXPORT_KEY_LIMIT && Object.hasOwn(object, present))
            present++;
        if (present === EXPORT_KEY_LIMIT)
            return FIRST_INDEX_KEYS;
    }
    return Reflect.ownKeys(object);
}
function inspectExports(value, depth = 0) {
    if (((!value || typeof value !== "object") && typeof value !== "function") ||
        depth > 2)
        return;
    const object = value;
    if (exportedValues.has(object))
        return;
    exportedValues.add(object);
    if (typeof value === "function")
        patchBuilder(value);
    // What sits below this depth is never inspected: listing it cost every
    // process a descriptor read per key of every export's members.
    if (depth === 2)
        return;
    const keys = firstOwnKeys(object);
    const count = keys.length < EXPORT_KEY_LIMIT ? keys.length : EXPORT_KEY_LIMIT;
    for (let index = 0; index < count; index++) {
        const key = keys[index];
        if (key === "prototype" || key === "caller" || key === "callee")
            continue;
        try {
            const descriptor = Object.getOwnPropertyDescriptor(object, key);
            if (descriptor && "value" in descriptor)
                inspectExports(descriptor.value, depth + 1);
        }
        catch {
            // Export inspection is best-effort and never invokes accessors.
        }
    }
}
// spawn, fork and execFile take (file, args?, options?, callback?): options
// follow an argument list, or an explicit null or undefined in its place. exec
// takes (command, options?, callback?), and calls execFile as (file, options,
// callback) itself -- that object is the options, not an argument list.
function childOptionsIndex(method, args) {
    if (method === "spawn" ||
        method === "spawnSync" ||
        method === "fork" ||
        method === "execFile" ||
        method === "execFileSync")
        return Array.isArray(args[1]) || (args[1] == null && args.length > 2) ? 2 : 1;
    if (method === "exec" || method === "execSync")
        return 1;
    return undefined;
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
function injectChildEnvironment(method, args) {
    const index = childOptionsIndex(method, args);
    if (index === undefined)
        return args;
    const next = [...args];
    const original = next[index];
    const options = original && typeof original === "object" && !Array.isArray(original)
        ? original
        : {};
    const inherited = coverageVariables(process.env);
    const existingEnvironment = options.env && typeof options.env === "object"
        ? options.env
        : undefined;
    if (existingEnvironment?.["SUPERCOV_INTERNAL_ENGINE"] === "1" ||
        existingEnvironment?.["SUPERCOV_INTERNAL_INSTRUMENTER"] === "1")
        return args;
    const environment = existingEnvironment
        ? { ...existingEnvironment, ...inherited }
        : { ...process.env, ...inherited };
    // The runtime child wrapper has captured the current async test scope in
    // these options. An inherited setup/unscoped carrier from the launcher
    // must not overwrite it when we restore the other coverage variables.
    if (existingEnvironment?.SUPERCOV_CONTEXT !== undefined)
        environment.SUPERCOV_CONTEXT = existingEnvironment.SUPERCOV_CONTEXT;
    // The register path must come from THIS module's own location, never from
    // the environment or the working directory. Monorepo runners both defeat
    // the old derivation at once: turbo's strict env strips SUPERCOV_PROJECT_ROOT
    // from task children, and it runs each task with cwd inside the package --
    // so the fallback fabricated packages/<name>/.supercov/register.mjs and
    // every task aborted with ERR_MODULE_NOT_FOUND. launchSupervisor.js is
    // generated into the same .supercov directory as register.mjs.
    environment.NODE_OPTIONS = appendNodeImport(existingEnvironment?.NODE_OPTIONS ?? process.env.NODE_OPTIONS, new URL("./register.mjs", import.meta.url).href);
    // The Playwright runner marked its children as not test workers; a process
    // it forks from its worker entry is one (see register.mjs).
    if (method === "fork" &&
        environment.SUPERCOV_PLAYWRIGHT_WORKER !== undefined &&
        /\/worker\/(?:workerProcessEntry|workerMain)\.js$/.test(String(args[0]).replaceAll("\\", "/")))
        environment.SUPERCOV_PLAYWRIGHT_WORKER = "1";
    next[index] = { ...options, env: environment };
    if (typeof original === "function")
        next.splice(index + 1, 0, original);
    record({
        event: "child-launch",
        method,
        command: safeArgument(String(args[0] ?? "")),
    });
    return next;
}
// A signal a crash raises, never the SIGTERM or SIGKILL a suite's teardown
// sends. A child it ends says nothing: on 2026-11-06 a backend that died so
// right after it listened read as one that never became ready, and a
// Playwright worker as one that "exited unexpectedly".
const CRASH_SIGNALS = new Set(["SIGSEGV", "SIGBUS", "SIGILL", "SIGFPE", "SIGABRT", "SIGTRAP", "SIGSYS"]);
// The command a child ran, its arguments too: `spawn("npm", ["run",
// "build"])` names its build only with them.
function commandLine(args) {
    const words = Array.isArray(args[1]) ? args[1] : [];
    return [args[0], ...words].map((word) => String(word ?? "")).join(" ");
}
// A child that a crash signal ended, or that exited non-zero: a build the
// command started from its own code, which the command's words do not
// name, is told apart from one it never ran by this.
function noteExit(signal, code, child, args, started) {
    const crashed = CRASH_SIGNALS.has(signal);
    if (!crashed && !(signal == null && typeof code === "number" && code !== 0))
        return;
    record({
        event: "child-exit",
        ...(typeof child === "number" ? { child } : {}),
        ...(crashed ? { signal } : { code }),
        command: safeArgument(commandLine(args)),
        ranMs: Date.now() - started,
    });
}
// V8's coverage of an instrumented copy, as it would be of the author's
// file. Coverage tools that read V8's own ranges (c8, and a command that
// keeps NODE_V8_COVERAGE's files) map each through the copy's source map; a
// range that Supercov's code began or ended (a probe's `||`, a decision's
// `1 && end(…)`, the block a probe opened around the author's statement)
// read as a branch of the author's, or cut one of the author's in two. Each
// range now starts at the author's first character in it and ends after the
// author's last; one with none of the author's code is left out, and so is a
// function that is all Supercov's.
const COPY_MAP = "\n//# sourceMappingURL=data:application/json;base64,";
const BASE64_DIGITS = new Map([..."ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"].map((digit, value) => [digit, value]));
function decodeMappings(mappings) {
    const lines = [];
    const state = [0, 0, 0, 0, 0];
    for (const text of mappings.split(";")) {
        const segments = [];
        state[0] = 0;
        for (const segment of text ? text.split(",") : []) {
            const fields = [];
            let value = 0;
            let shift = 0;
            for (const character of segment) {
                const digit = BASE64_DIGITS.get(character) ?? 0;
                value += (digit & 31) << shift;
                if (digit & 32) {
                    shift += 5;
                    continue;
                }
                fields.push(value & 1 ? -(value >>> 1) : value >>> 1);
                value = 0;
                shift = 0;
            }
            segments.push(fields.map((delta, index) => (state[index] += delta)));
        }
        lines.push(segments);
    }
    return lines;
}
// For each UTF-16 unit of a copy, whether it is the author's text: from a
// mapped token on, as far as the copy reads as the source does, and the line
// breaks and indentation of the lines the map places. A character of the
// source is one unit of the copy: where Supercov's text maps to the same
// character and reads the same (a probe's `;` placed at the author's `;`), the
// author's is the one that reads on from its neighbours. Undefined for a file
// that is no copy of Supercov's.
const authoredCache = new Map();
function authoredUnits(path) {
    if (authoredCache.has(path))
        return authoredCache.get(path);
    let found;
    try {
        const code = readFileSync(path, "utf8");
        const at = code.lastIndexOf(COPY_MAP);
        if (at >= 0 && code.includes("__supercov")) {
            const start = at + COPY_MAP.length;
            const encoded = /^[A-Za-z0-9+/=]*/.exec(code.slice(start))[0];
            const map = JSON.parse(Buffer.from(encoded, "base64").toString("utf8"));
            const source = map?.sourcesContent?.[0];
            if (typeof source === "string" && typeof map.mappings === "string")
                found = { code, authored: authoredOf(code, source, decodeMappings(map.mappings)) };
        }
    }
    catch {
        found = undefined;
    }
    authoredCache.set(path, found);
    return found;
}
function authoredOf(code, source, mappedLines) {
    // The source's offset each unit of the copy reads, or -1.
    const reads = new Int32Array(code.length).fill(-1);
    const sourceLines = source.split("\n");
    const sourceStarts = [];
    for (let line = 0, offset = 0; line < sourceLines.length; offset += sourceLines[line].length + 1, line++)
        sourceStarts.push(offset);
    const lines = code.split("\n");
    let lineStart = 0;
    lines.forEach((text, line) => {
        const segments = mappedLines[line] ?? [];
        // The source's line this line keeps: Supercov's text at its start
        // may map to the line before.
        const sourceLine = segments.reduce((latest, segment) => (segment.length >= 4 ? Math.max(latest, segment[2]) : latest), -1);
        if (sourceLine >= 0) {
            const sourceText = sourceLines[sourceLine] ?? "";
            for (let column = 0; column < text.length && (text[column] === " " || text[column] === "\t") && text[column] === sourceText[column]; column++)
                reads[lineStart + column] = sourceStarts[sourceLine] + column;
            if (lineStart + text.length < code.length && sourceLine + 1 < sourceLines.length)
                reads[lineStart + text.length] = sourceStarts[sourceLine] + sourceText.length;
        }
        segments.forEach((segment, index) => {
            if (segment.length < 4)
                return;
            const next = segments[index + 1]?.[0] ?? text.length;
            const sourceText = sourceLines[segment[2]] ?? "";
            for (let column = segment[0], from = segment[3]; column < next && column < text.length && text[column] === sourceText[from]; column++, from++)
                reads[lineStart + column] = sourceStarts[segment[2]] + from;
        });
        lineStart += text.length + 1;
    });
    const readers = new Map();
    reads.forEach((offset, unit) => {
        if (offset < 0)
            return;
        const list = readers.get(offset);
        if (list)
            list.push(unit);
        else
            readers.set(offset, [unit]);
    });
    const authored = new Uint8Array(code.length);
    const readsOn = (unit) => reads[unit - 1] === reads[unit] - 1 || reads[unit + 1] === reads[unit] + 1;
    for (const units of readers.values())
        authored[units.find(readsOn) ?? units[0]] = 1;
    return authored;
}
// Whether a range ends where Supercov's probe (`S[n] === C.e || hit(n)`)
// cut it: V8 ends a range that has no end of its own (what runs after a
// statement that may jump) at the next range beside it, and in the copy that
// is a probe's `||`. Nothing of the author's ends inside a probe.
function cutByProbe(code, authored, start, end) {
    let last = end;
    while (last > start && !authored[last - 1])
        last -= 1;
    return code.startsWith("||", end) || code.slice(last, end).includes("||");
}
// One function's ranges, read through the copy: V8 lists them parent before
// child, in order.
function rangesThroughCopy(ranges, code, authored, whole) {
    const has = (start, end) => {
        for (let unit = start; unit < end; unit++)
            if (authored[unit])
                return true;
        return false;
    };
    const kept = ranges.map((range, index) => (whole && index === 0) || has(range.startOffset, range.endOffset));
    if (!kept[0])
        return undefined;
    const parents = [];
    const stack = [];
    ranges.forEach((range, index) => {
        while (stack.length && ranges[stack.at(-1)].endOffset < range.endOffset)
            stack.pop();
        parents.push(stack.at(-1));
        stack.push(index);
    });
    const placed = [];
    ranges.forEach((range, index) => {
        if (!kept[index])
            return;
        if (whole && index === 0) {
            placed.push({ range, parent: undefined });
            return;
        }
        let end = range.endOffset;
        const parent = parents[index];
        if (index > 0 && parent !== undefined && cutByProbe(code, authored, range.startOffset, end)) {
            // As far as V8 would have taken it without Supercov's ranges:
            // the next of the author's beside it, or its parent's end.
            end = ranges[parent].endOffset;
            for (let next = index + 1; next < ranges.length; next++) {
                if (kept[next] && ranges[next].startOffset >= range.endOffset && ranges[next].startOffset < end) {
                    end = ranges[next].startOffset;
                    break;
                }
            }
        }
        let start = range.startOffset;
        while (start < end && !authored[start])
            start += 1;
        while (end > start && !authored[end - 1])
            end -= 1;
        placed.push({ range: { ...range, startOffset: start, endOffset: end }, parent, index });
    });
    // V8 joins a range to the one before it beside it when both ran as often
    // and nothing lies between them: here, nothing of the author's.
    const joined = [];
    for (const entry of placed) {
        const before = joined.at(-1);
        if (before && entry.parent !== undefined && before.parent === entry.parent && before.range.count === entry.range.count &&
            before.range.endOffset <= entry.range.startOffset && !has(before.range.endOffset, entry.range.startOffset)) {
            before.range = { ...before.range, endOffset: Math.max(before.range.endOffset, entry.range.endOffset) };
            continue;
        }
        joined.push(entry);
    }
    return joined.map((entry) => entry.range);
}
function throughCopy(script) {
    let path;
    try {
        path = script.url.startsWith("file:") ? fileURLToPath(script.url) : undefined;
    }
    catch {
        path = undefined;
    }
    const found = path && authoredUnits(path);
    if (!found)
        return script;
    const { code, authored } = found;
    const functions = [];
    script.functions.forEach((fn, functionIndex) => {
        // The whole script's own range stays as V8 gave it.
        const whole = functionIndex === 0 && fn.ranges[0]?.startOffset === 0;
        const ranges = rangesThroughCopy(fn.ranges, code, authored, whole);
        if (ranges)
            functions.push({ ...fn, ranges });
    });
    return { ...script, functions };
}
// Every file V8 wrote into `directory`, read through the copies they cover;
// written again only where something changed.
export function rewriteV8Coverage(directory) {
    let names;
    try {
        names = readdirSync(directory).filter((name) => /^coverage-.*\.json$/.test(name));
    }
    catch {
        return;
    }
    for (const name of names) {
        const path = resolve(directory, name);
        try {
            const report = JSON.parse(readFileSync(path, "utf8"));
            if (!Array.isArray(report?.result))
                continue;
            const result = report.result.map(throughCopy);
            if (result.every((script, index) => script === report.result[index]))
                continue;
            const temporary = `${path}.${process.pid}.supercov`;
            writeFileSync(temporary, JSON.stringify({ ...report, result }));
            renameSync(temporary, path);
        }
        catch { }
    }
}
// The directory a child's V8 writes its coverage to, if it does.
function childCoverageDirectory(method, args) {
    const index = childOptionsIndex(method, args);
    const options = index === undefined ? undefined : args[index];
    const environment = options && typeof options === "object" && !Array.isArray(options) && options.env && typeof options.env === "object"
        ? options.env
        : process.env;
    return environment.NODE_V8_COVERAGE || undefined;
}
function watchChild(method, args, run) {
    const started = Date.now();
    let launched;
    try {
        launched = run();
    }
    catch (error) {
        // execSync and execFileSync throw for a child that failed.
        noteExit(error?.signal, error?.status, error?.pid, args, started);
        throw error;
    }
    // A child that wrote V8's coverage has its files read through the copies
    // before the command that started it reads them (c8 does, when its child
    // exits): this listener is the first.
    const coverage = childCoverageDirectory(method, args);
    if (method === "spawnSync" || method === "execSync" || method === "execFileSync") {
        if (method === "spawnSync")
            noteExit(launched?.signal, launched?.status, launched?.pid, args, started);
        if (coverage)
            rewriteV8Coverage(coverage);
    }
    else if (typeof launched?.once === "function")
        launched.once("exit", (code, signal) => {
            noteExit(signal, code, launched.pid, args, started);
            if (coverage)
                rewriteV8Coverage(coverage);
        });
    return launched;
}
function patchChildProcesses() {
    const methods = [
        "spawn",
        "spawnSync",
        "exec",
        "execSync",
        "execFile",
        "execFileSync",
        "fork",
    ];
    for (const method of methods) {
        const original = childProcess[method];
        Object.defineProperty(childProcess, method, {
            configurable: true,
            enumerable: true,
            writable: true,
            value: keepPromisifiedShape(original, (...args) => watchChild(method, args, () => Reflect.apply(original, childProcess, injectChildEnvironment(method, args)))),
        });
    }
    syncBuiltinESMExports();
}
export function installLaunchSupervisor() {
    if (installed)
        return;
    installed = true;
    patchChildProcesses();
    const moduleLoader = Module;
    const originalLoad = moduleLoader._load;
    moduleLoader._load = function supercovCapabilityLoad(request, parent, isMain) {
        const exports = originalLoad.call(this, request, parent, isMain);
        // A user's test command may itself be implemented by an installed
        // package. That package can import a VM/container/process SDK without
        // any project-owned module ever crossing the SDK boundary. Inspect all
        // newly loaded export graphs (deduplicated by `exportedValues`) so
        // capability discovery remains provider- and runner-neutral.
        inspectExports(exports);
        return exports;
    };
    record({
        event: "process",
        cwd: process.cwd(),
        command: commandSummary(process.argv),
        entrypoint: process.argv[1],
    });
}
