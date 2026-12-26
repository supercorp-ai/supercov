/*2cefec7f46a112be35e69df7370a0c7785c5d71266094647b3d5a28d2266adba __SUPERCOV_RUNTIME_INSTANCE__*/ ((Array, Boolean, Buffer, Error, JSON, Map, Math, Number, Object, Proxy, Reflect, Set, String, Symbol, WeakMap, globalThis, process) => ({
"./atomic.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { Buffer } = require("node:buffer");
const { dirname, resolve } = require("node:path");
const { FILE_MODE, SHARES_FILES, SYNCS_EACH_TEST, appendJsonLineSync, files, instanceToken, makeDirectory, openToAll, ownCrypto } = require("./processStart.cjs");
const { appendFileSync, closeSync, existsSync, fsyncSync, openSync, renameSync, rmSync, statSync, writeFileSync } = files;
const { random } = Math;
let named = 0;
function uniqueName(clone = false) {
return `${instanceToken(clone)}-${Math.floor(random() * 4294967296).toString(16)}-${(named++).toString(36)}`;
}
let roundConstants;
function sha256Hex(text) {
roundConstants ??= Uint32Array.from([
0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);
const k = roundConstants;
const length = Buffer.byteLength(text);
const bytes = Buffer.alloc((length + 72) >> 6 << 6);
bytes.write(text);
bytes[length] = 0x80;
bytes.writeUInt32BE(Math.floor(length / 0x20000000), bytes.length - 8);
bytes.writeUInt32BE(length * 8 >>> 0, bytes.length - 4);
const state = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
const w = new Int32Array(64);
for (let at = 0; at < bytes.length; at += 64) {
let [a, b, c, d, e, f, g, h] = state;
for (let i = 0; i < 64; i++) {
if (i < 16) {
const from = at + i * 4;
w[i] = bytes[from] << 24 | bytes[from + 1] << 16 | bytes[from + 2] << 8 | bytes[from + 3];
}
else {
const x = w[i - 15], y = w[i - 2];
w[i] = w[i - 16] + w[i - 7] +
((x >>> 7 | x << 25) ^ (x >>> 18 | x << 14) ^ x >>> 3) +
((y >>> 17 | y << 15) ^ (y >>> 19 | y << 13) ^ y >>> 10);
}
const first = h + ((e >>> 6 | e << 26) ^ (e >>> 11 | e << 21) ^ (e >>> 25 | e << 7)) +
(e & f ^ ~e & g) + k[i] + w[i] | 0;
const second = ((a >>> 2 | a << 30) ^ (a >>> 13 | a << 19) ^ (a >>> 22 | a << 10)) + (a & b ^ a & c ^ b & c) | 0;
h = g;
g = f;
f = e;
e = d + first | 0;
d = c;
c = b;
b = a;
a = first + second | 0;
}
const after = [a, b, c, d, e, f, g, h];
for (let i = 0; i < 8; i++)
state[i] = state[i] + after[i] | 0;
}
return state.map((word) => (word >>> 0).toString(16).padStart(8, "0")).join("");
}
function fsyncDirectory(path) {
try {
const directory = openSync(path, "r");
try {
fsyncSync(directory);
}
finally {
closeSync(directory);
}
}
catch {
}
}
function atomicWriteFileSync(path, data, options) {
makeDirectory(dirname(path));
const temporary = `${path}.${process.pid}.${uniqueName()}.tmp`;
let descriptor;
try {
descriptor = openSync(temporary, "wx", FILE_MODE);
openToAll(temporary);
writeFileSync(descriptor, data, options);
fsyncSync(descriptor);
closeSync(descriptor);
descriptor = undefined;
renameSync(temporary, path);
fsyncDirectory(dirname(path));
}
finally {
if (descriptor !== undefined)
closeSync(descriptor);
rmSync(temporary, { force: true });
}
}
function writeFileWhole(path, data) {
makeDirectory(dirname(path));
const partial = `${path}.${process.pid}.${uniqueName()}.tmp`;
try {
writeFileSync(partial, data, { mode: FILE_MODE });
openToAll(partial);
renameSync(partial, path);
}
finally {
rmSync(partial, { force: true });
}
}
function appendJsonLineDurableSync(path, data) {
makeDirectory(dirname(path));
const existed = existsSync(path);
const descriptor = openSync(path, "a", FILE_MODE);
try {
writeFileSync(descriptor, data.endsWith("\n") ? data : `${data}\n`);
fsyncSync(descriptor);
}
finally {
closeSync(descriptor);
}
if (!existed) {
openToAll(path);
fsyncDirectory(dirname(path));
}
}
const journals = new Map();
function journalOf(directory, prefix) {
const journalKey = `${directory}\0${prefix}`;
let journal = journals.get(journalKey);
const met = journal !== undefined;
if (journal && !SHARES_FILES) {
let size = -1;
try {
size = statSync(journal.path).size;
}
catch {
}
if (size !== journal.size)
journal = undefined;
}
if (!journal) {
const writer = process.env.SUPERCOV_EXECUTION_LOG_SHARD?.replace(/[^A-Za-z0-9_-]/g, "_") ?? `pid-${process.pid}`;
journal = { path: resolve(directory, `${prefix}-${writer}-${uniqueName(met)}.mcdc.jsonl`), size: 0 };
journals.set(journalKey, journal);
}
return journal;
}
function appendTo(journal, lines) {
const append = SYNCS_EACH_TEST
? appendJsonLineDurableSync
: journal.size > 0 && !SHARES_FILES ? appendFileSync : appendJsonLineSync;
append(journal.path, lines);
if (!SHARES_FILES)
journal.size += Buffer.byteLength(lines);
}
function appendEvidenceRecord(directory, prefix, payload) {
const journal = journalOf(directory, prefix);
const piece = 16384;
const log = payload.server?.log ?? payload.runtime?.[0]?.log;
if (log?.ids.length >= piece) {
const { ids } = log;
const numbers = '"ids":[]';
log.ids = [];
const [before, after] = JSON.stringify(payload).split(numbers);
log.ids = ids;
makeDirectory(directory);
const descriptor = openSync(journal.path, "a", FILE_MODE);
const write = text => {
writeFileSync(descriptor, text);
journal.size += Buffer.byteLength(text);
};
try {
write(before + numbers.slice(0, -1));
for (let at = 0; at < ids.length; at += piece)
write((at ? "," : "") + ids.slice(at, at + piece).join(","));
write(`]${after}\n`);
fsyncSync(descriptor);
}
finally {
closeSync(descriptor);
}
openToAll(journal.path);
fsyncDirectory(directory);
return;
}
appendTo(journal, `${JSON.stringify(payload)}\n`);
}
function appendEvidenceRecords(directory, prefix, payloads) {
for (let at = 0; at < payloads.length; at += 1024)
appendTo(journalOf(directory, prefix), payloads.slice(at, at + 1024).map((payload) => `${JSON.stringify(payload)}\n`).join(""));
}
module.exports = {
__proto__: null,
appendEvidenceRecord,
appendEvidenceRecords,
appendJsonLineDurableSync,
appendJsonLineSync,
atomicWriteFileSync,
instanceToken,
ownCrypto,
sha256Hex,
writeFileWhole,
};
},
"./authoredView.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const Module = require("node:module");
const fs = require("node:fs");
const { dirname, isAbsolute, relative, resolve, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { files, measuredFiles } = require("./processStart.cjs");
function installAuthoredSourceView() {
const authored = measuredFiles();
const authoredRoot = resolve(__dirname, ".authored") + sep;
const changedRoot = resolve(__dirname, ".changed") + sep;
const workspace = resolve(__dirname, "../..") + sep;
const roots = [...new Set([workspace, (() => {
try {
return files.realpathSync(workspace);
}
catch {
return workspace;
}
})()])];
const inside = (path) => {
if (typeof path !== "string" && !(path instanceof URL))
return undefined;
let absolute;
try {
absolute = resolve(path instanceof URL ? fileURLToPath(path) : path);
}
catch {
return undefined;
}
for (const root of roots) {
const local = relative(root, absolute);
if (local !== ".." && !local.startsWith(`..${sep}`) && !isAbsolute(local))
return local.split(sep).join("/");
}
return undefined;
};
const { existsSync: exists, mkdirSync: makeDirectory } = fs;
const authoredPath = (path) => {
const local = inside(path);
if (local === undefined || !authored.has(local))
return path;
const changed = resolve(changedRoot, local);
return exists(changed) ? changed : resolve(authoredRoot, local);
};
const changedPath = (path) => {
const local = inside(path);
if (local === undefined || !authored.has(local))
return path;
const changed = resolve(changedRoot, local);
makeDirectory(dirname(changed), { recursive: true });
return changed;
};
const supercovPath = (path) => typeof path === "string" && path.split(/[\\/]/).includes(".supercov");
const hidden = (entry) => {
if (typeof entry === "string")
return supercovPath(entry);
if (entry instanceof Uint8Array)
return supercovPath(new TextDecoder().decode(entry));
const parent = inside(entry?.parentPath ?? entry?.path ?? "");
return entry?.name === ".supercov" || supercovPath(parent);
};
const listed = (path, entries) => inside(path) === undefined || !Array.isArray(entries)
? entries
: entries.filter((entry) => !hidden(entry));
const { readFileSync: readSync, readFile: readCallback, readdirSync: listSync, readdir: listCallback } = fs;
const { readFile: readPromise, readdir: listPromise, writeFile: writePromise } = fs.promises;
const { writeFileSync: writeSync, writeFile: writeCallback } = fs;
fs.writeFileSync = function writeFileSync(path, ...rest) {
return Reflect.apply(writeSync, this, [changedPath(path), ...rest]);
};
fs.writeFile = function writeFile(path, ...rest) {
return Reflect.apply(writeCallback, this, [changedPath(path), ...rest]);
};
fs.promises.writeFile = function writeFile(path, ...rest) {
return Reflect.apply(writePromise, this, [changedPath(path), ...rest]);
};
fs.readFileSync = function readFileSync(path, ...rest) {
return Reflect.apply(readSync, this, [authoredPath(path), ...rest]);
};
fs.readFile = function readFile(path, ...rest) {
return Reflect.apply(readCallback, this, [authoredPath(path), ...rest]);
};
fs.promises.readFile = function readFile(path, ...rest) {
return Reflect.apply(readPromise, this, [authoredPath(path), ...rest]);
};
fs.readdirSync = function readdirSync(path, ...rest) {
return listed(path, Reflect.apply(listSync, this, [path, ...rest]));
};
fs.readdir = function readdir(path, ...rest) {
const callback = rest.at(-1);
if (typeof callback !== "function")
return Reflect.apply(listCallback, this, [path, ...rest]);
return Reflect.apply(listCallback, this, [path, ...rest.slice(0, -1), (error, entries) => callback(error, error ? entries : listed(path, entries))]);
};
fs.promises.readdir = async function readdir(path, ...rest) {
return listed(path, await Reflect.apply(listPromise, this, [path, ...rest]));
};
Module.syncBuiltinESMExports();
}
module.exports = { installAuthoredSourceView };
},
"./beforeProgram.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { sep } = require("node:path");
const { pathToFileURL } = require("node:url");
const { askBuiltin, askEveryBuiltin, builtin, commandSummary, hidesBuiltins, installRuntime, isNpm, leaveAtOnce, maps, measuredFiles, modules, noteListeners, onBuiltin, own: compiled, part, programLoad, recordExecution, registerHooks, setRuntime, setup, writeNodeTestProcessTime, writePlaywrightCacheWhole } = require("./processStart.cjs");
module.exports = async function beforeProgram() {
const own = pathToFileURL(__dirname + sep).href;
const Module = builtin("node:module");
const fs = builtin("node:fs");
const { types } = builtin("node:util");
const { env, execArgv } = process;
const { uptime } = process;
const entrypoint = process.argv[1]?.replaceAll("\\", "/") ?? "";
const root = env.SUPERCOV_PROJECT_ROOT?.replaceAll("\\", "/");
const projectRoot = root?.endsWith("/") ? root.slice(0, -1) : root;
const promisifyCustom = Symbol.for("nodejs.util.promisify.custom");
onBuiltin("child_process", (childProcess) => {
for (const method of ["spawn", "spawnSync", "exec", "execSync", "execFile", "execFileSync", "fork"]) {
const original = childProcess[method];
const launch = (...args) => part("./launchSupervisor.cjs").superviseLaunch(childProcess, method, original, args);
if (typeof original[promisifyCustom] === "function")
Object.defineProperty(launch, promisifyCustom, {
configurable: true,
value: (...args) => part("./launchSupervisor.cjs").promisified(launch, args),
});
Object.defineProperty(childProcess, method, { configurable: true, enumerable: true, writable: true, value: launch });
}
});
recordExecution({
event: "process",
cwd: process.cwd(),
command: commandSummary(process.argv),
entrypoint: process.argv[1],
});
const ownMapsFlag = (env.NODE_OPTIONS ?? "").split(" ").filter((option) => option === "--enable-source-maps").length === 1 &&
!execArgv.includes("--enable-source-maps");
const leaveMaps = () => typeof Module.setSourceMapsSupport === "function"
? Module.setSourceMapsSupport(false)
: process.setSourceMapsEnabled?.(false);
if (isNpm()) {
if (ownMapsFlag)
leaveMaps();
return;
}
setup.underway = true;
writePlaywrightCacheWhole();
Object.defineProperty(globalThis, Symbol.for("supercov.wrapImportedCapability"), {
configurable: true,
writable: true,
value: (value) => part("./launchSupervisor.cjs").wrapImportedCapability(value),
});
if (!process.__SUPERCOV_DIAGNOSTIC_REPORTER__ &&
[env.SUPERCOV_VERBOSE, env.SUPERCOV_DEBUG].some((value) => value === "1" || value === "true" || value === "yes"))
part("./diagnostics.cjs");
const hooks = part("./moduleHooks.cjs");
if (execArgv.includes("--check") || execArgv.includes("-c"))
leaveMaps();
else if (ownMapsFlag &&
typeof Module.setSourceMapsSupport === "function" &&
!hooks.holdMaps())
Module.setSourceMapsSupport(true, { nodeModules: false, generatedCode: true });
if (!hooks.LOAD_HOOK)
setRuntime(await modules.import("./runtime.mjs"));
if (env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1" ||
env.SUPERCOV_DIRECT_INSTRUMENTATION === "1") {
installRuntime();
globalThis.__supercovRuntime ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
}
function reachRuntime(context) {
try {
Object.defineProperty(context, "__SUPERCOV_DIRECT_RUNTIME__", {
configurable: true,
enumerable: false,
get: () => globalThis.__SUPERCOV_DIRECT_RUNTIME__ ?? process.__SUPERCOV_DIRECT_RUNTIME__,
set(value) {
Object.defineProperty(context, "__SUPERCOV_DIRECT_RUNTIME__", {
configurable: true, enumerable: false, writable: true, value,
});
},
});
}
catch { }
}
onBuiltin("vm", (vm) => {
const { createContext, runInContext, runInNewContext } = vm;
vm.createContext = function createContextWithRuntime(...parameters) {
const context = Reflect.apply(createContext, this, parameters);
if (parameters[1]?.name === "Edge Runtime")
reachRuntime(context);
return context;
};
if (measuredFiles().size === 0)
return;
const withRuntime = (context) => {
if (context !== null && (typeof context === "object" || typeof context === "function") &&
!Object.prototype.hasOwnProperty.call(context, "__SUPERCOV_DIRECT_RUNTIME__"))
reachRuntime(context);
};
vm.runInContext = function runInContextMeasured(code, context, ...rest) {
const copy = part("./sourceText.cjs").copyOf(code);
if (copy === undefined)
return Reflect.apply(runInContext, this, [code, context, ...rest]);
withRuntime(context);
return Reflect.apply(runInContext, this, [copy, context, ...rest]);
};
vm.runInNewContext = function runInNewContextMeasured(code, context, ...rest) {
const copy = part("./sourceText.cjs").copyOf(code);
if (copy === undefined)
return Reflect.apply(runInNewContext, this, [code, context, ...rest]);
const sandbox = context ?? {};
withRuntime(sandbox);
return Reflect.apply(runInNewContext, this, [copy, sandbox, ...rest]);
};
});
if (measuredFiles().size > 0) {
const names = new Set();
for (const file of measuredFiles())
names.add(file.slice(file.lastIndexOf("/") + 1));
const asAuthored = (target, above) => {
const url = target instanceof URL;
if (typeof target !== "string" && !url)
return target;
const path = url ? target.pathname : target;
const name = path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);
if (name !== "." && name !== ".." && name !== "" && !names.has(name) && !(url && name.includes("%")))
return target;
return hooks.isLoading() ? target : part("./sourceText.cjs").asAuthored(target, above);
};
const { readFileSync: readSync, readFile: readCallback } = fs;
fs.readFileSync = function readFileSync(target, ...rest) {
return Reflect.apply(readSync, this, [asAuthored(target, readFileSync), ...rest]);
};
if (readSync === maps.readFileSync)
maps.readFileSync = fs.readFileSync;
fs.readFile = function readFile(target, ...rest) {
return Reflect.apply(readCallback, this, [asAuthored(target, readFile), ...rest]);
};
const promises = Object.getOwnPropertyDescriptor(fs, "promises");
let changed = false;
Object.defineProperty(fs, "promises", {
...promises,
get() {
const made = Reflect.apply(promises.get, this, []);
if (!changed) {
changed = true;
const { readFile: readPromise } = made;
made.readFile = function readFile(target, ...rest) {
return Reflect.apply(readPromise, this, [asAuthored(target, readFile), ...rest]);
};
}
return made;
},
});
onBuiltin("fs/promises", () => fs.promises);
}
onBuiltin("worker_threads", (workerThreads) => {
const NativeWorker = workerThreads.Worker;
const registerArgument = `--import=${own}register.mjs`;
const appendRegister = values => values.some(value => value === registerArgument || value.includes("/.supercov/node_modules/register.mjs"))
? values
: [...values, registerArgument];
workerThreads.Worker = class SupercovWorker extends NativeWorker {
constructor(filename, options = {}) {
const workerOptions = { ...options };
let workerEntrypoint = filename;
if (options.eval === true && typeof filename === "string") {
workerEntrypoint = `import(${JSON.stringify(`${own}register.mjs`)}).then(() => {\n${filename}\n}).catch(error => queueMicrotask(() => { throw error; }));`;
}
if (options.eval !== true && options.execArgv !== undefined)
workerOptions.execArgv = appendRegister(options.execArgv);
super(workerEntrypoint, {
...workerOptions,
});
}
};
});
const installed = entrypoint.includes("/node_modules/");
const isPlaywrightEntrypoint = installed && /\/(?:node_modules\/\.bin\/playwright|node_modules\/(?:@playwright\/test|playwright)\/(?:cli\.js|.*\/program\.js))$/.test(entrypoint);
const isJestEntrypoint = installed && /\/node_modules\/(?:\.bin\/jest|(?:jest|jest-cli)\/bin\/jest\.js)$/.test(entrypoint);
const generatedPlaywrightConfig = env.SUPERCOV_GENERATED_PLAYWRIGHT_CONFIG;
if (generatedPlaywrightConfig && isPlaywrightEntrypoint) {
env.SUPERCOV_INSIDE_PLAYWRIGHT = "1";
env.SUPERCOV_PLAYWRIGHT_WORKER = "0";
}
if (installed &&
(/\/node_modules\/(?:\.bin\/(?:eslint|eslint_d|prettier|standard|semistandard|ts-standard|xo|jshint|tslint)$|(?:eslint|eslint_d|prettier|standard|semistandard|ts-standard|xo|jshint|tslint)\/)/.test(entrypoint) ||
(/\/node_modules\/(?:\.bin\/(?:tsc|vue-tsc)$|(?:typescript|vue-tsc)\/bin\/)/.test(entrypoint) &&
process.argv.includes("--noEmit"))))
part("./authoredView.cjs").installAuthoredSourceView();
process.__SUPERCOV_FAILURE_OUTPUT__ ??= (runner) => part("./failureOutput.cjs").supercovFailureOutput(runner);
if (globalThis[Symbol.for("source-map-support/sharedData")])
part("./failureOutput.cjs").adoptSourceMapSupport();
let printer = isJestEntrypoint
? "jest"
: env.TAP_CHILD_ID || (installed && /\/node_modules\/(?:\.bin\/tap$|tap\/|@tapjs\/run\/)/.test(entrypoint))
? "tap"
: undefined;
if (printer)
process.__SUPERCOV_FAILURE_OUTPUT__(printer);
process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__ ??= (tool) => part("./coverageTools.cjs").noteSkippedCoverageThresholds(tool);
if (installed && /\/(?:c8|nyc|karma)(?:\.js)?$/.test(entrypoint))
part("./coverageTools.cjs").adaptCoverageTool(entrypoint);
const typescriptHandler = Module._extensions[".ts"];
const loaderData = {
typescriptRequireHook: typeof typescriptHandler === "function" && typescriptHandler.name !== "loadTS",
supportFile: env.SUPERCOV_SUPPORT_DIR ? part("./supportNotes.cjs").noteSupport(env.SUPERCOV_SUPPORT_DIR) : undefined,
missingFile: env.SUPERCOV_MISSING_LOADS,
};
hooks.initialize(loaderData);
if (env.SUPERCOV_INSIDE_VITEST === "1" && env.SUPERCOV_COMPILE_CACHE && env.SUPERCOV_STRONG !== "1" &&
/\/node_modules\/(?:vitest\/dist\/workers?|tinypool\/dist\/entry)\//.test(entrypoint))
hooks.rememberStart(env.SUPERCOV_COMPILE_CACHE + sep + "resolved-start");
if (loaderData.missingFile)
Module._resolveFilename = hooks.resolvingInCopy(Module._resolveFilename);
const EXPORT_KEY_LIMIT = 200;
let firstIndexKeys;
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
return firstIndexKeys ??= Array.from({ length: EXPORT_KEY_LIMIT }, (_, index) => String(index));
}
return Reflect.ownKeys(object);
}
const exportedValues = new WeakSet();
function inspectExports(value, depth = 0) {
if (((!value || typeof value !== "object") && typeof value !== "function") ||
depth > 2)
return;
const object = value;
if (exportedValues.has(object))
return;
exportedValues.add(object);
if (typeof value === "function") {
const build = Object.getOwnPropertyDescriptor(value, "build");
if (build && typeof build.value === "function" && build.writable)
part("./launchSupervisor.cjs").patchBuilder(value);
}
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
}
}
}
let resolveHooks;
let resolveRegistered = true;
let resolveOffDuringRequire = hooks.RESOLVE_HOOK;
const resolveBack = () => {
if (!resolveRegistered) {
resolveHooks = registerHooks({ resolve: hooks.resolveSync });
resolveRegistered = true;
}
};
const replacements = new Map();
const JEST = /(?:^|[\\/])(?:jest|jest-cli|@jest[\\/]core|jest-runner)(?:[\\/]|$)/;
const load = programLoad();
Module._load = function supercovLoad(request, parent, isMain, options = undefined) {
const named = typeof request === "string";
if (named) {
const replacement = replacements.get(request);
if (replacement !== undefined) {
const given = replacement(parent);
if (given !== undefined)
return given;
}
askBuiltin(request);
if (printer === undefined && request.includes("jest") && JEST.test(request)) {
printer = "jest";
process.__SUPERCOV_FAILURE_OUTPUT__(printer);
}
}
if (resolveRegistered && resolveOffDuringRequire) {
resolveHooks.deregister();
resolveRegistered = false;
}
try {
const exports = load.call(this, request, parent, isMain, options);
inspectExports(exports);
if (named && request.includes("source-map-support"))
part("./failureOutput.cjs").adoptSourceMapSupport();
return exports;
}
finally {
resolveBack();
}
};
const ADDED_TO = /[\\/](?:next[\\/]dist[\\/](?:build[\\/]output[\\/]log|server[\\/]config|lib[\\/]verify-typescript-setup)|send[\\/]index|jest-runtime[\\/]build[\\/]index)\.js$/;
const compile = Module.prototype._compile;
Module.prototype._compile = function _compile(content, filename, ...rest) {
resolveBack();
if (typeof content === "string" && typeof filename === "string") {
if (ADDED_TO.test(filename))
content = part("./frameworks.cjs").appended(content, filename);
content = hooks.NODE_COVERAGE_FILTERS
? hooks.mapToCopy(content, filename)
: hooks.compiled(content, filename);
}
return Reflect.apply(compile, this, [content, filename, ...rest]);
};
if (hooks.RESOLVE_HOOK) {
resolveHooks = registerHooks({ resolve: hooks.resolveSync });
if (hooks.LOAD_HOOK) {
const sharedTypes = env.SUPERCOV_NODE_TYPES && part("./nodeTypes.cjs").reader();
registerHooks({
load(url, context, nextLoad) {
resolveBack();
const loaded = hooks.loadSync(url, context, nextLoad);
if (sharedTypes && resolveOffDuringRequire && loaded.format === "module-typescript")
return sharedTypes(url, loaded);
return loaded;
},
});
}
else {
const { load: loadFile } = Module.prototype;
Module.prototype.load = function load(...args) {
resolveBack();
hooks.countLoad();
return Reflect.apply(loadFile, this, args);
};
}
Module.registerHooks = function (...args) {
resolveBack();
resolveOffDuringRequire = false;
hidesBuiltins();
if (args[0]?.load)
hooks.leaveToNode();
return Reflect.apply(registerHooks, this, args);
};
if (env.PWTEST_CACHE_DIR) {
const registerOffThread = Module.register;
let cacheThreadRegistered = false;
Module.register = function (...args) {
if (!cacheThreadRegistered) {
cacheThreadRegistered = true;
registerOffThread.call(this, new URL("./playwrightCacheThread.mjs", own));
}
return registerOffThread.apply(this, args);
};
}
}
else {
Module.register(new URL("./resolve-loader.mjs", own), { data: loaderData });
askEveryBuiltin();
}
setup.underway = false;
Module.syncBuiltinESMExports();
if (env.SUPERCOV_DEBUG === "1") {
console.error("[supercov] preload", { entrypoint });
}
if (installed || env.SUPERCOV_STRONG === "1" || env.SUPERCOV_STRONG_JOB || env.TAP_CHILD_ID ||
["/vitest", "/vitest.js", "/vitest.mjs"].some((name) => entrypoint.endsWith(name)))
await part("./runnerEntry.cjs").adaptRunnerEntry(entrypoint);
if (env.NODE_TEST_CONTEXT && env.SUPERCOV_EVIDENCE_DIR && entrypoint) {
const timed = env.NODE_TEST_CONTEXT === "child-v8" && !env.SUPERCOV_STRONG;
const runId = env.SUPERCOV_RUN_ID;
let endTopLevel;
noteListeners();
process.once("exit", function supercovEnds(code) {
if (timed)
writeNodeTestProcessTime(entrypoint, uptime() * 1e3, part("./runtime.mjs").flushBufferedBackgroundEvidence(runId));
endTopLevel?.(code);
leaveAtOnce(code);
});
Object.defineProperty(globalThis, "__SUPERCOV_UNSCOPED_ASSERTION__", {
configurable: true,
writable: true,
value() {
if (endTopLevel === undefined && !(globalThis[Symbol.for("supercov.nodeTestRegistrations")] > 0))
endTopLevel = part("./nodeTestTopLevel.cjs").beginTopLevel(entrypoint);
},
});
}
if ((isJestEntrypoint || env.JEST_WORKER_ID) && env.SUPERCOV_EVIDENCE_DIR)
installRuntime();
if (isJestEntrypoint && env.SUPERCOV_EVIDENCE_DIR)
part("./runnerEntry.cjs").useGeneratedJestConfig();
if (generatedPlaywrightConfig && isPlaywrightEntrypoint)
await part("./playwrightEntry.cjs").useGeneratedPlaywrightConfig(generatedPlaywrightConfig);
if (env.SUPERCOV_CJS_INTERCEPT === "1" &&
env.SUPERCOV_INSIDE_PLAYWRIGHT === "1" &&
(isPlaywrightEntrypoint || env.SUPERCOV_PLAYWRIGHT_WORKER !== "0" ||
/\/node_modules\/(?:@playwright\/test|playwright)\//.test(entrypoint)) &&
env.SUPERCOV_INSIDE_VITEST !== "1" &&
env.VITEST !== "true") {
const { target, forFile } = await part("./playwrightEntry.cjs").playwrightWrapper();
replacements.set(target, forFile);
}
if (env.SUPERCOV_CJS_INTERCEPT === "1") {
const belongsToProject = (parentFile) => Boolean(projectRoot &&
parentFile?.startsWith(`${projectRoot}/`) &&
!parentFile.includes("/node_modules/") &&
!parentFile.startsWith(`${projectRoot}/.supercov/`));
const nodeTest = (request) => (parent) => {
const parentFile = parent?.filename?.replaceAll("\\", "/");
const project = belongsToProject(parentFile);
if (env.SUPERCOV_DEBUG === "1")
console.error("[supercov] node:test CJS request", { parentFile, projectRoot, belongsToProject: project });
return (request === "test" ? project : parentFile && !parentFile.includes("/.supercov/node_modules/"))
? part("./nodeTest.cjs")
: undefined;
};
const nodeAssert = (adapter) => (parent) => belongsToProject(parent?.filename?.replaceAll("\\", "/")) ? part(adapter) : undefined;
replacements.set("test", nodeTest("test")).set("node:test", nodeTest("node:test"));
for (const name of ["assert", "node:assert"])
replacements.set(name, nodeAssert("./nodeAssert.cjs"))
.set(`${name}/strict`, nodeAssert("./nodeAssertStrict.cjs"));
}
else if (maps.stack !== undefined)
for (const name of ["assert", "node:assert", "assert/strict", "node:assert/strict"])
replacements.set(name, (parent) => hooks.beforeNodeAsserts(maps.held.get(parent?.filename)));
compiled?.keepAtExit?.();
};
},
"./childProcesses.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { resolve } = require("node:path");
const { builtin, onBuiltin, own } = require("./processStart.cjs");
if (process.env.SUPERCOV_NODE_TEST_PARENT) {
if (process.env.SUPERCOV_NODE_TEST_PARENT === String(process.ppid))
process[Symbol.for("supercov.nodeTestEntry")] = process.argv[1];
delete process.env.SUPERCOV_NODE_TEST_PARENT;
}
function keepWorkerArguments(options) {
const inherited = options.envPairs.findLast(pair => pair.startsWith("NODE_OPTIONS="));
const own = /--enable-source-maps (--import=file:\S+\/\.supercov\/node_modules\/register\.mjs) --require=("(?:\\.|[^"\\])*v8CoverageHook\.cjs"|\S+v8CoverageHook\.cjs)/.exec(inherited);
if (!own || !options.args.includes(own[1]))
return;
const path = own[2].startsWith('"') ? own[2].slice(1, -1).replace(/\\(.)/g, "$1") : own[2];
const hook = "--require=" + path;
if (!options.args.includes(hook))
return;
const user = inherited.slice("NODE_OPTIONS=".length, own.index) + inherited.slice(own.index + own[0].length);
const maps = /(?:^|\s)"?--enable[-_]source[-_]maps\b/.test(user) ||
process.execArgv.some(arg => /^--enable[-_]source[-_]maps\b/.test(arg));
options.args = options.args.filter(arg => arg !== own[1] && arg !== hook && (maps || arg !== "--enable-source-maps"));
}
const PATCHED = Symbol.for("supercov.v8CoverageSpawn");
const testRunner = process.execArgv.includes("--test");
if (!globalThis[PATCHED]) {
globalThis[PATCHED] = true;
if (testRunner) {
superviseSpawn(builtin("node:child_process"));
own?.keepAtExit?.();
}
else
onBuiltin("child_process", superviseSpawn);
}
function superviseSpawn(childProcess) {
const prototype = childProcess.ChildProcess.prototype;
const original = prototype.spawn;
const isolated = testRunner && !process.env.NODE_TEST_CONTEXT;
const runner = testRunner && process.versions.node.startsWith("22.");
prototype.spawn = function supercovSpawn(options) {
if (runner && /\.m?ts$/.test(options?.args?.at(-1)) &&
options.envPairs?.some(pair => pair.startsWith("NODE_TEST_CONTEXT=")))
require("./nodeTypes.cjs").forWorker(options);
if (isolated && options?.envPairs?.includes("NODE_TEST_CONTEXT=child-v8")) {
keepWorkerArguments(options);
options.envPairs.push(`SUPERCOV_NODE_TEST_PARENT=${process.pid}`);
}
const launched = Reflect.apply(original, this, arguments);
const pair = Array.isArray(options?.envPairs)
? options.envPairs.findLast((entry) => typeof entry === "string" && entry.startsWith("NODE_V8_COVERAGE="))?.slice("NODE_V8_COVERAGE=".length)
: process.env.NODE_V8_COVERAGE;
if (pair) {
const directory = resolve(typeof options?.cwd === "string" ? options.cwd : process.cwd(), pair);
const forNode = [...process.execArgv, ...(process.env.NODE_OPTIONS ?? "").split(/\s+/)].includes("--experimental-test-coverage") &&
directory === resolve(process.env.NODE_V8_COVERAGE ?? "");
this.once("exit", () => require("./v8Coverage.cjs").rewriteV8Coverage(directory, forNode));
}
return launched;
};
}
},
"./coverageTools.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const Module = require("node:module");
const { resolve } = require("node:path");
const { files } = require("./processStart.cjs");
function noteSkippedCoverageThresholds(tool) {
if (process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS_NOTED__)
return;
process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS_NOTED__ = true;
console.error(`[supercov] ${tool}'s coverage thresholds were not checked: under Supercov, ${tool} measures the instrumented copy, probes included. Supercov's own report has this run's coverage.`);
}
function skipKarmaCoverageCheck() {
try {
const plugin = Module.createRequire(resolve(process.cwd(), "package.json"))("karma-coverage");
const entry = plugin?.["reporter:coverage"];
if (!Array.isArray(entry) || typeof entry[1] !== "function")
return;
const Reporter = entry[1];
function CoverageReporter(rootConfig, ...rest) {
const options = rootConfig?.coverageReporter;
if (options && Object.prototype.hasOwnProperty.call(options, "check")) {
delete options.check;
process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__("karma-coverage");
}
return Reflect.construct(Reporter, [rootConfig, ...rest], new.target);
}
CoverageReporter.$inject = Reporter.$inject;
CoverageReporter.prototype = Reporter.prototype;
plugin["reporter:coverage"] = [entry[0], CoverageReporter];
}
catch (error) {
if (process.env.SUPERCOV_DEBUG === "1")
console.error("[supercov] karma-coverage's check stays as configured", error);
}
}
function keepImplicitElse(toolRequire) {
try {
const path = toolRequire.resolve("istanbul-lib-source-maps/lib/get-mapping.js");
const getMapping = toolRequire(path);
const cached = Module._cache[path];
if (typeof getMapping !== "function" || !cached)
return;
let lastSource;
cached.exports = function getMappingKeepingImplicitElse(sourceMap, location, originalFile) {
const mapping = getMapping(sourceMap, location, originalFile);
if (mapping) {
lastSource = mapping.source;
return mapping;
}
const implicit = location?.start?.line === undefined && location?.end?.line === undefined;
const source = lastSource;
lastSource = undefined;
return implicit && source !== undefined ? { source, loc: location } : mapping;
};
}
catch (error) {
if (process.env.SUPERCOV_DEBUG === "1")
console.error("[supercov] nyc keeps its own remapping", error);
}
}
function skipCoverageThresholds(tool) {
const skipped = async function skippedCoverageThresholds() {
process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__(tool);
};
try {
const toolRequire = Module.createRequire(files.realpathSync(process.argv[1]));
if (tool === "c8") {
toolRequire("../lib/commands/check-coverage.js").checkCoverages = skipped;
}
else {
keepImplicitElse(toolRequire);
const NYC = toolRequire("../index.js");
NYC.prototype.checkCoverage = skipped;
const collect = NYC.prototype.getCoverageMapFromAllCoverageFiles;
if (typeof collect === "function") {
NYC.prototype.getCoverageMapFromAllCoverageFiles = function getCoverageMapFromAllCoverageFiles(...args) {
this.config.excludeAfterRemap = false;
return Reflect.apply(collect, this, args);
};
}
}
}
catch (error) {
if (process.env.SUPERCOV_DEBUG === "1")
console.error(`[supercov] ${tool}'s coverage thresholds stay as configured`, error);
}
}
function adaptCoverageTool(entrypoint) {
const tool = /\/node_modules\/(?:\.bin\/(c8|nyc)|(c8|nyc)\/bin\/(?:c8|nyc)\.js)$/.exec(entrypoint);
if (tool)
skipCoverageThresholds(tool[1] ?? tool[2]);
if (/\/node_modules\/(?:\.bin\/karma|karma\/bin\/karma)$/.test(entrypoint))
skipKarmaCoverageCheck();
}
module.exports = { adaptCoverageTool, noteSkippedCoverageThresholds };
},
"./diagnostics.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const fs = require("node:fs");
process.__SUPERCOV_DIAGNOSTIC_REPORTER__ = true;
const ownerFile = process.env.SUPERCOV_DIAGNOSTIC_OWNER_FILE;
let ownerDescriptor;
try {
if (ownerFile)
ownerDescriptor = fs.openSync(ownerFile, "wx");
}
catch {
}
if (ownerDescriptor !== undefined) {
const configuredInterval = Number(process.env.SUPERCOV_DIAGNOSTIC_INTERVAL_MS ?? 60_000);
const intervalMs = Number.isSafeInteger(configuredInterval) && configuredInterval > 0
? configuredInterval
: 60_000;
const reportResources = () => {
const resources = typeof process.getActiveResourcesInfo === "function"
? process.getActiveResourcesInfo()
: [];
const counts = Object.fromEntries([...new Set(resources)].sort().map(resource => [
resource,
resources.filter(candidate => candidate === resource).length,
]));
console.error(`[supercov:active-resources] ${JSON.stringify({
            pid: process.pid,
            ppid: process.ppid,
            uptimeMs: Math.round(process.uptime() * 1000),
            resources: counts,
        })}`);
};
const diagnosticTimer = setInterval(reportResources, intervalMs);
diagnosticTimer.unref();
process.once("exit", () => {
clearInterval(diagnosticTimer);
try {
fs.closeSync(ownerDescriptor);
}
catch { }
try {
fs.unlinkSync(ownerFile);
}
catch { }
});
}
},
"./failureOutput.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const Module = require("node:module");
const fs = require("node:fs");
const path = require("node:path");
const { fileURLToPath } = require("node:url");
const { basename, isAbsolute, resolve, sep } = path;
const { files, measuredFiles } = require("./processStart.cjs");
const failureOutput = { readers: [], installed: false };
function supercovFailureOutput(runner) {
const reader = {
jest: { prints: /[\\/](?:jest-message-util|istanbul-reports)[\\/]/, names: false, composes: true },
vitest: { prints: /[\\/]vitest[\\/]dist[\\/]/, names: true },
tap: { prints: /[\\/](?:@tapjs[\\/](?:stack|reporter)|prismjs-terminal|libtap|cardinal)[\\/]/, names: false },
}[runner];
if (reader && !failureOutput.readers.includes(reader.prints.source)) {
failureOutput.readers.push(reader.prints.source);
failureOutput.prints = new RegExp(failureOutput.readers.join("|"));
failureOutput.names || (failureOutput.names = reader.names);
failureOutput.composes || (failureOutput.composes = reader.composes === true);
}
if (failureOutput.installed)
return;
failureOutput.installed = true;
const rewritten = measuredFiles();
const copies = (() => {
const copy = resolve(__dirname, "../..") + sep;
try {
return [...new Set([copy, `${files.realpathSync(copy)}${sep}`])];
}
catch {
return [copy];
}
})();
const projects = copies
.filter((copy) => /[\\/]\.supercov[\\/]workspaces[\\/]workspace(?:-\d+)?[\\/][^\\/]+[\\/]$/.test(copy))
.map((copy) => resolve(copy, "../../../..") + sep);
const rewrittenUnder = (roots, file) => {
if (typeof file !== "string")
return undefined;
const named = sep === "\\" ? file.split("/").join(sep) : file;
for (const root of roots) {
if (named.startsWith(root)) {
const local = named.slice(root.length).split(sep).join("/");
return rewritten.has(local) ? local : undefined;
}
}
return undefined;
};
const kept = (name, file) => resolve(__dirname, name, file);
const calledByPrinter = (above) => {
const holder = {};
const limit = Error.stackTraceLimit;
try {
Error.stackTraceLimit = 1;
Error.captureStackTrace(holder, above);
}
finally {
Error.stackTraceLimit = limit;
}
return failureOutput.prints.test(String(holder.stack).split("\n")[1] ?? "");
};
const mapComment = "\n//# sourceMappingURL=data:application/json;base64,";
const namedForItself = (file, contents) => {
const text = typeof contents === "string" ? contents : contents.toString("utf8");
const found = text.lastIndexOf(mapComment);
if (found < 0)
return contents;
const encoded = text.slice(found + mapComment.length).trimEnd();
if (/\s/.test(encoded))
return contents;
try {
const map = JSON.parse(Buffer.from(encoded, "base64").toString("utf8"));
map.sources = [basename(file)];
const renamed = `${text.slice(0, found + mapComment.length)}${Buffer.from(JSON.stringify(map)).toString("base64")}\n`;
return typeof contents === "string" ? renamed : Buffer.from(renamed, "utf8");
}
catch {
return contents;
}
};
const digits = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const decoded = (mappings) => {
const lines = [];
const state = [0, 0, 0, 0, 0];
for (const line of mappings.split(";")) {
const segments = [];
state[0] = 0;
for (const text of line.split(",")) {
if (text === "")
continue;
const fields = [];
let value = 0, shift = 0;
for (const digit of text) {
const bits = digits.indexOf(digit);
value += (bits & 31) << shift;
if (bits & 32) {
shift += 5;
continue;
}
fields.push(value & 1 ? -(value >> 1) : value >> 1);
value = shift = 0;
}
segments.push(fields.map((field, index) => (state[index] += field)));
}
lines.push(segments);
}
return lines;
};
const encoded = (lines) => {
const state = [0, 0, 0, 0, 0];
const number = (value) => {
let rest = value < 0 ? (-value << 1) | 1 : value << 1;
let text = "";
do {
const bits = rest & 31;
rest >>>= 5;
text += digits[rest > 0 ? bits | 32 : bits];
} while (rest > 0);
return text;
};
return lines.map((segments) => {
state[0] = 0;
return segments.map((fields) => fields.map((field, index) => {
const text = number(field - state[index]);
state[index] = field;
return text;
}).join("")).join(",");
}).join(";");
};
const ownMap = (file) => {
const text = readSync(file, "utf8");
const found = text.lastIndexOf(mapComment);
return found < 0 ? undefined : JSON.parse(Buffer.from(text.slice(found + mapComment.length).trimEnd(), "base64").toString("utf8"));
};
const composed = (text) => {
let map;
try {
map = JSON.parse(text);
if (map?.version !== 3 || typeof map.mappings !== "string" || !Array.isArray(map.sources))
return text;
const through = map.sources.map((source, index) => {
if (typeof source !== "string" || rewrittenUnder(copies, source) === undefined)
return undefined;
const own = ownMap(source);
if (!own || own.sourcesContent?.[0] === undefined || map.sourcesContent?.[index] === own.sourcesContent[0])
return undefined;
return { own, lines: decoded(own.mappings) };
});
if (!through.some(Boolean))
return text;
const lines = decoded(map.mappings).map((segments) => segments.map((fields) => {
const inner = fields.length >= 4 ? through[fields[1]] : undefined;
if (!inner)
return fields;
const found = (inner.lines[fields[2]] ?? []).filter((segment) => segment[0] <= fields[3]).pop();
if (!found || found.length < 4)
return [fields[0]];
return [fields[0], fields[1], found[2], found[3], ...fields.slice(4)];
}));
through.forEach((inner, index) => {
if (!inner)
return;
const source = inner.own.sources?.[0];
if (typeof source === "string" && isAbsolute(source))
map.sources[index] = source;
map.sourcesContent ?? (map.sourcesContent = []);
map.sourcesContent[index] = inner.own.sourcesContent[0];
});
map.mappings = encoded(lines);
return JSON.stringify(map);
}
catch {
return text;
}
};
const { readFileSync: readSync, existsSync: exists } = fs;
const { readFile: readPromise } = fs.promises;
const { relative: relativePath } = path;
function supercovReadFileSync(file, ...rest) {
if (!failureOutput.prints)
return Reflect.apply(readSync, this, [file, ...rest]);
const local = rewrittenUnder(copies, typeof file === "string" && !isAbsolute(file) ? resolve(file) : file);
if (local === undefined) {
const contents = Reflect.apply(readSync, this, [file, ...rest]);
return failureOutput.composes && typeof contents === "string" && typeof file === "string" && file.endsWith(".map")
? composed(contents)
: contents;
}
if (calledByPrinter(supercovReadFileSync)) {
const changed = kept(".changed", local);
return Reflect.apply(readSync, this, [exists(changed) ? changed : kept(".authored", local), ...rest]);
}
const contents = Reflect.apply(readSync, this, [file, ...rest]);
return failureOutput.names ? namedForItself(file, contents) : contents;
}
fs.readFileSync = supercovReadFileSync;
for (const [file, cached] of Object.entries(Module._cache)) {
if (/[\\/]graceful-fs[\\/]graceful-fs\.js$/.test(file) && typeof cached?.exports?.readFileSync === "function") {
try {
cached.exports.readFileSync = supercovReadFileSync;
}
catch { }
}
}
fs.promises.readFile = async function supercovReadFile(file, ...rest) {
const contents = await Reflect.apply(readPromise, this, [file, ...rest]);
return failureOutput.names && rewrittenUnder(copies, file) !== undefined && (typeof contents === "string" || Buffer.isBuffer(contents))
? namedForItself(file, contents)
: contents;
};
function supercovRelative(from, to) {
if (!failureOutput.prints)
return Reflect.apply(relativePath, this, [from, to]);
const local = rewrittenUnder(copies, to) === undefined ? rewrittenUnder(projects, to) : undefined;
return local !== undefined && calledByPrinter(supercovRelative)
? Reflect.apply(relativePath, this, [from, copies[0] + local.split("/").join(sep)])
: Reflect.apply(relativePath, this, [from, to]);
}
path.relative = supercovRelative;
Module.syncBuiltinESMExports();
const shared = Symbol.for("source-map-support/sharedData");
function supercovRetrieveSourceMap(source) {
try {
const file = typeof source === "string" && source.startsWith("file://") ? fileURLToPath(source) : source;
if (rewrittenUnder(copies, file) === undefined)
return null;
let code;
for (const read of globalThis[shared]?.retrieveFileHandlers ?? []) {
code = read(file);
if (code)
break;
}
const found = typeof code === "string" ? code.lastIndexOf("//# sourceMappingURL=data:application/json") : -1;
if (found < 0)
return null;
const text = Buffer.from(code.slice(code.indexOf(",", found) + 1).trim(), "base64").toString("utf8");
const through = composed(text);
return through === text ? null : { url: source, map: through };
}
catch {
return null;
}
}
failureOutput.adopt = () => {
const handlers = globalThis[shared]?.retrieveMapHandlers;
if (Array.isArray(handlers) && !handlers.includes(supercovRetrieveSourceMap))
handlers.unshift(supercovRetrieveSourceMap);
};
failureOutput.adopt();
}
function adoptSourceMapSupport() {
supercovFailureOutput();
failureOutput.adopt();
}
module.exports = { adoptSourceMapSupport, supercovFailureOutput };
},
"./frameworks.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const Module = require("node:module");
const { resolve, sep } = require("node:path");
const { files } = require("./processStart.cjs");
const copy = resolve(__dirname, "../..") + sep;
const copies = [...new Set([copy, (() => {
try {
return `${files.realpathSync(copy)}${sep}`;
}
catch {
return copy;
}
})()])];
const quieted = `
;try { typeof warnOnce === "function" && (warnOnce = ((print) => function (...message) {
const text = message[0];
if (typeof text !== "string" || !text.includes("multiple lockfiles"))
    return print.apply(this, message);
const copies = ${JSON.stringify(copies)};
const lines = text.split("\\n");
const listed = (line) => /^\\s+\\* \\S/.test(line);
const kept = lines.filter((line) => !listed(line) || !copies.some((copy) => line.trim().slice(2).startsWith(copy)));
if (!kept.some(listed))
    return undefined;
return print.apply(this, [kept.join("\\n"), ...message.slice(1)]);
})(warnOnce)); } catch {}
`.replace(/\n\s*/g, " ");
const unchecked = process.env.SUPERCOV_STRONG === "1" ? `
;try { loadConfig = ((load) => async function loadConfig(...args) {
const config = await load.apply(this, args);
try {
    if (config && typeof config === "object") config.typescript = { ...(config.typescript || {}), ignoreBuildErrors: true };
} catch {}
return config;
})(loadConfig); } catch {}
`.replace(/\n\s*/g, " ") : "";
const widened = `
;try { loadConfig = ((load) => async function loadConfig(...args) {
const config = await load.apply(this, args);
try {
    const path = require("path"), fs = require("fs");
    const root = config && config.turbopack && config.turbopack.root;
    if (typeof root === "string") {
        const dir = path.resolve(args[1] || process.cwd());
        const held = [fs.realpathSync(path.dirname(require.resolve("next/package.json", { paths: [dir] })))];
        for (let at = dir; at.includes(path.sep + ".supercov" + path.sep); at = path.dirname(at)) {
            try { held.push(fs.realpathSync(path.join(at, "node_modules"))); } catch {}
        }
        let common = fs.realpathSync(root).split(path.sep);
        for (const target of held) {
            const parts = target.split(path.sep);
            let i = 0;
            while (i < common.length && i < parts.length && common[i] === parts[i]) i++;
            common = common.slice(0, i);
        }
        const widened = common.join(path.sep) || path.sep;
        if (widened !== fs.realpathSync(root)) {
            config.turbopack.root = widened;
            config.outputFileTracingRoot = widened;
        }
    }
} catch {}
return config;
})(loadConfig); } catch {}
`.replace(/\n\s*/g, " ");
const append = (content, code) => {
const map = content.lastIndexOf("\n//# sourceMappingURL=");
return map < 0 ? `${content}${code}` : `${content.slice(0, map)}${code}${content.slice(map)}`;
};
const sendAsProject = (() => {
const checkout = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;
const copyRoot = process.env.SUPERCOV_PROJECT_ROOT;
if (!checkout || !copyRoot || checkout === copyRoot)
return "";
const names = (path) => path.replace(/[\\/]$/, "").split(sep);
const copies = [copyRoot];
try {
copies.push(files.realpathSync(copyRoot));
}
catch {
}
return `
;try { containsDotFile = ((dotted) => function containsDotFile(parts) {
    const copies = ${JSON.stringify([...new Set(copies)].map(names))};
    const copy = copies.find((copy) => copy.every((name, at) => name === parts[at]));
    return dotted.call(this, copy ? [...${JSON.stringify(names(checkout))}, ...parts.slice(copy.length)] : parts);
})(containsDotFile); } catch {}
`.replace(/\n\s*/g, " ");
})();
const SEND = /[\\/]node_modules[\\/]send[\\/]index\.js$/;
const KEPT_MAPPINGS = 2_000_000;
const keptMappings = new Map();
let keptLength = 0;
function parsedMappings(library, mappings, sourceRoot) {
const key = `${sourceRoot ?? ""}\0${mappings}`;
let parsed = keptMappings.get(key);
if (parsed) {
keptMappings.delete(key);
}
else {
const { BasicSourceMapConsumer } = Module.createRequire(library)(library);
parsed = Object.create(BasicSourceMapConsumer.prototype);
parsed._parseMappings(mappings, sourceRoot);
if (!Array.isArray(parsed.__generatedMappings) || !Array.isArray(parsed.__originalMappings))
throw new TypeError("a source-map library that keeps its mappings elsewhere");
keptLength += key.length;
}
keptMappings.set(key, parsed);
for (const oldest of keptMappings.keys()) {
if (keptLength <= KEPT_MAPPINGS || oldest === key)
break;
keptMappings.delete(oldest);
keptLength -= oldest.length;
}
return parsed;
}
const SOURCE_MAP_CONSUMER = /[\\/]node_modules[\\/]source-map[\\/]lib[\\/]source-map-consumer\.js$/;
const keptParse = (library) => `
;try { BasicSourceMapConsumer.prototype._parseMappings = ((parse, kept) => function SourceMapConsumer_parseMappings(mappings, sourceRoot) {
    try {
        const parsed = kept(${JSON.stringify(library)}, mappings, sourceRoot);
        this.__generatedMappings = parsed.__generatedMappings;
        this.__originalMappings = parsed.__originalMappings;
    } catch {
        parse.call(this, mappings, sourceRoot);
    }
})(BasicSourceMapConsumer.prototype._parseMappings, require("vm").runInThisContext("process.__SUPERCOV_PARSED_MAPPINGS__")); } catch {}
`.replace(/\n\s*/g, " ");
function jestModule(filename, options, code) {
if (sendAsProject && SEND.test(filename))
return `${code}\n${sendAsProject}`;
if (options?.isInternalModule && SOURCE_MAP_CONSUMER.test(filename))
return `${code}\n${keptParse(filename)}`;
return code;
}
const jestRuntime = `
;try { ((runtime, read) => {
    const reads = (reader, name) => {
        const transform = reader[name];
        reader[name] = function (filename, options) {
            return read(filename, options, transform.call(this, filename, options));
        };
    };
    if (typeof runtime.transformFile === "function")
        return reads(runtime, "transformFile");
    const loads = ["requireInternalModule", "requireModule", "unstable_importModule"].map((name) => [name, runtime[name]]);
    for (const [name, load] of loads)
        runtime[name] = function (...args) {
            for (const [name, load] of loads)
                runtime[name] = load;
            if (this.transformCache)
                reads(Object.getPrototypeOf(this.transformCache), "transform");
            return load.apply(this, args);
        };
})((module.exports.default ?? module.exports).prototype, process.__SUPERCOV_JEST_MODULE__); } catch {}
`.replace(/\n\s*/g, " ");
const entrypoint = process.argv[1]?.replaceAll("\\", "/") ?? "";
let typeChecks = /\/node_modules\/next\/dist\/compiled\/jest-worker\/processChild\.js$/.test(entrypoint) ||
(process.chdir.disabled === true && /\/node_modules\/(?:\.bin\/next$|next\/dist\/)/.test(entrypoint));
function appended(content, filename) {
if (/[\\/]next[\\/]dist[\\/]lib[\\/]verify-typescript-setup\.js$/.test(filename)) {
if (typeChecks) {
typeChecks = false;
require("./authoredView.cjs").installAuthoredSourceView();
}
return content;
}
if (/[\\/]next[\\/]dist[\\/]build[\\/]output[\\/]log\.js$/.test(filename))
return append(content, quieted);
if (/[\\/]next[\\/]dist[\\/]server[\\/]config\.js$/.test(filename))
return append(content, `${widened}${unchecked}`);
if (sendAsProject && SEND.test(filename))
return `${content}\n${sendAsProject}`;
if (/[\\/]jest-runtime[\\/]build[\\/]index\.js$/.test(filename)) {
for (const [name, value] of [["__SUPERCOV_JEST_MODULE__", jestModule], ["__SUPERCOV_PARSED_MAPPINGS__", parsedMappings]])
Object.defineProperty(process, name, { configurable: true, enumerable: false, writable: true, value });
return `${content}\n${jestRuntime}`;
}
return content;
}
module.exports = { appended };
},
"./launchSupervisor.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { isAbsolute, posix, relative, resolve, sep } = require("node:path");
const { pathToFileURL } = require("node:url");
const { commandSummary, recordExecution: record, safeArgument } = require("./processStart.cjs");
const HOST_PATH_KEYS = ["hostPath", "source", "src", "localPath"];
const GUEST_PATH_KEYS = [
"guestPath",
"target",
"destination",
"containerPath",
];
const CACHE_IDENTITY = /^(?:warmup|snapshot|cache)(?:key|tag|id)$/i;
const patchedBuilders = new WeakSet();
const capabilityProxies = new WeakMap();
const importedCapabilityProxies = new WeakMap();
const importedMemberProxies = new WeakMap();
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
function unixGuest(root) {
return process.platform === "win32" && root.startsWith("/") && !root.startsWith("//");
}
function guestFileUrl(root, suffix = "") {
if (unixGuest(root))
return pathToFileURL(posix.resolve(root, suffix), { windows: false }).href;
return pathToFileURL(resolve(root, suffix)).href;
}
function discoverWorkspaceMapping(value, hostRoot, depth = 0) {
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
guestRoot: unixGuest(guestPath)
? posix.resolve(guestPath, local.split(sep).join("/"))
: resolve(guestPath, local),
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
function scopeCapabilityCache(value, fingerprint, depth = 0) {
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
const guestUrl = guestFileUrl(mapping.guestRoot).replace(/\/$/, "");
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
const own = {};
for (const key of Reflect.ownKeys(environment)) {
const value = typeof key === "string" && key.startsWith("SUPERCOV_") ? environment[key] : undefined;
if (value !== undefined)
own[key] = value;
}
return own;
}
function guestCoverageEnvironment(mapping, coverageEnvironment = process.env, existingEnvironment = {}) {
const translated = Object.fromEntries(Object.entries(coverageVariables(coverageEnvironment)).map(([key, value]) => [
key,
value === undefined ? value : replaceRoot(value, mapping),
]));
const registerUrl = guestFileUrl(mapping.guestRoot, ".supercov/node_modules/register.mjs");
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
function wrapCapabilityCallbacks(value, mapping, depth = 0, seen = new WeakMap()) {
if (typeof value === "function") {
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
function wrapCapabilityObject(value, mapping) {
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
function wrapImportedCapability(value) {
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
function promisified(wrapper, args) {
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
if (existingEnvironment?.SUPERCOV_CONTEXT !== undefined)
environment.SUPERCOV_CONTEXT = existingEnvironment.SUPERCOV_CONTEXT;
environment.NODE_OPTIONS = appendNodeImport(existingEnvironment?.NODE_OPTIONS ?? process.env.NODE_OPTIONS, pathToFileURL(resolve(__dirname, "register.mjs")).href);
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
const CRASH_SIGNALS = new Set(["SIGSEGV", "SIGBUS", "SIGILL", "SIGFPE", "SIGABRT", "SIGTRAP", "SIGSYS"]);
function commandLine(args) {
const words = Array.isArray(args[1]) ? args[1] : [];
return [args[0], ...words].map((word) => String(word ?? "")).join(" ");
}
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
function childCoverageDirectory(method, args) {
const index = childOptionsIndex(method, args);
const options = index === undefined ? undefined : args[index];
const environment = options && typeof options === "object" && !Array.isArray(options) && options.env && typeof options.env === "object"
? options.env
: process.env;
const directory = environment.NODE_V8_COVERAGE;
const cwd = options && typeof options === "object" && typeof options.cwd === "string" ? options.cwd : process.cwd();
return directory ? resolve(cwd, directory) : undefined;
}
function watchChild(method, args, run) {
const started = Date.now();
let launched;
try {
launched = run();
}
catch (error) {
noteExit(error?.signal, error?.status, error?.pid, args, started);
throw error;
}
if (method === "spawnSync" || method === "execSync" || method === "execFileSync") {
if (method === "spawnSync")
noteExit(launched?.signal, launched?.status, launched?.pid, args, started);
const coverage = childCoverageDirectory(method, args);
if (coverage)
require("./v8Coverage.cjs").rewriteV8Coverage(coverage);
}
else if (typeof launched?.once === "function")
launched.once("exit", (code, signal) => noteExit(signal, code, launched.pid, args, started));
return launched;
}
function superviseLaunch(childProcess, method, original, args) {
return watchChild(method, args, () => Reflect.apply(original, childProcess, injectChildEnvironment(method, args)));
}
module.exports = {
__proto__: null,
discoverWorkspaceMapping,
guestCoverageEnvironment,
patchBuilder,
promisified,
scopeCapabilityCache,
superviseLaunch,
wrapCapabilityObject,
wrapImportedCapability,
};
},
"./moduleHooks.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const Module = require("node:module");
const fs = require("node:fs");
const { dirname, resolve: resolvePath, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const util = require("node:util");
const { askBuiltin, builtin, files, heldFile, isMeasured, maps, onBuiltin, part, sizesOf } = require("./processStart.cjs");
const { registerHooks } = Module;
const { appendFileSync, closeSync, existsSync, fstatSync, mkdirSync, openSync, readFileSync, readSync, realpathSync, renameSync, writeFileSync } = files;
const [major, minor, patch] = process.versions.node.split(".").map(Number);
const version = major * 1e4 + minor * 1e2 + patch;
const LOAD_HOOK = typeof registerHooks === "function" &&
(version >= 250100 || (major === 24 && version >= 241101) || (major === 22 && version >= 222203));
const OWN_FILES = pathToFileURL(__dirname + sep).href;
const RUNTIME = `${OWN_FILES}runtime.mjs`;
const TARGET = process.env.SUPERCOV_PLAYWRIGHT_MODULE ?? "@playwright/test";
const REPLACEMENT = process.env.SUPERCOV_PLAYWRIGHT_WRAPPER ??
"./.supercov/node_modules/playwright.mjs";
const PROJECT_ROOT = process.env.SUPERCOV_PROJECT_ROOT;
const ORIGINAL_CONFIG = process.env.SUPERCOV_ORIGINAL_PLAYWRIGHT_CONFIG;
const withSlash = (url) => (url.endsWith("/") ? url : `${url}/`);
const withoutSeparator = (path) => (path.endsWith("/") || path.endsWith("\\") ? path.slice(0, -1) : path);
let projectURL;
function belongsToProject(parentURL) {
if (!parentURL || parentURL.includes("/node_modules/"))
return false;
if (ORIGINAL_CONFIG &&
parentURL === pathToFileURL(resolvePath(ORIGINAL_CONFIG)).href)
return false;
if (!PROJECT_ROOT)
return parentURL.includes("/tests/");
projectURL ??= withSlash(pathToFileURL(PROJECT_ROOT).href);
return parentURL.startsWith(projectURL) && !parentURL.startsWith(".supercov/", projectURL.length);
}
function registersTests(parentURL) {
return Boolean(parentURL) && !parentURL.startsWith("node:") && !parentURL.startsWith(OWN_FILES) &&
!parentURL.includes("/.supercov/node_modules/");
}
function registersPlaywrightTests(parentURL) {
return TARGET === "@playwright/test" && registersTests(parentURL) &&
parentURL.includes("/node_modules/") &&
!/\/node_modules\/(?:@playwright\/[^/]+|playwright|playwright-core)\//.test(parentURL);
}
let typescriptRequireHook = false;
let supportFile;
const supportModules = new Set();
function projectFile(file) {
if (!PROJECT_ROOT || !file.startsWith(PROJECT_ROOT))
return false;
const local = file.slice(withoutSeparator(PROJECT_ROOT).length);
return /^[\\/]./.test(local) && !/^[\\/]\.supercov[\\/]/.test(local) && !/[\\/]node_modules[\\/]/.test(local);
}
function noteLoaded(url) {
if (!supportFile || !url.startsWith("file:") || supportModules.has(url))
return;
supportModules.add(url);
try {
if (!projectFile(fileURLToPath(url)))
return;
}
catch {
return;
}
try {
appendFileSync(supportFile, `${JSON.stringify({ loaded: url })}\n`);
}
catch {
}
}
let missingFile;
function noteMissing(file) {
if (missingFile && projectFile(file))
appendFileSync(missingFile, `${JSON.stringify({ missing: file })}\n`);
}
function noteMissingImport(specifier, parentURL, error) {
try {
const url = /^(?:\.{1,2}\/|\/|file:)/.test(specifier)
? new URL(specifier, parentURL ?? pathToFileURL(`${process.cwd()}/`))
: typeof error?.url === "string" && error.url.startsWith("file:")
? new URL(error.url)
: undefined;
if (url)
noteMissing(fileURLToPath(url));
}
catch {
}
}
const CHECKOUT = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;
const checkoutRoots = (() => {
if (!CHECKOUT || !PROJECT_ROOT || CHECKOUT === PROJECT_ROOT)
return [];
const roots = [CHECKOUT];
try {
const real = realpathSync(CHECKOUT);
if (real !== CHECKOUT)
roots.push(real);
}
catch {
}
return roots.map((root) => withoutSeparator(root) + sep);
})();
const NESTED = `${sep}node_modules${sep}`;
function inCopy(file) {
const root = checkoutRoots.find((root) => file.startsWith(root));
if (!root ||
file.startsWith(`node_modules${sep}`, root.length) ||
file.startsWith(`.supercov${sep}`, root.length) ||
file.includes(NESTED, root.length))
return undefined;
const copied = resolvePath(PROJECT_ROOT, file.slice(root.length));
if (existsSync(copied))
return copied;
if (missingFile) {
try {
appendFileSync(missingFile, `${JSON.stringify({ outside: file })}\n`);
}
catch {
}
}
return undefined;
}
const checkoutURLs = checkoutRoots.map((root) => withSlash(pathToFileURL(root).href));
function intoCopy(resolved) {
const url = resolved?.url;
if (typeof url !== "string")
return resolved;
const root = checkoutURLs.find((root) => url.startsWith(root));
if (!root ||
url.startsWith("node_modules/", root.length) ||
url.startsWith(".supercov/", root.length) ||
url.includes("/node_modules/", root.length))
return resolved;
const copied = inCopy(fileURLToPath(url));
return copied ? { ...resolved, url: pathToFileURL(copied).href } : resolved;
}
function initialize(data) {
typescriptRequireHook = data?.typescriptRequireHook === true;
supportFile = typeof data?.supportFile === "string" ? data.supportFile : undefined;
missingFile = typeof data?.missingFile === "string" ? data.missingFile : undefined;
}
function resolvingInCopy(resolveFilename) {
return function supercovNotedResolve(request, parent, ...rest) {
try {
const resolved = resolveFilename.call(this, request, parent, ...rest);
return checkoutRoots.length && typeof resolved === "string" ? inCopy(resolved) ?? resolved : resolved;
}
catch (error) {
if (error?.code === "MODULE_NOT_FOUND" && /^(?:\.{1,2}[\\/]|[\\/])/.test(request)) {
try {
noteMissing(resolvePath(parent?.filename ? dirname(parent.filename) : process.cwd(), request));
}
catch {
}
}
throw error;
}
};
}
const packageTypes = new Map();
function packageType(directory) {
if (packageTypes.has(directory))
return packageTypes.get(directory);
let type;
try {
type = JSON.parse(readFileSync(resolvePath(directory, "package.json"), "utf8")).type ?? "commonjs";
}
catch {
const parent = dirname(directory);
type = parent === directory ? "commonjs" : packageType(parent);
}
packageTypes.set(directory, type);
return type;
}
function throughRequireHook(resolved) {
if (!typescriptRequireHook || !resolved?.url?.startsWith("file:") || resolved.url.includes("/node_modules/"))
return resolved;
if (!/\.(?:ts|tsx|cts)$/.test(resolved.url) || /\.d\.c?ts$/.test(resolved.url))
return resolved;
if (resolved.format === "module" || resolved.format === "module-typescript")
return resolved;
if (!resolved.url.endsWith(".cts") && packageType(dirname(fileURLToPath(resolved.url))) === "module")
return resolved;
return { ...resolved, format: "commonjs" };
}
const switchedOn = new Set();
function on(name) {
if (switchedOn.has(name))
return true;
if (process.env[name] !== "1")
return false;
switchedOn.add(name);
return true;
}
function redirected(specifier, context) {
if (specifier.endsWith("/.supercov/node_modules/runtime.mjs") &&
belongsToProject(context.parentURL)) {
return {
url: RUNTIME,
shortCircuit: true,
};
}
if (((specifier === "test" && belongsToProject(context.parentURL)) ||
(specifier === "node:test" && registersTests(context.parentURL))) &&
on("SUPERCOV_CJS_INTERCEPT")) {
return {
url: `${OWN_FILES}nodeTest.mjs`,
shortCircuit: true,
};
}
if (["assert", "node:assert", "assert/strict", "node:assert/strict"].includes(specifier) &&
on("SUPERCOV_CJS_INTERCEPT") &&
belongsToProject(context.parentURL)) {
return {
url: `${OWN_FILES}${specifier.endsWith("/strict") ? "nodeAssertStrict" : "nodeAssert"}.mjs`,
shortCircuit: true,
};
}
if (TARGET &&
specifier === TARGET &&
REPLACEMENT &&
on("SUPERCOV_INSIDE_PLAYWRIGHT") &&
(belongsToProject(context.parentURL) || registersPlaywrightTests(context.parentURL))) {
if (process.env.SUPERCOV_DEBUG === "1") {
console.error(`[supercov] redirected ${specifier} for ${context.parentURL}`);
}
if (REPLACEMENT.startsWith("file:")) {
return { url: REPLACEMENT, shortCircuit: true };
}
if (REPLACEMENT.startsWith(".")) {
return {
url: pathToFileURL(resolvePath(PROJECT_ROOT ?? process.cwd(), REPLACEMENT)).href,
shortCircuit: true,
};
}
return { next: REPLACEMENT };
}
return undefined;
}
async function resolve(specifier, context, nextResolve) {
const redirect = redirected(specifier, context);
if (redirect?.url)
return redirect;
if (redirect?.next)
return nextResolve(redirect.next, context);
try {
return intoCopy(throughRequireHook(await nextResolve(specifier, context)));
}
catch (error) {
if (error?.code === "ERR_MODULE_NOT_FOUND")
noteMissingImport(specifier, context.parentURL, error);
throw error;
}
}
let start;
const START_ENDED = Symbol.for("supercov.resolvedStart");
function rememberStart(path) {
if (!RESOLVE_HOOK || nodeHas(LOADERS))
return;
const options = `${process.execArgv.join(" ")} ${process.env.NODE_OPTIONS ?? ""}`;
let kept;
try {
kept = JSON.parse(readFileSync(path, "utf8"));
}
catch {
}
if (kept && kept.options !== options)
return;
start = { found: kept?.found, noted: kept ? undefined : {} };
process[START_ENDED] = () => {
const noted = start?.noted;
start = undefined;
delete process[START_ENDED];
if (!noted || existsSync(path))
return;
const partial = `${path}.${process.pid}-${builtin("node:worker_threads").threadId}`;
try {
mkdirSync(dirname(path), { recursive: true });
writeFileSync(partial, JSON.stringify({ options, found: noted }));
renameSync(partial, path);
}
catch {
}
};
}
function startKey(context) {
const parent = context.parentURL;
if (!parent?.includes("/node_modules/") || Object.keys(context.importAttributes ?? {}).length)
return undefined;
return `${context.conditions?.join() ?? ""} ${parent}`;
}
function noteStart(key, specifier, resolved) {
if (resolved.url.startsWith("node:") || resolved.url.includes("/node_modules/"))
(start.noted[key] ??= {})[specifier] = [resolved.url, resolved.format];
}
function resolveSync(specifier, context, nextResolve) {
askBuiltin(specifier);
if (context.conditions?.includes("require"))
return nextResolve(specifier, context);
const redirect = redirected(specifier, context);
if (redirect?.url)
return redirect;
if (redirect?.next)
return nextResolve(redirect.next, context);
const key = start && !maps.hooked && startKey(context);
const known = key && start.found?.[key]?.[specifier];
if (known)
return { url: known[0], format: known[1] ?? undefined, shortCircuit: true };
try {
const resolved = intoCopy(throughRequireHook(nextResolve(specifier, context)));
if (!LOAD_HOOK)
noteLoaded(resolved.url);
if (key && start?.noted)
noteStart(key, specifier, resolved);
return resolved;
}
catch (error) {
if (error?.code === "ERR_MODULE_NOT_FOUND")
noteMissingImport(specifier, context.parentURL, error);
throw error;
}
}
const NODE_COVERAGE_FILTERS = process.execArgv.some((argument) => argument.startsWith("--test-coverage-") && /^--test-coverage-(?:include|exclude)(?:=|$)/.test(argument)) &&
(Boolean(process.env.NODE_V8_COVERAGE) || process.execArgv.includes("--experimental-test-coverage"));
const INLINE_MAP = "//# sourceMappingURL=data:application/json;base64,";
function mapToCopy(source, filename) {
if (typeof source !== "string" || !source.includes("__supercov"))
return source;
const at = source.lastIndexOf(INLINE_MAP);
if (at < 0)
return source;
const end = source.indexOf("\n", at);
const encoded = source.slice(at + INLINE_MAP.length, end < 0 ? undefined : end).trim();
try {
const map = JSON.parse(Buffer.from(encoded, "base64").toString("utf8"));
if (!Array.isArray(map.sources) || map.sources.length !== 1)
return source;
map.sources = [filename.replace(/^.*[\\/]/, "")];
return `${source.slice(0, at)}${INLINE_MAP}${Buffer.from(JSON.stringify(map)).toString("base64")}${end < 0 ? "" : source.slice(end)}`;
}
catch {
return source;
}
}
const MAP_COMMENT = `\n${INLINE_MAP}`;
const HELD_COMMENT = "\n//# sourceMappingURL=held";
const inPackage = (name) => name.includes("node_modules") && /[\\/]node_modules[\\/]/.test(name);
const LINKING = "node:internal/modules/esm/module_job";
const READS_MAPS = ["--inspect", "--inspect-brk", "--inspect-wait", "--experimental-test-coverage"];
const LOADERS = ["--loader", "--experimental-loader"];
function nodeHas(options) {
return [...process.execArgv, ...(process.env.NODE_OPTIONS ?? "").split(" ")].some((given) => options.includes(given.split("=", 1)[0]));
}
const runsGivenCode = () => process._eval !== undefined ||
([undefined, "-"].includes(process.argv[1]) && !process.execArgv.includes("--test"));
function holdMaps() {
const { prepareStackTrace: nodeStack } = Error;
if (!LOAD_HOOK || maps.support !== Module.getSourceMapsSupport() ||
nodeStack?.name !== "ErrorPrepareStackTrace" || process.features.typescript === "transform" ||
process.env.NODE_V8_COVERAGE || process.env.VSCODE_INSPECTOR_OPTIONS || runsGivenCode() ||
nodeHas(READS_MAPS))
return false;
const asked = () => part("./sourceMaps.cjs");
const { findSourceMap, setSourceMapsSupport } = Module;
const { setSourceMapsEnabled } = process;
const { getCallSites } = util;
maps.setSourceMapsSupport = setSourceMapsSupport;
maps.nodeStack = nodeStack;
maps.hooked ||= nodeHas(LOADERS);
maps.stack = {
ErrorPrepareStackTrace(error, trace) {
if (maps.asSites)
return trace;
if (!maps.others)
for (let index = 0; index < trace.length; index++) {
const file = trace[index]?.getFileName?.();
if (heldFile(file) !== undefined || (index === 0 && file === LINKING))
return asked().stackOf(error, trace);
}
return nodeStack(error, trace);
},
}.ErrorPrepareStackTrace;
let formatter = maps.stack;
maps.formatter = {
configurable: true,
enumerable: false,
get: () => formatter,
set(value) {
if (this !== Error)
Object.defineProperty(this, "prepareStackTrace", { configurable: true, enumerable: true, writable: true, value });
else {
formatter = value;
if (typeof value !== "function")
release(true);
}
},
};
Object.defineProperty(Error, "prepareStackTrace", maps.formatter);
hold();
const switched = (native, target, parameters) => {
if (parameters[0] === false && !maps.others)
return maps.needed ? undefined : hold();
if (parameters[0] === true)
release();
return Reflect.apply(native, target, parameters);
};
Object.assign(Module, {
findSourceMap(...parameters) {
if (maps.holding)
asked().giveNode(parameters[0]);
return Reflect.apply(findSourceMap, this, parameters);
},
setSourceMapsSupport(...parameters) {
return switched(setSourceMapsSupport, this, parameters);
},
});
process.setSourceMapsEnabled = {
setSourceMapsEnabled(...parameters) {
return switched(setSourceMapsEnabled, this, parameters);
},
}.setSourceMapsEnabled;
util.getCallSites = {
getCallSites(...parameters) {
return asked().mappedCallSites(getCallSites, parameters);
},
}.getCallSites;
process.on("uncaughtExceptionMonitor", (error) => {
release();
if (process.listenerCount("uncaughtException") === 0 && !process.hasUncaughtExceptionCaptureCallback() && builtin("node:worker_threads").isMainThread)
process.once("exit", () => asked().correctFatal(error));
});
onBuiltin("vm", ({ Script: { prototype } }) => {
for (const name of ["runInContext", "runInNewContext", "runInThisContext"])
beforeUse(prototype, name, () => release(true));
});
for (const name of ["inspector", "inspector/promises", "repl"])
onBuiltin(name, () => release(true));
return true;
}
function beforeUse(target, name, first) {
const native = Object.getOwnPropertyDescriptor(target, name);
Object.defineProperty(target, name, {
configurable: true,
enumerable: native.enumerable,
get() {
Object.defineProperty(target, name, native);
first();
return native.value;
},
set(value) {
Object.defineProperty(this, name, this === target ? { ...native, value } : { configurable: true, enumerable: true, writable: true, value });
},
});
}
function hold() {
maps.holding = true;
maps.setSourceMapsSupport(false);
}
function release(needed = false) {
maps.needed ||= needed;
if (maps.holding)
part("./sourceMaps.cjs").release();
}
function leaveToNode() {
if (maps.stack === undefined || maps.others)
return;
release();
maps.others = true;
if (Object.getOwnPropertyDescriptor(Error, "prepareStackTrace")?.get !== maps.formatter.get)
return;
const value = Error.prepareStackTrace;
Object.defineProperty(Error, "prepareStackTrace", { configurable: true, enumerable: false, writable: true, value: value === maps.stack ? maps.nodeStack : value });
}
function beforeNodeAsserts(file) {
if (file !== undefined && (file.asserts ??= isMeasured(file) && file.code.includes("assert")))
release(true);
}
function withoutMap(name, source, file = splitMap(source)) {
if (file === undefined) {
if (source.includes("sourceMappingURL="))
leaveToNode();
return source;
}
file.given = !maps.holding;
maps.held.set(name, file);
return maps.holding ? heldText(file) : source;
}
const heldText = (file) => file.text ??= file.code + HELD_COMMENT;
function splitMap(source) {
let at;
let end = 0;
do {
at = source.indexOf(MAP_COMMENT, end);
if (at < 0)
return undefined;
end = source.indexOf("\n", at + MAP_COMMENT.length);
} while (end >= 0 && end < source.length - 1);
if (typeof source === "string")
return { code: source.slice(0, at), map: source.slice(at) };
return { code: decoded(source.subarray(0, at)), map: source.subarray(at) };
}
function decoded(bytes) {
const text = bytes.toString("utf8");
return text.charCodeAt(0) === 0xFEFF ? text.slice(1) : text;
}
const COPY = __dirname.slice(0, -".supercov/node_modules".length);
let room;
function readCode(path) {
const sizes = path.startsWith(COPY) ? sizesOf(path.slice(COPY.length).split(sep).join("/")) : undefined;
if (sizes === undefined)
return undefined;
const { code, whole } = sizes;
const length = code + MAP_COMMENT.length;
let descriptor;
try {
descriptor = openSync(path, "r");
if (room === undefined || room.length < length)
room = Buffer.allocUnsafeSlow(Math.max(length, 1 << 18));
if (fstatSync(descriptor).size !== whole || readSync(descriptor, room, 0, length, 0) !== length || room.latin1Slice(code, length) !== MAP_COMMENT)
return undefined;
}
catch {
return undefined;
}
finally {
if (descriptor !== undefined)
closeSync(descriptor);
}
return {
code: decoded(room.subarray(0, code)),
get map() {
return mapAt(path, code, whole);
},
};
}
function mapAt(path, code, whole) {
try {
const bytes = readFileSync(path);
if (bytes.length === whole && bytes.latin1Slice(code, code + MAP_COMMENT.length) === MAP_COMMENT)
return bytes.subarray(code);
}
catch {
}
const map = { version: 3, sources: [path], names: [], mappings: "" };
return `${MAP_COMMENT}${Buffer.from(JSON.stringify(map)).toString("base64")}\n`;
}
const holdsMapOf = (name) => maps.stack !== undefined && !maps.others && !inPackage(name);
let required;
const imported = new Map();
function compiled(text, file) {
const asRequired = text === required;
const asImported = imported.get(file);
required = undefined;
imported.delete(file);
if (!holdsMapOf(file))
return text;
if (text === asImported?.text)
return withoutMap(file, text, asImported.file);
if (asRequired)
return withoutMap(file, text);
if (!text.includes("sourceMappingURL="))
return text;
let read;
try {
read = readFileSync(file, "utf8");
}
catch {
}
if (read === text)
return withoutMap(file, text);
leaveToNode();
return text;
}
async function load(url, context, nextLoad) {
return loaded(url, await nextLoad(url, context));
}
function countLoad() {
globalThis.__SUPERCOV_MODULE_LOADS__ = (globalThis.__SUPERCOV_MODULE_LOADS__ ?? 0) + 1;
}
let loading = false;
const isLoading = () => loading;
function loadSync(url, context, nextLoad) {
if (url.startsWith("node:"))
askBuiltin(url);
else
countLoad();
const isRequired = context.conditions?.includes("require");
if (!isRequired && url === RUNTIME)
return { format: "module", shortCircuit: true, source: runtimeExports() };
const outer = loading;
loading = true;
let result;
try {
if (!isRequired && context.format == null && readsAsNode() && url.startsWith("file:") && !inPackage(url))
return loadUntyped(url, context, nextLoad);
if (!isRequired && context.format === "module" && !NODE_COVERAGE_FILTERS && readsAsNode() && url.startsWith("file:") && holdsMapOf(url) && Object.keys(context.importAttributes ?? {}).length === 0) {
const file = readCode(fileURLToPath(url));
if (file !== undefined) {
noteLoaded(url);
return { format: "module", shortCircuit: true, source: withoutMap(url, undefined, file) };
}
}
result = nextLoad(url, context);
}
finally {
loading = outer;
}
if (!isRequired)
return loaded(url, result);
required = result.source;
return result;
}
const readsAsNode = () => maps.holding && !maps.hooked && fs.readFileSync === maps.readFileSync;
function loadUntyped(url, context, nextLoad) {
const source = readFileSync(new URL(url));
const file = splitMap(source);
const result = nextLoad(url, { ...context, source: file === undefined ? source : heldText(file) });
return loaded(url, { ...result, source }, file);
}
function runtimeExports() {
const own = `process[Symbol.for(${JSON.stringify(`supercov ${OWN_FILES}`)})]`;
return `export const { ${Object.keys(part("./runtime.mjs")).join(", ")} } = ${own}.part("./runtime.mjs");\n`;
}
function loaded(url, result, file) {
noteLoaded(url);
if (result.source == null || !url.startsWith("file:"))
return result;
if (!NODE_COVERAGE_FILTERS) {
const isModule = result.format === "module" || result.format === "module-typescript";
if (!(isModule || result.format === "commonjs") || !holdsMapOf(url))
return result;
const { source: bytes } = result;
const source = typeof bytes === "string" ? bytes : Buffer.from(bytes.buffer ?? bytes, bytes.byteOffset, bytes.byteLength);
if (isModule) {
const text = withoutMap(url, source, file);
return typeof text === "string" ? { ...result, source: text } : result;
}
const text = typeof source === "string" ? source : decoded(source);
imported.set(fileURLToPath(url), { text, file });
return { ...result, source: text };
}
const text = typeof result.source === "string" ? result.source : Buffer.from(result.source).toString("utf8");
const mapped = mapToCopy(text, fileURLToPath(url));
return mapped === text ? result : { ...result, source: mapped };
}
const RESOLVE_HOOK = typeof registerHooks === "function" && (LOAD_HOOK || !NODE_COVERAGE_FILTERS);
module.exports = {
__proto__: null,
LINKING,
LOAD_HOOK,
NODE_COVERAGE_FILTERS,
RESOLVE_HOOK,
beforeNodeAsserts,
compiled,
countLoad,
heldText,
holdMaps,
initialize,
isLoading,
leaveToNode,
load,
loadSync,
mapToCopy,
release,
rememberStart,
resolve,
resolveSync,
resolvingInCopy,
splitMap,
};
},
"./nodeAssert.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const nativeAssert = require("node:assert");
const { createNodeAssertAdapter, setStrictAssertAdapter } = require("./nodeAssertAdapter.cjs");
const adapter = createNodeAssertAdapter(nativeAssert, "node:assert");
const strictAdapter = createNodeAssertAdapter(nativeAssert.strict, "node:assert/strict");
setStrictAssertAdapter(adapter, strictAdapter);
setStrictAssertAdapter(strictAdapter, strictAdapter);
module.exports = adapter;
},
"./nodeAssertAdapter.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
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
},
"./nodeAssertStrict.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const nativeAssert = require("node:assert/strict");
const { createNodeAssertAdapter, setStrictAssertAdapter } = require("./nodeAssertAdapter.cjs");
const adapter = createNodeAssertAdapter(nativeAssert, "node:assert/strict");
setStrictAssertAdapter(adapter, adapter);
module.exports = adapter;
},
"./nodeTest.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { askBuiltin, heldFile, maps, part, pathOf } = require("./processStart.cjs");
askBuiltin("test");
const { AsyncLocalStorage } = require("node:async_hooks");
const native = require("node:test");
const { pathToFileURL } = require("node:url");
const vm = require("node:vm");
const { beginBufferedServerEvidence, coverageCarrier, flushBufferedServerEvidence, followNodeTests, takeNodeAssertionPhases, withCoverageCarrier, withStackRoom, } = require("./runtime.mjs");
const { registeredAs, registrationLocation, runnerExecutionScope, stackAsWritten, writeRunnerEvidence, } = require("./runnerEvidence.cjs");
const { strongJob } = require("./strongJob.cjs");
followNodeTests();
const { hrtime, nextTick } = process;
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
const registrationCalls = new Map();
function compiledCall(filename, source, parameters, lineOffset) {
try {
return vm.compileFunction(source, [...parameters, "original", "args"], { filename, lineOffset });
}
catch {
return undefined;
}
}
const REGISTRATIONS = /\b(?:describe|expectFailure|it|only|skip|suite|test|todo)\(/g;
function compileRegistrations(filename, calls) {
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
if (!calls.has(place) && calls.size === 2)
compileRegistrations(filename, calls);
if (!calls.has(place))
calls.set(place, compiledCall(filename, `return (\n${" ".repeat(Math.max(0, column - 1))}original(...args));`, [], line - 2));
return calls.get(place);
}
const restoredErrors = new WeakSet();
function restoreUserError(error, depth = 0) {
if (depth > 4 ||
!error ||
typeof error !== "object" ||
restoredErrors.has(error))
return error;
restoredErrors.add(error);
const workspaceRoot = process.env["SUPERCOV_PROJECT_ROOT"];
const sourceRoot = process.env["SUPERCOV_SOURCE_PROJECT_ROOT"];
const remap = (text) => workspaceRoot && sourceRoot && workspaceRoot !== sourceRoot
? text.split(workspaceRoot).join(sourceRoot)
: text;
try {
if (typeof error.stack === "string")
error.stack = stackAsWritten(error.stack);
if (typeof error.message === "string")
error.message = remap(error.message);
}
catch {
}
try {
restoreUserError(error.cause, depth + 1);
if (Array.isArray(error.errors))
for (const aggregated of error.errors)
restoreUserError(aggregated, depth + 1);
}
catch {
}
return error;
}
const suites = new AsyncLocalStorage();
const started = new WeakMap();
const enclosing = () => started.get(coverageCarrier().scope) ?? suites.getStore();
const MARKS = { skip: "skipped", todo: "todo" };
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
const unfinished = new Set();
globalThis.__SUPERCOV_BUFFER_FLUSHERS__.add(() => {
writeFinished();
for (const { givenUp, write } of unfinished)
if (givenUp())
write();
});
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
if (name === "assert" && get)
adapted({ get() {
if (maps.holding)
for (const file of maps.held.values())
part("./moduleHooks.cjs").beforeNodeAsserts(file);
return Reflect.apply(get, this, []);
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
const ENDS_WITH_BODY = new Set(["constructor", "diagnostic", "log", "runOnly", "waitFor"]);
let afterEachTest = false;
function wrappedRegistration(original, ofContext = false, forcedStatus = undefined) {
const wrapped = function supercovNodeTest(...args) {
const index = callbackIndex(args);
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
...(location.line === undefined ? {} : { column: 1 }),
};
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
beginBufferedServerEvidence(scope);
const begun = clock();
const job = strongJob();
if (job?.stopped && !marked) {
writeRunnerEvidence(identity, "skipped", scope, evidenceDirectory);
return context.skip();
}
const running = {
scope,
only,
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
function givenUp() {
const given = Boolean(context.error || context.signal?.aborted);
if (given)
failed();
return given;
}
function write(took) {
unfinished.delete(running);
let { status } = running;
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
return Promise.resolve(result).then((value) => {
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
return Promise.resolve(result).then(value => { finish(); return value; },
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
const adapted = {
test,
it: wrappedRegistration(native.it),
describe: wrappedSuite(native.describe),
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
},
"./nodeTestTopLevel.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { readFileSync } = require("./processStart.cjs").files;
const { runnerExecutionScope, writeRunnerEvidence } = require("./runnerEvidence.cjs");
const { activateCoverageScope, beginBufferedServerEvidence, flushBufferedServerEvidence, takeNodeAssertionPhases, } = require("./runtime.mjs");
function sourceOf(file) {
try {
return readFileSync(file.startsWith("file:") ? new URL(file) : file, "utf8");
}
catch {
return undefined;
}
}
function beginTopLevel(file) {
const source = sourceOf(file);
if (source === undefined || /\bnode:test\b|["']test["']/.test(source))
return () => {};
const identity = { runner: "node:test", file, name: "(top level)" };
const scope = runnerExecutionScope(identity);
beginBufferedServerEvidence(scope);
activateCoverageScope(scope);
return (code) => {
const evidenceDirectory = process.env.SUPERCOV_EVIDENCE_DIR;
writeRunnerEvidence(identity, code === 0 ? "passed" : "failed", scope, evidenceDirectory, takeNodeAssertionPhases(scope), flushBufferedServerEvidence(scope, Boolean(evidenceDirectory)));
};
}
module.exports = { beginTopLevel };
},
"./nodeTypes.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { createHash } = require("node:crypto");
const { lstatSync, mkdirSync, readFileSync, realpathSync, statSync, writeFileSync } = require("node:fs");
const Module = require("node:module");
const { resolve, sep } = require("node:path");
const { pathToFileURL } = require("node:url");
const { LOAD_HOOK, heldText, splitMap } = require("./moduleHooks.cjs");
const directory = process.env.SUPERCOV_COMPILE_CACHE;
const mode = process.features.typescript;
const digest = data => createHash("sha256").update(data).digest("hex");
const key = "SUPERCOV_NODE_TYPES";
const write = (prefix, data) => {
const hash = digest(data);
writeFileSync(resolve(directory, prefix + hash), data, { flag: "wx", mode: 0o600 });
return hash;
};
const read = (prefix, hash) => {
const data = readFileSync(resolve(directory, prefix + hash));
return digest(data) === hash ? data : undefined;
};
const translates = () => mode === "strip" || process.sourceMapsEnabled;
function eligible() {
if (!directory || process.platform === "win32" || !process.versions.node.startsWith("22.") ||
!LOAD_HOOK || !translates() || (mode !== "strip" && mode !== "transform") ||
process.permission || process.env.NODE_V8_COVERAGE || process.env.NODE_COMPILE_CACHE !== undefined ||
process.env.NODE_DISABLE_COMPILE_CACHE || process.env.SUPERCOV_CONTAINER)
return false;
const options = (process.env.NODE_OPTIONS ?? "").split(/\s+/);
const flags = [...process.execArgv, ...options];
return !flags.some(flag => /^(?:--(?:experimental-)?loader|--experimental-test-coverage|-r|--watch)/.test(flag)) &&
flags.filter(flag => flag.startsWith("--require")).length === 1 &&
flags.filter(flag => flag.startsWith("--import")).length === 1;
}
function translate(url, source, inputHash) {
const id = digest(JSON.stringify([process.version, mode, url, inputHash]));
const path = resolve(directory, "node", "typescript-" + id);
try {
const stat = lstatSync(path);
if (stat.isFile() && stat.size <= 16 * 1024 * 1024) {
const data = readFileSync(path, "utf8");
const js = data.slice(64);
if (digest(id + js) === data.slice(0, 64)) {
if (process.env.SUPERCOV_PHASE_TIMING === "1")
console.error("[supercov] reused TypeScript", url);
return js;
}
}
}
catch {
}
const js = Module.stripTypeScriptTypes(source.toString("utf8"), { mode, sourceUrl: url, sourceMap: mode === "transform" });
try {
writeFileSync(path, digest(id + js) + js, { flag: "wx", mode: 0o600 });
}
catch {
}
return js;
}
function asLoaded(source) {
const file = mode === "strip" ? splitMap(source) : undefined;
return file === undefined ? source : heldText(file);
}
function prepare() {
if (process.argv.length === 2 && /\.m?ts$/.test(process.argv[1]) && !/[?*{\[]/.test(process.argv[1]))
return;
const root = resolve(__dirname, "../..");
const files = JSON.parse(readFileSync(resolve(__dirname, "typescript-sources.json"), "utf8"));
mkdirSync(directory, { recursive: true });
let remaining = 4 * 1024 * 1024;
const translations = [];
for (const file of files) {
try {
const path = resolve(root, file);
if (!path.startsWith(root + sep) || realpathSync(path) !== path)
continue;
const stat = statSync(path);
if (!stat.isFile() || stat.size > remaining)
continue;
remaining -= stat.size;
const url = pathToFileURL(path).href;
const source = asLoaded(readFileSync(path));
const inputHash = digest(source);
const js = translate(url, source, inputHash);
translations.push([url, [inputHash, write("translated-", js)]]);
}
catch {
}
}
if (!translations.length)
return;
const data = JSON.stringify([process.version, mode, translations]);
return key + "=" + write("types-", data);
}
let prepared;
exports.forWorker = function (options) {
if (prepared === undefined) {
prepared = null;
try {
if (eligible())
prepared = prepare() ?? null;
}
catch {
}
}
if (prepared)
options.envPairs.push(prepared);
};
exports.reader = function () {
const hash = process.env[key];
delete process.env[key];
if (!eligible() || !process.env.NODE_TEST_CONTEXT || !/^[a-f0-9]{64}$/.test(hash))
return;
try {
const data = read("types-", hash);
if (!data)
return;
const [version, compiledMode, entries] = JSON.parse(data);
if (version !== process.version || compiledMode !== mode)
return;
const translations = new Map(entries);
return (url, input) => {
const pair = translations.get(url);
if (!pair || input.source == null || !translates())
return input;
let source;
try {
if (digest(input.source) !== pair[0])
return input;
source = read("translated-", pair[1]);
}
catch {
return input;
}
if (!source)
return input;
if (process.env.SUPERCOV_PHASE_TIMING === "1")
console.error("[supercov] shared TypeScript", url);
return { ...input, format: "module", source };
};
}
catch {
}
};
},
"./playwrightEntry.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { modules } = require("./processStart.cjs");
const { takeOperands } = require("./runnerEntry.cjs");
const projectRoot = process.env.SUPERCOV_PROJECT_ROOT?.replaceAll("\\", "/").replace(/\/$/, "");
async function useGeneratedPlaywrightConfig(generatedPlaywrightConfig) {
const operands = takeOperands();
for (let index = 2; index < process.argv.length; index += 1) {
const argument = process.argv[index];
if (argument === "--config" || argument === "-c") {
process.argv.splice(index, process.argv[index + 1] ? 2 : 1);
index -= 1;
}
else if (argument?.startsWith("--config=")) {
process.argv.splice(index, 1);
index -= 1;
}
}
process.argv.push("--config", generatedPlaywrightConfig, ...operands);
if (process.env.SUPERCOV_STRONG_PLAN) {
const strong = await modules.import("./playwrightStrong.mjs");
const spread = strong.spreadSerialFiles(process.argv, projectRoot ?? process.cwd());
if (spread.length)
console.log(`[supercov] strong pass: ${spread.length} spec file(s) with a serial describe run in this invocation too, each taking its own mutants of them: ${spread.join(", ")}`);
}
}
async function playwrightWrapper() {
const target = process.env.SUPERCOV_PLAYWRIGHT_MODULE ?? "@playwright/test";
const originalPlaywrightConfig = process.env.SUPERCOV_ORIGINAL_PLAYWRIGHT_CONFIG
?.replaceAll("\\", "/");
const wrapper = await modules.import("./playwright.mjs");
const commonjsWrapper = { ...wrapper, __esModule: true, default: wrapper.test };
const fromDependency = (parentFile) => target === "@playwright/test" &&
parentFile.includes("/node_modules/") && !parentFile.includes("/.supercov/node_modules/") &&
!/\/node_modules\/(?:@playwright\/[^/]+|playwright|playwright-core)\//.test(parentFile);
const generatedRoot = projectRoot ? `${projectRoot}/.supercov/` : undefined;
return {
target,
forFile(parent) {
const parentFile = parent?.filename?.replaceAll("\\", "/");
const belongsToProject = Boolean(parentFile) &&
(!parentFile.includes("/node_modules/") || fromDependency(parentFile)) &&
parentFile !== originalPlaywrightConfig &&
(!generatedRoot || !parentFile.startsWith(generatedRoot)) &&
(fromDependency(parentFile) || (projectRoot
? parentFile.startsWith(`${projectRoot}/`)
: parentFile.includes("/tests/")));
return belongsToProject ? commonjsWrapper : undefined;
},
};
}
module.exports = { playwrightWrapper, useGeneratedPlaywrightConfig };
},
"./processStart.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { hrtime, getBuiltinModule: nodeBuiltin, reallyExit } = process;
const nodes = nodeBuiltin ?? require;
const { Buffer } = nodes("node:buffer");
const Module = nodes("node:module");
const fs = nodes("node:fs");
const { basename, dirname, relative: relativePath, resolve, sep } = nodes("node:path");
const { fileURLToPath, pathToFileURL } = nodes("node:url");
const { chmodSync, closeSync, constants: { O_APPEND, O_CREAT, O_WRONLY }, existsSync, fstatSync, fsyncSync, mkdirSync, openSync, readFileSync, readSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } = fs;
const ADDING = O_APPEND | O_CREAT | O_WRONLY;
function appendFileSync(path, text, { mode } = {}) {
writeFileSync(path, text, { encoding: "utf8", flag: ADDING, mode });
}
const files = { __proto__: null, appendFileSync, chmodSync, closeSync, existsSync, fstatSync, fsyncSync, mkdirSync, openSync, readFileSync, readSync, realpathSync, renameSync, rmSync, statSync, writeFileSync };
const { random } = Math;
const { _load: load, registerHooks } = Module;
const { _compile: compile } = Module.prototype;
const builtin = typeof nodeBuiltin === "function"
? (id) => Reflect.apply(nodeBuiltin, process, [id])
: (id) => Reflect.apply(load, Module, [id, undefined, false]);
const [major, minor] = process.versions.node.split(".").map(Number);
const FORMAT = major > 22 || (major === 22 && minor >= 7) ? ["commonjs"] : [];
const parts = new Map();
const RUNTIME = "./runtime.mjs";
const { own } = module;
function part(name) {
let module = parts.get(name);
if (module === undefined) {
const file = __dirname + sep + name.slice(2);
module = name === RUNTIME ? undefined : Module._cache[file];
if (module === undefined) {
module = { __proto__: Module.prototype, id: file, path: __dirname, exports: {}, filename: file, loaded: false, children: [], paths: [], require: requirePart };
const compiled = own?.files[name];
let text;
if (compiled === undefined) {
text = readFileSync(file, "utf8");
if (name === RUNTIME)
text = asCommonJs(text);
}
if (name === RUNTIME)
module.instance = own?.instance;
else
Module._cache[file] = module;
parts.set(name, module);
try {
if (compiled === undefined)
Reflect.apply(compile, module, [text, file, ...FORMAT]);
else
Reflect.apply(compiled, module.exports, [module.exports, requirePart, module, file, __dirname]);
}
catch (error) {
parts.delete(name);
delete Module._cache[file];
throw error;
}
module.loaded = true;
if (name === RUNTIME)
own?.keepAtExit?.();
}
else
parts.set(name, module);
}
return module.exports;
}
function requirePart(id) {
return id.startsWith("./") ? part(id) : builtin(id);
}
function asCommonJs(text) {
return `"use strict";${text.slice(0, text.lastIndexOf("\nexport {"))}\nmodule.exports = directRuntimeApi;`;
}
const modules = { import: undefined };
function setRuntime(exports) {
parts.set(RUNTIME, { exports });
}
function installRuntime() {
globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= part(RUNTIME);
process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
}
function listed(name) {
try {
return JSON.parse(readFileSync(`${__dirname}${sep}${name}`, "utf8"));
}
catch {
return [];
}
}
let rewritten;
let measured;
function measuredFiles() {
rewritten ??= listed("authored-sources.json");
return measured ??= new Set(rewritten);
}
let sizes;
function sizesOf(file) {
rewritten ??= listed("authored-sources.json");
sizes ??= listed("authored-sizes.json");
let low = 0;
let high = rewritten.length;
while (low < high) {
const middle = (low + high) >> 1;
if (rewritten[middle] < file)
low = middle + 1;
else
high = middle;
}
return rewritten[low] === file && low * 2 < sizes.length ? { code: sizes[low * 2], whole: sizes[low * 2 + 1] } : undefined;
}
const maps = { holding: false, held: new Map(), readFileSync, hooked: false };
const paths = new Map();
function pathOf(name) {
if (typeof name !== "string" || !name.startsWith("file:"))
return /^(?:[\\/]|[A-Za-z]:[\\/])/.test(name) ? name : undefined;
if (!paths.has(name)) {
let path;
try {
path = fileURLToPath(name);
}
catch {
}
paths.set(name, path);
}
return paths.get(name);
}
function heldFile(name) {
return maps.held.get(name) ?? (maps.held.size > 0 && typeof name === "string" && name.startsWith("file:") ? maps.held.get(pathOf(name)) : undefined);
}
const isMeasured = (file) => file.measured ??= file.code.includes("mcdcBegin");
const asSites = (_error, sites) => sites;
function callSites(above, limit) {
const { stackTraceLimit } = Error;
const own = maps.stack !== undefined && Error.prepareStackTrace === maps.stack;
const prepare = own ? undefined : Reflect.getOwnPropertyDescriptor(Error, "prepareStackTrace");
Reflect.set(Error, "stackTraceLimit", limit);
if (own)
maps.asSites = true;
else
Reflect.defineProperty(Error, "prepareStackTrace", { configurable: true, enumerable: false, writable: true, value: asSites });
try {
const holder = {};
Error.captureStackTrace(holder, above);
return Array.isArray(holder.stack) ? holder.stack : undefined;
}
catch {
return undefined;
}
finally {
Reflect.set(Error, "stackTraceLimit", stackTraceLimit);
if (own)
maps.asSites = false;
else if (prepare)
Reflect.defineProperty(Error, "prepareStackTrace", prepare);
else
Reflect.deleteProperty(Error, "prepareStackTrace");
}
}
const changes = new Map();
const setup = { underway: false };
const named = (id) => (id.startsWith("node:") ? id.slice(5) : id);
function onBuiltin(name, change) {
if (process.moduleLoadList?.includes(`NativeModule ${name}`) ?? true) {
change(builtin(name));
if (!setup.underway)
Module.syncBuiltinESMExports();
return;
}
const waiting = changes.get(name);
if (waiting)
waiting.push(change);
else
changes.set(name, [change]);
}
function askBuiltin(id) {
const name = named(id);
if (!callsBack && CALLS_BACK.has(name))
callsBackNow();
if (name === "cluster" || name === "test")
askBuiltin("child_process");
const waiting = changes.get(name);
if (waiting === undefined)
return;
changes.delete(name);
const module = builtin(name);
for (const change of waiting)
change(module);
}
function askEveryBuiltin() {
callsBackNow();
for (const name of [...changes.keys()])
askBuiltin(name);
Module.syncBuiltinESMExports();
}
const CALLS_BACK = new Set(["_http_agent", "_http_client", "_http_common", "_http_incoming", "_http_outgoing", "_http_server", "_stream_wrap", "_tls_common", "_tls_wrap", "async_hooks", "ffi", "http", "http2", "https", "inspector", "inspector/promises", "quic", "tls", "v8", "vm"]);
let callsBack = typeof registerHooks !== "function";
const untold = [];
function callsBackNow() {
callsBack = true;
for (const tell of untold.splice(0))
tell();
}
function hidesBuiltins() {
if (!part("./moduleHooks.cjs").LOAD_HOOK)
callsBackNow();
}
function beforeCallbacks(tell) {
if (callsBack)
return false;
untold.push(tell);
return true;
}
function beforeCall(name, first) {
const native = process[name];
if (typeof native === "function")
process[name] = {
[native.name](...args) {
first();
return Reflect.apply(native, this, args);
},
}[native.name];
}
function supercovStartLoad(request, parent, isMain, options = undefined) {
if (typeof request === "string")
askBuiltin(request);
return Reflect.apply(load, this, [request, parent, isMain, options]);
}
function programLoad() {
return Module._load === supercovStartLoad ? load : Module._load;
}
const ON_BUILTIN = Symbol.for("supercov.onBuiltin");
let ofNpm = false;
const isNpm = () => ofNpm;
let started = false;
function start(npm) {
const first = process._preload_modules?.[0]?.endsWith("v8CoverageHook.cjs");
if (first)
maps.support = Module.getSourceMapsSupport?.();
if (started)
return;
started = true;
ofNpm = npm === true;
const here = pathToFileURL(__dirname + sep).href;
const options = `${process.env.NODE_OPTIONS} ${process.execArgv.join(" ")}`;
callsBack ||= !first || ["-loader", "--expose", "natives"].some((option) => options.includes(option)) ||
options.indexOf("--import") !== options.lastIndexOf("--import", options.indexOf(`${here}register.mjs`));
Module._load = supercovStartLoad;
for (const name of ["register", "registerHooks"]) {
const native = Module[name];
if (typeof native === "function")
Module[name] = {
[name](...args) {
maps.hooked = true;
hidesBuiltins();
return Reflect.apply(native, this, args);
},
}[name];
}
if (typeof nodeBuiltin === "function")
process.getBuiltinModule = function getBuiltinModule(id) {
if (typeof id === "string") {
askBuiltin(id);
if (maps.holding && named(id).startsWith("assert"))
part("./moduleHooks.cjs").release(true);
}
return Reflect.apply(nodeBuiltin, this, [id]);
};
if (typeof registerHooks === "function") {
beforeCall("_tickCallback", callsBackNow);
beforeCall("binding", callsBackNow);
beforeCall("dlopen", () => {
nodeEnds = true;
callsBackNow();
});
}
Object.defineProperty(process, Symbol.for("supercov.builtin"), { value: builtin, configurable: true });
Object.defineProperty(process, Symbol.for("supercov.beforeCallbacks"), { value: beforeCallbacks, configurable: true });
Object.defineProperty(process, Symbol.for(`supercov ${here}`), { value: module.exports, configurable: true });
process[ON_BUILTIN] ?? Object.defineProperty(process, ON_BUILTIN, { value: onBuiltin, configurable: true });
Object.defineProperty(process, Symbol.for("supercov.ending"), { value: { leaveAtOnce, noteListeners }, configurable: true });
mayLeave(options);
}
const TAKEN_APART = new Set(["cluster", "ffi", "http", "https", "http2", "inspector", "quic", "repl", "sqlite", "tls", "trace_events", "wasi"].map((name) => `NativeModule ${name}`));
const SHOWS_THE_END = ["--build-snapshot", "--build_snapshot", "--inspect", "--trace-exit", "--trace_exit"];
let nodeEnds = true;
function mayLeave(options) {
const { chdir, moduleLoadList, platform, versions } = process;
if (typeof reallyExit !== "function" || typeof Module.registerHooks !== "function" ||
versions.bun || versions.electron || platform === "win32" || chdir.disabled ||
(moduleLoadList?.includes("NativeModule net") ?? true) ||
SHOWS_THE_END.some((option) => options.includes(option)))
return;
nodeEnds = false;
onBuiltin("net", () => {
nodeEnds = true;
});
for (const name of ["prependListener", "prependOnceListener"]) {
const { [name]: prepend } = process;
Object.defineProperty(process, name, {
configurable: true,
writable: true,
value: {
[name](...args) {
nodeEnds ||= args[0] === "exit";
return Reflect.apply(prepend, this, args);
},
}[name],
});
}
}
function noteListeners() {
nodeEnds ||= process.listeners("exit").some(({ name }) => !String(name).startsWith("supercov"));
}
async function leaveAtOnce(code) {
try {
noteListeners();
if (nodeEnds || code !== 0 || process.reallyExit !== reallyExit || Object.hasOwn(process, "emit") ||
process.moduleLoadList.some((name) => TAKEN_APART.has(name)))
return;
await undefined;
if (!process.exitCode)
Reflect.apply(reallyExit, process, [code]);
}
catch {
}
}
let crypto;
function ownCrypto() {
if (!crypto) {
const { createHash, randomBytes, randomUUID } = builtin("node:crypto");
crypto = { createHash, randomBytes, randomUUID };
}
return crypto;
}
function instanceToken(clone = false) {
const drawn = clone || process.env.SUPERCOV_EXECUTION_LOG_SHARD
? ownCrypto().randomBytes(3).toString("hex")
: Math.floor(random() * 16777216).toString(16).padStart(6, "0");
return `${drawn}${hrtime.bigint().toString(36).slice(-5)}`;
}
let cachedProcessInstanceToken;
function processInstanceToken() {
return cachedProcessInstanceToken ??= instanceToken();
}
const inContainer = process.env.SUPERCOV_CONTAINER === "1";
const SYNCS_EACH_TEST = process.env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1";
function makeDirectory(directory) {
if (!inContainer)
return mkdirSync(directory, { recursive: true });
const previous = process.umask(0);
try {
return mkdirSync(directory, { recursive: true, mode: 0o777 });
}
finally {
process.umask(previous);
}
}
const FILE_MODE = inContainer ? 0o666 : 0o600;
function openToAll(path) {
if (!inContainer)
return;
try {
chmodSync(path, 0o666);
}
catch {
}
}
function appendJsonLineSync(path, data) {
const opening = inContainer && !existsSync(path);
const line = data.endsWith("\n") ? data : `${data}\n`;
try {
appendFileSync(path, line, { mode: FILE_MODE });
}
catch (error) {
if (error.code !== "ENOENT")
throw error;
makeDirectory(dirname(path));
appendFileSync(path, line, { mode: FILE_MODE });
}
if (opening)
openToAll(path);
}
const SHARES_FILES = process.env.SUPERCOV_EXECUTION_LOG_SHARD === undefined && !inContainer;
let lastFile = {};
function localFile(file) {
if (!file)
return undefined;
const directory = process.cwd();
if (file !== lastFile.file || directory !== lastFile.directory) {
const absolute = file.startsWith("file:") ? fileURLToPath(file) : file;
const rest = sep === "/" && absolute.startsWith(`${directory}/`) ? absolute.slice(directory.length) : "/.";
lastFile = {
file,
directory,
local: rest.includes("/.") || rest.includes("//") || rest.endsWith("/")
? relativePath(directory, absolute).split(sep).join("/")
: rest.slice(1),
};
}
return lastFile.local;
}
const nodeTestEntry = Symbol.for("supercov.nodeTestEntry");
function writeNodeTestProcessTime(file, durationMs, writer) {
const background = writer && file === process[nodeTestEntry] ? basename(writer) : undefined;
const name = `${process.pid}-${processInstanceToken()}`;
const path = resolve(process.env.SUPERCOV_EVIDENCE_DIR, SHARES_FILES ? "node-test-processes.jsonl" : `node-test-process-${name}.jsonl`);
appendJsonLineSync(path, JSON.stringify({ worker: `node:test-${name}`, file: localFile(file), durationMs: Math.ceil(durationMs), background }));
}
let cacheWritesWhole = false;
function writePlaywrightCacheWhole() {
const transformCache = process.env.PWTEST_CACHE_DIR;
if (!transformCache || cacheWritesWhole)
return;
cacheWritesWhole = true;
const cacheFolder = resolve(transformCache) + sep;
const inCache = (file) => typeof file === "string" && resolve(file).startsWith(cacheFolder);
const writeFileSync = fs.writeFileSync;
const rmSync = fs.rmSync;
fs.rmSync = function (file, ...rest) {
if (inCache(file) && !basename(file).startsWith(".writing-"))
return;
return rmSync.call(this, file, ...rest);
};
fs.writeFileSync = function (file, ...rest) {
if (!inCache(file))
return writeFileSync.call(this, file, ...rest);
const partial = resolve(transformCache, `.writing-${process.pid}-${builtin("node:worker_threads").threadId}-${ownCrypto().randomUUID()}`);
try {
writeFileSync.call(this, partial, ...rest);
fs.renameSync(partial, file);
}
finally {
rmSync(partial, { force: true });
}
};
if (!setup.underway)
Module.syncBuiltinESMExports();
}
let executionLog;
function executionLogPath(configured) {
const named = (suffix) => `${configured.endsWith(".jsonl") ? configured.slice(0, -".jsonl".length) : configured}.${suffix}.jsonl`;
if (SHARES_FILES)
return named("host");
const shard = (process.env["SUPERCOV_EXECUTION_LOG_SHARD"] ?? "host").replace(/[^A-Za-z0-9_.-]/g, "_");
const own = (token) => named(`${shard}.${process.pid}-${token}`);
executionLog ??= { token: instanceToken(), path: undefined, size: 0 };
const path = own(executionLog.token);
if (executionLog.path !== path)
return path;
let currentSize = 0;
try {
currentSize = statSync(path).size;
}
catch {
currentSize = 0;
}
if (currentSize === executionLog.size)
return path;
executionLog = { token: instanceToken(true), path: undefined, size: 0 };
return own(executionLog.token);
}
function recordExecution(value) {
const configuredPath = process.env["SUPERCOV_EXECUTION_LOG"];
if (!configuredPath)
return;
try {
const path = executionLogPath(configuredPath);
const line = JSON.stringify({
at: String(Date.now()),
pid: process.pid,
ppid: process.ppid,
...value,
});
appendJsonLineSync(path, line);
if (executionLog)
executionLog = { token: executionLog.token, path, size: executionLog.size + Buffer.byteLength(line) + 1 };
}
catch {
}
}
function safeArgument(value) {
if (value.length <= 160 && !value.includes("\n") && !value.includes("\r"))
return value;
return {
bytes: Buffer.byteLength(value),
sha256: part("./atomic.cjs").sha256Hex(value),
};
}
function commandSummary(argv) {
return {
executable: argv[0] ? safeArgument(argv[0]) : undefined,
arguments: argv.slice(1, 9).map(safeArgument),
argumentCount: Math.max(0, argv.length - 1),
};
}
module.exports = {
__proto__: null,
FILE_MODE,
SHARES_FILES,
SYNCS_EACH_TEST,
appendJsonLineSync,
askBuiltin,
askEveryBuiltin,
builtin,
callSites,
commandSummary,
compile,
files,
heldFile,
hidesBuiltins,
installRuntime,
instanceToken,
isMeasured,
isNpm,
leaveAtOnce,
localFile,
makeDirectory,
maps,
measuredFiles,
modules,
noteListeners,
onBuiltin,
openToAll,
own,
ownCrypto,
part,
pathOf,
processInstanceToken,
programLoad,
recordExecution,
registerHooks,
relativePath,
sizesOf,
safeArgument,
setRuntime,
setup,
start,
writeNodeTestProcessTime,
writePlaywrightCacheWhole,
};
},
"./provenance.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const KINDS = new Map(Object.entries({
unit: "unit",
component: "component",
components: "component",
ct: "component",
integration: "integration",
int: "integration",
e2e: "e2e",
"end-to-end": "e2e",
offline: "e2e",
online: "e2e",
}));
const KIND_WORDS = /(?:^|[/_.-])(unit|components?|ct|integration|int|e2e|end-to-end|offline|online)(?=[/_.-]|$)/gi;
const HINTS = ["unit", "comp", "ct", "int", "e2e", "end", "line"];
const STRONG_RUNNER_KINDS = { playwright: "e2e" };
function segmentKind(segment) {
const lower = segment?.toLowerCase() ?? "";
if (!HINTS.some((hint) => lower.includes(hint)))
return undefined;
const words = segment.replace(/([a-z0-9])([A-Z])/g, "$1-$2");
const found = new Set();
for (const [, word] of words.matchAll(KIND_WORDS))
found.add(KINDS.get(word.toLowerCase()));
return [...found].at(-1);
}
function classifiedKind(value) {
if (!value)
return undefined;
return segmentKind(value);
}
function directoryKind(file) {
if (!file)
return undefined;
const segments = file.replaceAll("\\", "/").split("/").slice(0, -1);
for (let index = segments.length - 1; index >= 0; index -= 1) {
const kind = segmentKind(segments[index]);
if (kind)
return kind;
}
return undefined;
}
function basenameKind(file) {
if (!file)
return undefined;
return segmentKind(file.replaceAll("\\", "/").split("/").pop());
}
const KIND_TAGS = new Set(["unit", "component", "integration", "e2e"]);
let titleTag;
const titleTags = () => titleTag ??= /(?:^|\s)@([\p{L}\p{N}_][\p{L}\p{N}_:./-]*)/gu;
function testTags(named, titles) {
const tags = [];
const add = (value) => {
const tag = String(value).trim().replace(/^@/, "");
if (tag && !tags.includes(tag))
tags.push(tag);
};
for (const tag of Array.isArray(named) ? named : [])
add(tag);
for (const title of Array.isArray(titles) ? titles : []) {
if (typeof title !== "string" || !title.includes("@"))
continue;
for (const match of title.matchAll(titleTags()))
add(match[1]);
}
return tags;
}
function specFile(test) {
return test._requireFile || test.file || test.location?.file;
}
function inferTestProvenance({ runner, file, project, explicitKind, tags, }) {
const carried = tags ?? [];
const kindTag = explicitKind?.trim()
? undefined
: carried.find((tag) => KIND_TAGS.has(tag.toLowerCase()));
const provenance = kindTag
? {
runner,
kind: kindTag.toLowerCase(),
...(project ? { project } : {}),
source: "tag",
}
: inferredProvenance({ runner, file, project, explicitKind });
return carried.length > 0 ? { ...provenance, tags: carried } : provenance;
}
let last;
function inferredProvenance(test) {
if (last === undefined || ["runner", "file", "project", "explicitKind"].some((name) => test[name] !== last.test[name]))
last = { test, provenance: provenanceOf(test) };
return last.provenance;
}
function provenanceOf({ runner, file, project, explicitKind, }) {
if (explicitKind?.trim()) {
return {
runner,
kind: explicitKind.trim().toLowerCase(),
...(project ? { project } : {}),
source: "explicit",
};
}
const projectKind = classifiedKind(project);
if (projectKind) {
return {
runner,
kind: projectKind,
...(project ? { project } : {}),
source: "project",
};
}
const directory = directoryKind(file);
if (directory) {
return {
runner,
kind: directory,
...(project ? { project } : {}),
source: "path",
};
}
const strong = STRONG_RUNNER_KINDS[runner];
if (strong) {
return {
runner,
kind: strong,
...(project ? { project } : {}),
source: "runner-default",
};
}
const basename = basenameKind(file);
if (basename) {
return {
runner,
kind: basename,
...(project ? { project } : {}),
source: "path",
};
}
const defaultKind = runner === "vitest" || runner === "jest" || runner === "node:test" || runner === "bun:test" || runner === "mocha" || runner === "ava" || runner === "tap"
? "unit"
: "unknown";
return {
runner,
kind: defaultKind,
...(project ? { project } : {}),
source: defaultKind === "unknown" ? "unknown" : "runner-default",
};
}
module.exports = { inferTestProvenance, specFile, testTags };
},
"./runnerEntry.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { dirname, resolve } = require("node:path");
const { files, installRuntime, modules } = require("./processStart.cjs");
const { readFileSync, realpathSync } = files;
function takeOperands() {
const at = process.argv.indexOf("--", 2);
return at < 0 ? [] : process.argv.splice(at);
}
function useGeneratedVitestConfig(entrypoint) {
const generatedVitestConfig = process.env.SUPERCOV_GENERATED_VITEST_CONFIG;
if (!generatedVitestConfig || !/\/vitest(?:\.m?js)?$/.test(entrypoint))
return;
process.env.SUPERCOV_INSIDE_VITEST = "1";
const operands = takeOperands();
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
else if (/^--config(?:L|-l)oader(?:=|$)/.test(argument ?? "")) {
process.__SUPERCOV_VITEST_CONFIG_LOADER__ = argument.split("=")[1] ?? process.argv[index + 1];
}
}
for (let index = 2; index < process.argv.length; index += 1) {
const argument = process.argv[index];
if (!/^--coverage\.(?:thresholds(?:\.[^=]+)?|lines|functions|branches|statements|perFile|100|thresholdAutoUpdate)(?:=|$)/.test(argument))
continue;
const valued = !argument.includes("=") && /^(?:\d+(?:\.\d+)?|true|false)$/.test(process.argv[index + 1] ?? "");
process.argv.splice(index, valued ? 2 : 1);
index -= 1;
require("./coverageTools.cjs").noteSkippedCoverageThresholds("Vitest");
}
if (originalConfig) {
process.env.SUPERCOV_ORIGINAL_VITEST_CONFIG = originalConfig;
}
process.argv.push("--config", generatedVitestConfig);
const job = process.env.SUPERCOV_STRONG_JOB;
if (job) {
try {
process.argv.push(...Object.keys(JSON.parse(readFileSync(job, "utf8")).files ?? {}));
}
catch {
}
}
process.argv.push(...operands);
if (process.env.SUPERCOV_DEBUG === "1") {
console.error("[supercov] Vitest argv configured", {
entrypoint,
originalConfig,
generatedVitestConfig,
argv: process.argv.slice(2),
});
}
}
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
if (major > 5 || (major === 5 && minor >= 6))
process.argv.push("--noCheck");
}
async function adaptRunnerEntry(entrypoint) {
emitSwitchedTypeScript(entrypoint);
if ((process.env.NODE_TEST_CONTEXT || process.env.TAP_CHILD_ID) && process.env.SUPERCOV_STRONG_JOB && entrypoint) {
if (require("./strongJob.cjs").strongJob()?.runsFile(entrypoint) === false)
process.exit(0);
}
useGeneratedVitestConfig(entrypoint);
const isMochaEntrypoint = /\/node_modules\/(?:\.bin\/_?mocha|mocha\/(?:bin\/_?mocha(?:\.js)?|lib\/cli\/cli\.js|lib\/nodejs\/worker\.c?js))$/.test(entrypoint);
if (isMochaEntrypoint && process.env.SUPERCOV_EVIDENCE_DIR) {
installRuntime();
const { adaptMocha } = await modules.import("./mocha.mjs");
await adaptMocha(entrypoint);
}
if (/\/node_modules\/ava\/lib\/worker\/base\.js$/.test(entrypoint) && process.env.SUPERCOV_EVIDENCE_DIR) {
installRuntime();
const { adaptAva } = await modules.import("./ava.mjs");
await adaptAva(entrypoint);
}
if (process.env.TAP_CHILD_ID && process.env.SUPERCOV_EVIDENCE_DIR && entrypoint) {
installRuntime();
const { adaptTap } = await modules.import("./tap.mjs");
await adaptTap(entrypoint);
}
}
function useGeneratedJestConfig() {
const generatedJestConfig = resolve(__dirname, "jest.config.mjs");
const operands = takeOperands();
for (let index = 2; index < process.argv.length; index += 1) {
const argument = process.argv[index];
if (argument === "--config" || argument === "-c") {
const value = process.argv[index + 1];
if (value && resolve(value) !== resolve(generatedJestConfig))
process.env.SUPERCOV_ORIGINAL_JEST_CONFIG = resolve(value);
process.argv.splice(index, value ? 2 : 1);
index -= 1;
}
else if (argument?.startsWith("--config=")) {
const value = resolve(argument.slice("--config=".length));
if (value !== resolve(generatedJestConfig))
process.env.SUPERCOV_ORIGINAL_JEST_CONFIG = value;
process.argv.splice(index, 1);
index -= 1;
}
else if (/^--projects(?:=|$)/.test(argument ?? "")) {
let end = index + 1;
while (end < process.argv.length && !process.argv[end].startsWith("-"))
end += 1;
const [first, ...others] = process.argv.splice(index, end - index);
const values = [...(first.includes("=") ? [first.slice("--projects=".length)] : []), ...others];
const before = JSON.parse(process.env.SUPERCOV_ORIGINAL_JEST_PROJECTS ?? "[]");
process.env.SUPERCOV_ORIGINAL_JEST_PROJECTS = JSON.stringify([...before, ...values]);
index -= 1;
}
else if (/^--coverage-?[Tt]hreshold(?:=|$)/.test(argument ?? "")) {
const valued = !argument.includes("=") && process.argv[index + 1]?.startsWith("{");
process.argv.splice(index, valued ? 2 : 1);
index -= 1;
require("./coverageTools.cjs").noteSkippedCoverageThresholds("Jest");
}
}
process.argv.push("--config", generatedJestConfig, ...operands);
}
module.exports = { adaptRunnerEntry, takeOperands, useGeneratedJestConfig };
},
"./runnerEvidence.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { findSourceMap } = require("node:module");
const { dirname, isAbsolute, resolve, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { appendEvidenceRecord, atomicWriteFileSync, sha256Hex } = require("./atomic.cjs");
const { SYNCS_EACH_TEST, callSites, files, heldFile, isMeasured, localFile, maps, part, pathOf, processInstanceToken, writeNodeTestProcessTime } = require("./processStart.cjs");
const { inferTestProvenance, testTags } = require("./provenance.cjs");
const { closeSync, fsyncSync, openSync, readFileSync } = files;
const [major, minor] = process.versions.node.split(".").map(Number);
let lastRecorded = {};
function recordedFile(runner, file, kind) {
if (lastRecorded.runner !== runner || lastRecorded.file !== file || lastRecorded.kind !== kind)
lastRecorded = {
runner,
file,
kind,
provenance: inferTestProvenance({ runner, file, explicitKind: kind }),
journal: runner === "node:test" && file
? `node_test-${inFileName(file)}`
: runner.replace(/[^A-Za-z0-9_-]/g, "_"),
};
return lastRecorded;
}
const IN_FILE_NAMES = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_.-";
function inFileName(file) {
let name = "";
for (let at = 0; at < file.length; at += 1)
name += IN_FILE_NAMES.includes(file[at]) ? file[at] : `%${file.charCodeAt(at).toString(16)}`;
return name.length <= 120 ? name : `${name.slice(0, 120)}-${shortHash(file)}`;
}
function shortHash(text) {
let hash = 0x811c9dc5;
for (let at = 0; at < text.length; at += 1)
hash = Math.imul(hash ^ text.charCodeAt(at), 0x01000193);
return (hash >>> 0).toString(36).padStart(7, "0");
}
function idOf({ runner, file, line, column, name, role, parent, ordinal }) {
const parts = [runner, file ?? "unknown", line ?? 0, column ?? 0, name];
if (role === "setup")
parts.push("role", "setup");
if (parent)
parts.push("parent", parent);
if (ordinal)
parts.push("registration", ordinal);
const key = parts.length > 5 ? JSON.stringify(["registration-v2", ...parts]) : parts.join("\0");
return `${runner}:${sha256Hex(key).slice(0, 24)}`;
}
function registrationOf({ line, column, parent, registrationOrdinal }) {
return {
line,
column,
...(parent ? { parent: parent.testId } : {}),
...(registrationOrdinal ? { ordinal: registrationOrdinal } : {}),
};
}
function recordedTestId({ testId, registration, provenance, testFile: file, test: name, role }) {
return testId ?? idOf({ runner: provenance.runner, file, name, role, ...registration });
}
function runnerTestId(identity) {
const { runner, file, name, role } = identity;
return idOf({ runner, file: localFile(file), name, role, ...registrationOf(identity) });
}
const registered = new Map();
function registeredAs(identity) {
const { runner, role, parent, line, column, name } = identity;
const text = [runner, role, parent?.testKey, localFile(identity.file), line, column, name].join("\0");
let key = shortHash(text);
let known;
while ((known = registered.get(key)) !== undefined && known.text !== text)
key += "0";
if (known === undefined)
registered.set(key, known = { key, text, count: 0 });
return known;
}
class RunnerScope {
#identity;
#testId;
constructor(identity, { key }) {
const retry = identity.retry ?? 0;
const token = processInstanceToken();
this.#identity = identity;
this.version = 1;
this.runId = process.env["SUPERCOV_RUN_ID"] ?? "unscoped";
this.workerId = `${identity.runner}-${process.env["JEST_WORKER_ID"] ?? process.pid}-${token}`;
this.testKey = identity.registrationOrdinal ? `${key}-${identity.registrationOrdinal}` : key;
this.retry = retry;
this.attemptId = `${this.testKey}-${retry}-${token}`;
}
get testId() {
return this.#testId ??= runnerTestId(this.#identity);
}
toJSON() {
return { ...this, testId: this.testId };
}
}
function runnerExecutionScope(identity, known = registeredAs(identity)) {
return new RunnerScope(identity, known);
}
const FRAME_WITH_COLUMN = /(?:^at (?:async )?| \()((?:file:\/\/|\/|[A-Za-z]:[\\/]|\\\\).*):(\d+):(\d+)\)?$/;
const FRAME_WITH_LINE = /(?:^at (?:async )?| \()((?:file:\/\/|\/|[A-Za-z]:[\\/]|\\\\).*):(\d+)\)?$/;
function frameLocation(entry) {
const match = entry && (FRAME_WITH_COLUMN.exec(entry) ?? FRAME_WITH_LINE.exec(entry));
return match ? {
file: match[1],
line: Number(match[2]),
...(match[3] === undefined ? {} : { column: Number(match[3]) }),
} : undefined;
}
function framesAbove(boundary, limit) {
if (maps.stack === undefined || maps.others || Error.prepareStackTrace !== maps.stack)
return undefined;
const sites = callSites(boundary, limit);
return sites?.some((site) => site.isEval()) ? undefined : sites;
}
const ADDED = ["__", "/*", ")", "]", "}"];
function asAuthored(file, site) {
const at = site.getPosition();
const start = at - site.getColumnNumber() + 1;
if (isMeasured(file) || (start > 0 && file.code[start - 1] !== "\n"))
return false;
const before = file.code.slice(start, at);
return !ADDED.some((added) => before.includes(added));
}
function placeOf(site) {
const name = site.getFileName();
if (pathOf(name) === undefined)
return undefined;
const place = { file: name, line: site.getLineNumber(), column: site.getColumnNumber() };
const held = heldFile(name);
if (held === undefined || asAuthored(held, site))
return place;
const authored = part("./sourceMaps.cjs").authoredPlace(name, place.line, place.column);
return authored ? { file: authored.file, line: authored.line, column: authored.column } : place;
}
const MAPS_PLACES = typeof Bun === "undefined" && (major >= 22 || (major === 20 && minor >= 14));
const placeInCopy = (site) => ({ file: site.getFileName(), line: site.getLineNumber(), column: site.getColumnNumber() });
const toldPlace = (site) => heldFile(site.getFileName())?.given ? placeInCopy(site) : placeOf(site);
function toldByNode(boundary) {
const [site] = MAPS_PLACES ? callSites(boundary, Math.min(Error.stackTraceLimit, 1)) ?? [] : [];
const name = site?.getFileName();
if (pathOf(name) === undefined)
return undefined;
const held = heldFile(name);
return (held === undefined ? findSourceMap(name) : held.given) ? placeInCopy(site) : undefined;
}
const OWN_DIRECTORY = __dirname + sep;
const LOADER_FRAME = /\(node:internal\/modules\/|^at (?:async )?node:internal\/modules\//;
function runningTest(caller) {
const file = typeof Bun === "undefined"
? process.env.NODE_TEST_CONTEXT === "child-v8" ? process.argv[1] : undefined
: typeof Bun.main === "string" && isAbsolute(Bun.main) ? Bun.main : undefined;
return file ? { file } : caller;
}
function projectFile(file) {
let path = file;
try {
if (file.startsWith("file:"))
path = fileURLToPath(file);
}
catch {
return false;
}
return !(path.includes("node_modules") && /[\\/]node_modules[\\/]/.test(path)) && !path.startsWith(OWN_DIRECTORY);
}
function projectFileOf(site) {
const name = site.getFileName();
const held = heldFile(name);
const file = held !== undefined && isMeasured(held) ? placeOf(site).file : pathOf(name);
return file !== undefined && projectFile(file) ? file : undefined;
}
const isLoader = (site) => String(site.getFileName()).startsWith("node:internal/modules/");
function registeredIn(sites) {
let found;
let file;
let files = 0;
for (const site of sites) {
if (isLoader(site))
break;
const from = projectFileOf(site);
if (from !== undefined && from !== file) {
found = site;
file = from;
files += 1;
}
}
return { place: found && placeOf(found), only: files === 1 ? file : undefined };
}
function tellsAll([caller, next], within) {
if (caller === undefined)
return false;
if (next === undefined || isLoader(next))
return true;
return within !== undefined && next.getFunctionName() === "callBody" &&
String(next.getFileName()).startsWith(OWN_DIRECTORY) && projectFileOf(caller) === within;
}
function registrationLocation(boundary = registrationLocation, within = undefined) {
const limit = Error.stackTraceLimit;
const near = limit > 0 ? framesAbove(boundary, 2) ?? [] : [];
const sites = tellsAll(near, within) ? near.slice(0, 1) : framesAbove(boundary, limit > 0 && limit < 100 ? 100 : limit);
if (sites !== undefined) {
const caller = (sites.length > 0 && toldPlace(sites[0])) || {};
const { place, only } = registeredIn(sites);
return { caller, test: place ?? runningTest(caller), only };
}
let lines;
try {
if (typeof limit === "number" && limit > 0 && limit < 100)
Error.stackTraceLimit = 100;
const error = {};
Error.captureStackTrace(error, boundary);
lines = typeof error.stack === "string" ? error.stack.split("\n").slice(1) : [];
}
catch {
lines = [];
}
finally {
if (Error.stackTraceLimit !== limit)
Error.stackTraceLimit = limit;
}
const caller = frameLocation(lines[0]?.trim()) ?? {};
let test;
for (const line of lines) {
const entry = line.trim();
if (LOADER_FRAME.test(entry))
break;
const location = frameLocation(entry);
if (location && projectFile(location.file) && location.file !== test?.file)
test = location;
}
return { caller: toldByNode(boundary) ?? caller, test: test ?? runningTest(caller) };
}
function syncAttemptJournal(scope) {
let descriptor;
try {
descriptor = openSync(require("./transport.cjs").serverEvidencePath(scope), "r+");
}
catch {
return;
}
try {
fsyncSync(descriptor);
}
finally {
closeSync(descriptor);
}
}
function writeRunnerEvidence(identity, status, scope, evidenceDirectoryOverride, phases = [], server = [], snapshot = false, durationMs = undefined, runtime = []) {
const given = evidenceDirectoryOverride ?? process.env["SUPERCOV_EVIDENCE_DIR"];
if (!given)
return;
const evidenceDirectory = isAbsolute(given) ? given : resolve(given);
const testFile = localFile(identity.file);
const kind = process.env["SUPERCOV_TEST_KIND"];
const recorded = recordedFile(identity.runner, testFile, kind);
const tags = identity.role || (identity.tags === undefined && !identity.name.includes("@")) ? [] : testTags(identity.tags, [identity.name]);
const payload = {
...(identity.testId ? { testId: identity.testId } : { registration: registrationOf(identity) }),
...(scope ? { scope: { ...scope } } : {}),
test: identity.name,
...(testFile ? { testFile } : {}),
title: identity.name.split(" > ").at(-1) ?? identity.name,
retry: identity.retry ?? 0,
status,
...(typeof durationMs === "number" ? { durationMs: Math.round(durationMs) } : {}),
...(identity.role ? { role: identity.role } : {}),
provenance: tags.length === 0
? recorded.provenance
: inferTestProvenance({ runner: identity.runner, file: testFile, explicitKind: kind, tags }),
...(phases.length > 0 ? { phases } : {}),
runtime,
browser: [],
server,
};
if (SYNCS_EACH_TEST && scope)
syncAttemptJournal(scope);
if (snapshot) {
atomicWriteFileSync(resolve(evidenceDirectory, `attempt-${scope.attemptId}`, "mcdc.json"), JSON.stringify(payload));
} else {
appendEvidenceRecord(evidenceDirectory, recorded.journal, payload);
}
}
const OWN_FRAME = /[\\/]\.supercov[\\/](?:node_modules[\\/])?[^\\/:]+\.[cm]?js:\d+/u;
const CARRIER_FRAME = /^\s*at AsyncLocalStorage\.run \(node:internal\//u;
const FRAME_PATH = /^(\s*at (?:.*? \()?)((?:\/|[A-Za-z]:[\\/])[^()]*?)(:\d+:\d+\)?)$/u;
const packageTypes = new Map();
function loadedAsModule(file) {
if (/\.m[jt]sx?$/u.test(file))
return true;
if (/\.c[jt]sx?$/u.test(file))
return false;
const visited = [];
let directory = dirname(file);
let type;
for (;;) {
if (packageTypes.has(directory)) {
type = packageTypes.get(directory);
break;
}
visited.push(directory);
try {
type = JSON.parse(readFileSync(resolve(directory, "package.json"), "utf8")).type === "module";
break;
}
catch {
}
const parent = dirname(directory);
if (parent === directory) {
type = false;
break;
}
directory = parent;
}
for (const seen of visited)
packageTypes.set(seen, type);
return type;
}
function stackAsWritten(stack, whereItRan = false) {
const copy = process.env["SUPERCOV_PROJECT_ROOT"];
const project = whereItRan ? undefined : process.env["SUPERCOV_SOURCE_PROJECT_ROOT"];
const placed = (text) => copy && project && copy !== project ? text.split(copy).join(project) : text;
const lines = stack.split("\n");
const own = lines.map((line) => /^\s*at /u.test(line) && OWN_FRAME.test(line));
const limit = Error.stackTraceLimit;
let frames = 0;
return lines
.filter((line, index) => !own[index] && !(CARRIER_FRAME.test(line) && (own[index - 1] || own[index + 1])))
.map((line) => {
const frame = FRAME_PATH.exec(placed(line));
if (!frame || !project || !isAbsolute(frame[2]) || !frame[2].startsWith(project + sep) || !loadedAsModule(frame[2]))
return placed(line);
return `${frame[1]}${pathToFileURL(frame[2]).href}${frame[3]}`;
})
.filter((line) => !/^\s*at /u.test(line) || typeof limit !== "number" || !Number.isFinite(limit) || ++frames <= limit)
.join("\n");
}
module.exports = {
__proto__: null,
framesAbove,
placeOf,
recordedTestId,
registeredAs,
registrationLocation,
registrationOf,
runnerExecutionScope,
runnerTestId,
stackAsWritten,
writeNodeTestProcessTime,
writeRunnerEvidence,
};
},
"./runtime.mjs": function (exports, require, module, __filename, __dirname) { "use strict";// Buffer as it was when Supercov loaded. Tests replace globals -- axios's set
var capturedBuffer = typeof Buffer === "undefined" ? void 0 : Buffer;
var stringify = JSON.stringify;
var COVERAGE_SCOPE_HEADER = "x-supercov-scope";
var COVERAGE_PHASE_HEADER = "x-supercov-phase";
var COVERAGE_SCOPE_COOKIE = "__supercov_scope";
var COVERAGE_PHASE_COOKIE = "__supercov_phase";
var COVERAGE_SCOPE_SITE_COOKIE = "__supercov_scope_site";
var COVERAGE_PHASE_SITE_COOKIE = "__supercov_phase_site";
var COVERAGE_CARRIER_ENV = "SUPERCOV_CONTEXT";
var DEFAULT_SERVER_EVIDENCE_ROOT = "/tmp/supercov-server-evidence";
var configuredRoot = { env: void 0, root: DEFAULT_SERVER_EVIDENCE_ROOT };
function configuredServerEvidenceRoot() {
const env = typeof process !== "undefined" ? process.env : void 0;
if (env === void 0 || env === null)
return DEFAULT_SERVER_EVIDENCE_ROOT;
if (env === configuredRoot.env)
return configuredRoot.root;
const configured = env["SUPERCOV_SERVER_EVIDENCE_ROOT"];
configuredRoot = { env, root: configured ? configured : DEFAULT_SERVER_EVIDENCE_ROOT };
return configuredRoot.root;
}
function nonEmpty(value) {
return typeof value === "string" && value.length > 0;
}
function safeKey(value) {
return /^[a-zA-Z0-9_-]+$/.test(value);
}
function pathComponent(value) {
const safe = value.replace(/[^a-zA-Z0-9_-]/g, "_");
return safe || "unscoped";
}
function encodeCoverageScope(scope) {
return new URLSearchParams(Object.assign({
v: String(scope.version),
r: scope.runId,
w: scope.workerId,
t: scope.testId,
k: scope.testKey,
a: String(scope.retry),
i: scope.attemptId
}, scope.mutant ? { m: scope.mutant } : {})).toString();
}
function decodeCoverageScope(encoded) {
if (!encoded)
return void 0;
try {
const values = new URLSearchParams(encoded);
const runId = values.get("r");
const workerId = values.get("w");
const testId2 = values.get("t");
const testKey = values.get("k");
const attemptId = values.get("i");
const retry = Number(values.get("a"));
const mutant = values.get("m");
if (values.get("v") !== "1" || !nonEmpty(runId) || !nonEmpty(workerId) || !nonEmpty(testId2) || !nonEmpty(testKey) || !safeKey(testKey) || !nonEmpty(attemptId) || !safeKey(attemptId) || !Number.isSafeInteger(retry) || retry < 0 || mutant !== null && parseMutant(mutant) === void 0)
return void 0;
if (mutant !== null)
enablePerRequestMutants();
return {
version: 1,
runId,
workerId,
testId: testId2,
testKey,
retry,
attemptId,
...(mutant !== null ? { mutant } : {})
};
} catch (e) {
return void 0;
}
}
function encodeCoverageCarrier(carrier) {
return capturedBuffer.from(JSON.stringify(carrier), "utf8").toString("base64url");
}
function decodeCoverageCarrier(encoded) {
if (!encoded)
return void 0;
try {
const value = JSON.parse(capturedBuffer.from(encoded, "base64url").toString("utf8"));
if (value.version !== 1)
return void 0;
if (value.scope) {
const roundTrip = decodeCoverageScope(encodeCoverageScope(value.scope));
if (!roundTrip)
return void 0;
}
if (value.phaseId !== void 0 && value.phaseId.length === 0)
return void 0;
return value;
} catch (e) {
return void 0;
}
}
var lastRunDirectory = {};
function serverRunEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
if (lastRunDirectory.runId !== runId || lastRunDirectory.root !== root)
lastRunDirectory = { runId, root, directory: `${root.replace(/\/+$/, "")}/${pathComponent(runId)}` };
return lastRunDirectory.directory;
}
function serverEvidenceDirectory(scope, root = configuredServerEvidenceRoot()) {
return `${serverRunEvidenceDirectory(scope.runId, root)}/attempts`;
}
function serverEvidencePath(scope, root = configuredServerEvidenceRoot()) {
return `${serverEvidenceDirectory(scope, root)}/${pathComponent(scope.attemptId)}.jsonl`;
}
var scopedEvidenceLocations = /* @__PURE__ */ new WeakMap();
function scopedEvidenceLocation(scope) {
const root = configuredServerEvidenceRoot();
const known = scopedEvidenceLocations.get(scope);
if (known !== void 0 && known.root === root)
return known;
const location = { root, directory: serverEvidenceDirectory(scope, root), path: serverEvidencePath(scope, root) };
scopedEvidenceLocations.set(scope, location);
return location;
}
function backgroundEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
return `${serverRunEvidenceDirectory(runId, root)}/background`;
}
function backgroundEvidencePath(runId, processId = typeof process === "undefined" ? "unknown" : String(process.pid), root = configuredServerEvidenceRoot()) {
return `${backgroundEvidenceDirectory(runId, root)}/${pathComponent(processId)}.jsonl`;
}
var builtinMapGet = Map.prototype.get;
var builtinMapSet = Map.prototype.set;
var builtinMapHas = Map.prototype.has;
var builtinSetAdd = Set.prototype.add;
var builtinSetHas = Set.prototype.has;
var builtinWeakMapGet = WeakMap.prototype.get;
var builtinWeakMapSet = WeakMap.prototype.set;
var runtimeGlobal = globalThis;
const { defineProperty } = Object;
const unlisted = { writable: true, configurable: true, enumerable: false };
for (const name of [
"__SUPERCOV_ACTIVATE_PROBE_CONTEXT__",
"__SUPERCOV_ACTIVE_SCOPE__",
"__SUPERCOV_ASSERTION_PHASE_BRIDGE__",
"__SUPERCOV_ASSERTION_PHASE_OPENER__",
"__SUPERCOV_ASSERTION_PHASE_STARTED__",
"__SUPERCOV_ATTEMPT__",
"__SUPERCOV_BROWSER_FETCH_PATCHED__",
"__SUPERCOV_BUFFER_EXIT_INSTALLED__",
"__SUPERCOV_BUFFER_FLUSHERS__",
"__SUPERCOV_CHILD_PATCHED__",
"__SUPERCOV_COLUMNS_SNAPSHOT__",
"__SUPERCOV_COMPACT_SNAPSHOT__",
"__SUPERCOV_COVERAGE_SNAPSHOT__",
"__SUPERCOV_EMITTER_CONTEXT_MAPS__",
"__SUPERCOV_EMITTER_PATCHED_INSTANCES__",
"__SUPERCOV_FETCH_PATCHED__",
"__SUPERCOV_HANDED_ON__",
"__SUPERCOV_MCDC_SNAPSHOT__",
"__SUPERCOV_MCDC_STATES__",
"__SUPERCOV_MCDC_TEST_ID__",
"__SUPERCOV_MODULE_LOADS__",
"__SUPERCOV_PHASE_ID__",
"__SUPERCOV_RESET__",
"__SUPERCOV_SERVER_PHASE_STORAGES__",
"__SUPERCOV_SIGNAL_WATCH__",
"__SUPERCOV_TERMINATION_FLUSHERS__",
"__SUPERCOV_TERMINATION_INSTALLED__",
"__SUPERCOV_WASM_REGIONS__",
"__SUPERCOV_WASM_REGISTRY__",
"__SUPERCOV_WASM_STRONG__",
"__SUPERCOV_WORKER_EVIDENCE__",
"__SUPERCOV_WORKER_TOKEN__",
])
defineProperty(runtimeGlobal, name, unlisted);
var runtimeInstanceToken = module.instance;
var runtimeInstance = runtimeInstanceToken === "__SUPERCOV_RUNTIME_INSTANCE__" ? "application" : runtimeInstanceToken;
var _a;
var isBrowser = !(typeof process !== "undefined" && typeof ((_a = process.versions) == null ? void 0 : _a.node) === "string" && getFs());
var _a2;
var testId = (_a2 = runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _a2 : "unscoped";
var storageKey = "__supercov_coverage_" + testId;
var phaseStorageKey = "__supercov_phase";
function vectorKey(vector) {
let key = "";
for (let index = 0; index < vector.values.length; index += 1) {
const value = vector.values[index];
key += value === null ? "-" : value ? "T" : "F";
}
return key + (vector.outcome ? ":T" : ":F");
}
function nodeModule(id) {
if (isBrowser || typeof process === "undefined")
return void 0;
const get = process[Symbol.for("supercov.builtin")] || process.getBuiltinModule;
return get ? get(id) : void 0;
}
function getFs() {
try {
return nodeModule("node:fs");
} catch (e) {
return void 0;
}
}
function emptyEventLog() {
return { type: [], id: [], vector: [], timestampMs: [], phaseId: [], environment: [] };
}
function pointSlot(into, id) {
let slot = builtinMapGet.call(into.points, id);
if (slot === void 0) {
slot = { id, epoch: 0, reset: void 0, position: -1 };
builtinMapSet.call(into.points, id, slot);
}
return slot;
}
function includePoint(into, slot) {
if (slot.reset !== into.reset) {
slot.reset = into.reset;
slot.position = into.hits.length;
into.hits[slot.position] = slot.id;
}
}
function eventObjects(log, hits) {
const events = new Array(log.id.length);
for (let position = 0; position < events.length; position += 1) {
const phaseId = log.phaseId[position];
const raw = log.id[position];
const id = typeof raw === "number" ? hits[raw] : raw;
events[position] = log.type[position] === "hit" ? hitEvent(id, log.timestampMs[position], phaseId, log.environment[position]) : decisionEvent(id, log.vector[position], log.timestampMs[position], phaseId, log.environment[position]);
}
return events;
}
function createState() {
var _a8, _b, _c, _d;
const state2 = {
decisions: /* @__PURE__ */ new Map(),
hits: [],
points: /* @__PURE__ */ new Map(),
reset: {},
eventLog: emptyEventLog(),
logicals: /* @__PURE__ */ new Map(),
comparisons: /* @__PURE__ */ new Map(),
eventKeys: /* @__PURE__ */ new Map(),
modules: /* @__PURE__ */ new Map(),
nextPoint: 0,
nextDecision: 0,
snapshot: void 0,
buffers: /* @__PURE__ */ new Map(),
journals: /* @__PURE__ */ new Map(),
backgrounds: /* @__PURE__ */ new Map(),
pendingLogs: /* @__PURE__ */ new Set(),
logSerial: 0,
open: { epoch: Number.NaN, given: void 0, active: void 0, log: void 0, context: void 0, seen: void 0, lane: Number.NaN, serial: 0, ids: void 0 },
pointsById: /* @__PURE__ */ new Map(),
outcomes: /* @__PURE__ */ new Map(),
vectors: /* @__PURE__ */ new Map(),
backgroundWriters: /* @__PURE__ */ new Map(),
backgroundShardSizes: /* @__PURE__ */ new Map(),
backgroundDescriptors: /* @__PURE__ */ new Map(),
backgroundSequence: 0,
assertionPhases: /* @__PURE__ */ new Map(),
probeV2Clock: { e: Number.NaN, fast: true },
clockKeeper: void 0,
told: false,
lastContext: void 0,
lastGeneration: 0,
lastEpoch: 0,
everyCallbackTold: false,
contextsWorkedOut: 0,
unwatchScopes: void 0,
probeV2ContextEpochs: /* @__PURE__ */ new Map(),
probeV2ContextEpochCache: /* @__PURE__ */ new WeakMap(),
probeV2EpochGeneration: 0,
probeV2SavedEpochs: [],
probeV2NextEpoch: 1,
createdEvidenceDirectories: /* @__PURE__ */ new Set(),
serverFlushScheduled: false,
serverExitHookInstalled: false,
serverTransportFailure: void 0
};
if (!isBrowser)
return state2;
try {
const stored = JSON.parse((_a8 = localStorage.getItem(storageKey)) != null ? _a8 : "{}");
for (const snapshot of (_b = stored.decisions) != null ? _b : []) {
state2.decisions.set(snapshot.id, {
id: snapshot.id,
vectors: new Map(snapshot.vectors.map((vector) => [vectorKey(vector), vector]))
});
}
for (const id of (_c = stored.hits) != null ? _c : [])
includePoint(state2, pointSlot(state2, id));
for (const event of (_d = stored.events) != null ? _d : [])
recordEvent(state2, event.type, event.id, event.vector, event.timestampMs, event.phaseId, event.environment);
} catch (e) {
}
return state2;
}
var _a3;
var runtimeStates = (_a3 = runtimeGlobal.__SUPERCOV_MCDC_STATES__) != null ? _a3 : /* @__PURE__ */ new Map();
runtimeGlobal.__SUPERCOV_MCDC_STATES__ = runtimeStates;
var _a4;
var state = (_a4 = runtimeStates.get(runtimeInstance)) != null ? _a4 : createState();
runtimeStates.set(runtimeInstance, state);
function createServerPhaseStorage() {
var _a8;
if (isBrowser || typeof process === "undefined")
return void 0;
try {
const AsyncLocalStorage = (_a8 = nodeModule("node:async_hooks")) == null ? void 0 : _a8.AsyncLocalStorage;
return AsyncLocalStorage ? new AsyncLocalStorage() : void 0;
} catch (e) {
return void 0;
}
}
var _a5;
var serverPhaseStorages = (_a5 = runtimeGlobal.__SUPERCOV_SERVER_PHASE_STORAGES__) != null ? _a5 : /* @__PURE__ */ new Map();
runtimeGlobal.__SUPERCOV_SERVER_PHASE_STORAGES__ = serverPhaseStorages;
var _a6;
var serverPhaseStorage = (_a6 = serverPhaseStorages.get(runtimeInstance)) != null ? _a6 : createServerPhaseStorage();
if (serverPhaseStorage)
serverPhaseStorages.set(runtimeInstance, serverPhaseStorage);
var runOutside = createRunOutside();
function createRunOutside() {
if (!serverPhaseStorage)
return void 0;
const { AsyncResource } = nodeModule("node:async_hooks");
if (!AsyncResource)
return void 0;
const outside = new AsyncResource("SUPERCOV");
const { runInAsyncScope } = AsyncResource.prototype;
return (callback) => Reflect.apply(runInAsyncScope, outside, [callback]);
}
var REQUEST_LIFETIME = Symbol.for("supercov.requestLifetime");
function contextOf(carrier) {
const { scope, phaseId } = carrier;
const lifetime = carrier[REQUEST_LIFETIME];
if (lifetime)
return { ...(scope ? { scope } : {}), ...(phaseId ? { phaseId } : {}), [REQUEST_LIFETIME]: lifetime };
return scope ? phaseId ? { scope, phaseId } : { scope } : phaseId ? { phaseId } : {};
}
function answered(context) {
const lifetime = context[REQUEST_LIFETIME];
return lifetime !== void 0 && lifetime.answered;
}
function requestLifetime(request, response) {
let lifetime = request[REQUEST_LIFETIME];
if (lifetime !== void 0)
return lifetime;
lifetime = { answered: false };
Object.defineProperty(request, REQUEST_LIFETIME, { __proto__: null, value: lifetime, configurable: true });
const answer = () => queueMicrotask(() => {
lifetime.answered = true;
});
for (const event of ["finish", "close"])
response.once(event, answer);
return lifetime;
}
function probeV2ContextKey(context) {
var _b;
const phase = currentPhaseId(context) || "unscoped";
if (!context.scope) {
const runId = typeof process !== "undefined" ? process.env["SUPERCOV_RUN_ID"] : void 0;
return `background\0${(_b = runId != null ? runId : runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _b : testId}\0${phase}`;
}
return `scope\0${attemptKey(context.scope)}\0${phase}`;
}
function activateProbeV2Key(key) {
let epoch = builtinMapGet.call(state.probeV2ContextEpochs, key);
if (epoch === void 0) {
epoch = nextProbeV2Epoch();
builtinMapSet.call(state.probeV2ContextEpochs, key, epoch);
}
state.probeV2Clock.e = epoch;
return epoch;
}
function activateNextProbeV2Epoch() {
const epoch = nextProbeV2Epoch();
state.probeV2Clock.e = epoch;
return epoch;
}
function renewEpochs() {
state.probeV2EpochGeneration += 1;
state.probeV2SavedEpochs.fill(Number.NaN);
}
function nextProbeV2Epoch() {
state.probeV2NextEpoch += 1;
if (state.probeV2NextEpoch >= 4294967295)
beginEpochsAgain();
return state.probeV2NextEpoch;
}
function beginEpochsAgain() {
state.probeV2NextEpoch = 1;
state.probeV2ContextEpochs.clear();
renewEpochs();
for (const module of state.modules.values()) {
module.hitEpochs.fill(0);
module.pointEpochs.fill(0);
module.vectorEpochs.fill(0);
}
for (const slot of state.points.values())
slot.epoch = 0;
for (const probes of [state.pointsById, ...state.outcomes.values(), ...state.vectors.values()]) {
for (const known of probes.values())
known.epoch = 0;
}
closeLog();
}
var emptyProbeV2Context = Object.freeze({});
function recordedContext(context) {
const over = answered(context);
if (!over && (context.scope || context.phaseId))
return context;
const scope = runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__;
if (scope) {
if (state.activeContext === void 0 || state.activeContext.scope !== scope)
state.activeContext = { scope };
return state.activeContext;
}
return over || context.request === void 0 ? emptyProbeV2Context : context;
}
function activateProbeV2Context(given) {
if (state.snapshot !== void 0)
return activateProbeV2Key(currentPhaseId(answered(given) ? void 0 : given) || void 0);
const context = recordedContext(given);
if (!context.scope && context.request === void 0)
return activateProbeV2Key(probeV2ContextKey(context));
const cached = builtinWeakMapGet.call(state.probeV2ContextEpochCache, context);
if (cached !== void 0 && cached.generation === state.probeV2EpochGeneration) {
state.probeV2Clock.e = cached.epoch;
return cached.epoch;
}
const epoch = context.scope ? activateProbeV2Key(probeV2ContextKey(context)) : activateNextProbeV2Epoch();
builtinWeakMapSet.call(state.probeV2ContextEpochCache, context, { generation: state.probeV2EpochGeneration, epoch });
return epoch;
}
var serverTiming = !isBrowser && typeof process !== "undefined" && process.env && process.env["SUPERCOV_PHASE_TIMING"] === "1" ? { asyncHookCallbacks: 0, contextResolutions: 0 } : void 0;
if (serverTiming) {
try {
process.once("exit", function supercovTells() {
if (serverTiming.asyncHookCallbacks || serverTiming.contextResolutions)
process.stderr.write(`[supercov-timing] server ${process.pid} asyncHookCallbacks=${serverTiming.asyncHookCallbacks} contextResolutions=${serverTiming.contextResolutions}\n`);
});
} catch (e) {
}
}
function runningContext() {
const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
if (stored !== void 0)
return stored;
const carried = environmentRequestContext();
return carried !== void 0 ? carried : emptyProbeV2Context;
}
function resolveProbeV2Epoch() {
if (serverTiming)
serverTiming.contextResolutions += 1;
return activateProbeV2Context(runningContext());
}
function contextEpoch() {
const clock = state.probeV2Clock;
const epoch = clock.e;
if (epoch === epoch)
return epoch;
if (!clock.fast) {
const context = serverPhaseStorage.getStore();
if (context !== void 0 && context === state.lastContext && state.lastGeneration === state.probeV2EpochGeneration)
return state.lastEpoch;
const worked = resolveProbeV2Epoch();
if (!worthAHook())
clock.e = Number.NaN;
if (context !== void 0 && context.scope && context[REQUEST_LIFETIME] === void 0) {
state.lastContext = context;
state.lastGeneration = state.probeV2EpochGeneration;
state.lastEpoch = worked;
}
return worked;
}
const worked = resolveProbeV2Epoch();
if (!clock.fast && !worthAHook())
clock.e = Number.NaN;
return worked;
}
function keepsEpoch() {
if (state.clockKeeper === void 0 && !keepByCalls())
installProbeV2AsyncHook();
return state.clockKeeper !== "none";
}
function withProbeV2Context(context, callback) {
if (!keepsEpoch())
return callback();
const clock = state.probeV2Clock;
const previous = clock.e;
const generation = state.probeV2EpochGeneration;
activateProbeV2Context(context);
try {
return callback();
} finally {
clock.e = generation === state.probeV2EpochGeneration ? previous : Number.NaN;
}
}
function followStoredContext(storage) {
const clock = state.probeV2Clock;
let outside = clock.e;
let set = state.probeV2EpochGeneration;
let known;
let lifetime;
let ended = false;
let generation;
let epoch;
Object.defineProperty(clock, "e", {
configurable: true,
enumerable: true,
get() {
const context = storage.getStore();
if (context === void 0)
return set === state.probeV2EpochGeneration ? outside : Number.NaN;
if (context !== known || generation !== state.probeV2EpochGeneration || lifetime !== void 0 && lifetime.answered !== ended) {
known = context;
lifetime = context[REQUEST_LIFETIME];
ended = answered(context);
epoch = activateProbeV2Context(context);
generation = state.probeV2EpochGeneration;
}
return epoch;
},
set(value) {
if (storage.getStore() === void 0) {
outside = value;
set = state.probeV2EpochGeneration;
}
}
});
}
function installProbeV2AsyncHook() {
if (state.clockKeeper !== void 0 && state.clockKeeper !== "calls")
return;
const clock = state.probeV2Clock;
if (state.unwatchScopes)
state.unwatchScopes();
if (state.clockKeeper === "calls" && !state.told) {
state.clockKeeper = "none";
clock.fast = false;
clock.e = Number.NaN;
return;
}
state.clockKeeper = "hook";
clock.fast = true;
try {
if (process.versions && process.versions.bun) {
followStoredContext(serverPhaseStorage);
return;
}
const { createHook } = nodeModule("node:async_hooks");
const epochs = state.probeV2SavedEpochs;
let called = false;
createHook({
before() {
called = true;
if (serverTiming)
serverTiming.asyncHookCallbacks += 1;
epochs.push(clock.e);
clock.e = NaN;
},
after() {
clock.e = epochs.length === 0 ? NaN : epochs.pop();
}
}).enable();
runOutside(() => {
});
if (!called)
followStoredContext(serverPhaseStorage);
} catch (e) {
state.clockKeeper = "none";
clock.fast = false;
clock.e = Number.NaN;
}
}
function keepByCalls() {
const beforeCallbacks = process[Symbol.for("supercov.beforeCallbacks")];
if (!state.everyCallbackTold || !beforeCallbacks)
return false;
state.told = Object.getOwnPropertySymbols((async () => {
})()).length !== 0;
const { prototype } = nodeModule("node:async_hooks").AsyncResource;
const native = Object.getOwnPropertyDescriptor(prototype, "runInAsyncScope");
if (!native || !native.configurable || !native.value || !beforeCallbacks(installProbeV2AsyncHook))
return false;
const clock = state.probeV2Clock;
Object.defineProperty(prototype, "runInAsyncScope", {
configurable: true,
enumerable: native.enumerable,
get() {
clock.e = Number.NaN;
if (NODE_SCOPES.indexOf(scopeClass(this)) < 0)
installProbeV2AsyncHook();
return native.value;
},
set(value) {
installProbeV2AsyncHook();
this.runInAsyncScope = value;
}
});
state.unwatchScopes = () => {
state.unwatchScopes = void 0;
Object.defineProperty(prototype, "runInAsyncScope", native);
};
state.clockKeeper = "calls";
clock.fast = false;
clock.e = Number.NaN;
return true;
}
const NODE_SCOPES = ["AsyncResource", "Test", "TestHook", "Suite"];
function scopeClass(scope) {
try {
return scope.constructor.name;
} catch (e) {
return void 0;
}
}
function followNodeTests() {
state.everyCallbackTold = true;
}
const WORTH_A_HOOK = 4096;
function worthAHook() {
if (!state.told || state.clockKeeper !== "calls" || (state.contextsWorkedOut += 1) < WORTH_A_HOOK)
return false;
installProbeV2AsyncHook();
return state.probeV2Clock.fast;
}
runtimeGlobal.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__ = (browserTestId, browserPhaseId) => {
if (state.probeV2Clock.fast)
activateProbeV2Key(`browser\0${browserTestId}\0${browserPhaseId != null ? browserPhaseId : "unscoped"}`);
};
function decisionSnapshot() {
return [...state.decisions.values()].map((decision) => ({
id: decision.id,
vectors: [...decision.vectors.values()]
}));
}
function logicalSnapshot() {
return [...state.logicals.entries()].map(([id, vectors]) => ({
id,
vectors: [...vectors.values()]
}));
}
function comparisonSnapshot() {
return [...state.comparisons.entries()].map(([id, outcomes]) => ({
id,
outcomes: [...outcomes]
}));
}
function coverageSnapshot() {
const snapshot = {
decisions: decisionSnapshot(),
hits: [...state.hits],
events: eventObjects(state.eventLog, state.hits),
logicals: logicalSnapshot()
};
if (state.comparisons.size)
snapshot.comparisons = comparisonSnapshot();
return snapshot;
}
function coverageSnapshotColumns() {
const log = state.eventLog;
const hits = [...state.hits];
const comparisons = state.comparisons.size ? { comparisons: comparisonSnapshot() } : {};
const decisions = decisionSnapshot();
const logicals = logicalSnapshot();
if (log.id.length === 0)
return { decisions, hits, events: [], logicals, ...comparisons };
const tables = { types: /* @__PURE__ */ new Map(), phases: /* @__PURE__ */ new Map(), environments: /* @__PURE__ */ new Map() };
const index = (table, value) => {
let found = table.get(value);
if (found === void 0) {
found = table.size;
table.set(value, found);
}
return found;
};
const columns = { id: [], type: [], phase: [], environment: [], t: [], vector: {} };
let previous = 0;
for (let position = 0; position < log.id.length; position += 1) {
const id = log.id[position];
const slot = typeof id === "number" ? void 0 : builtinMapGet.call(state.points, id);
columns.id.push(slot !== void 0 && slot.reset === state.reset ? slot.position : id);
const phaseId = log.phaseId[position];
columns.type.push(index(tables.types, log.type[position]));
columns.phase.push(phaseId ? index(tables.phases, phaseId) : -1);
columns.environment.push(index(tables.environments, log.environment[position]));
columns.t.push(log.timestampMs[position] - previous);
previous = log.timestampMs[position];
if (log.type[position] !== "hit")
columns.vector[position] = log.vector[position];
}
return {
decisions,
hits,
logicals,
...comparisons,
eventColumns: {
types: [...tables.types.keys()],
phases: [...tables.phases.keys()],
environments: [...tables.environments.keys()],
...columns
}
};
}
function resetCoverage(testId2) {
state.decisions.clear();
state.hits = [];
state.reset = {};
state.eventLog = emptyEventLog();
state.logicals.clear();
state.comparisons.clear();
state.eventKeys.clear();
if (state.snapshot !== void 0)
enableRuntimeSnapshotEvidence();
state.probeV2ContextEpochs.clear();
renewEpochs();
activateNextProbeV2Epoch();
if (!state.probeV2Clock.fast)
state.probeV2Clock.e = NaN;
if (testId2)
runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__ = testId2;
if (isBrowser) {
try {
localStorage.removeItem(storageKey);
} catch (e) {
}
}
}
runtimeGlobal.__SUPERCOV_MCDC_SNAPSHOT__ = decisionSnapshot;
runtimeGlobal.__SUPERCOV_COVERAGE_SNAPSHOT__ = coverageSnapshot;
function compactSnapshotText(snapshot) {
if (!snapshot || typeof snapshot !== "object" || !Array.isArray(snapshot.events) || !Array.isArray(snapshot.hits))
return JSON.stringify(snapshot);
const strings = [];
const stringIndexes = /* @__PURE__ */ new Map();
const intern = (value) => {
let index = stringIndexes.get(value);
if (index === void 0) {
index = strings.length;
strings.push(value);
stringIndexes.set(value, index);
}
return index;
};
const shapes = [];
const shapeIndexes = /* @__PURE__ */ new Map();
const rows = [];
for (let position = 0; position < snapshot.events.length; position += 1) {
const event = snapshot.events[position];
if (!event || typeof event !== "object" || Array.isArray(event))
return JSON.stringify(snapshot);
const fields = [];
const values = [];
const keys = Object.keys(event);
for (let index = 0; index < keys.length; index += 1) {
const value = event[keys[index]];
if (value === void 0 || typeof value === "function" || typeof value === "symbol")
continue;
if (typeof value === "string") {
fields.push(`s${keys[index]}`);
values.push(intern(value));
} else {
fields.push(`v${keys[index]}`);
values.push(value);
}
}
const name = fields.join("\0");
let shape = shapeIndexes.get(name);
if (shape === void 0) {
shape = shapes.length;
shapes.push(fields);
shapeIndexes.set(name, shape);
}
rows.push(shape);
for (let index = 0; index < values.length; index += 1)
rows.push(values[index]);
}
const hits = [];
for (let index = 0; index < snapshot.hits.length; index += 1) {
if (typeof snapshot.hits[index] !== "string")
return JSON.stringify(snapshot);
hits.push(intern(snapshot.hits[index]));
}
const rest = {};
const keys = Object.keys(snapshot);
for (let index = 0; index < keys.length; index += 1) {
if (keys[index] !== "events" && keys[index] !== "hits")
rest[keys[index]] = snapshot[keys[index]];
}
return JSON.stringify({ supercovCompactSnapshot: 1, order: keys, rest, strings, shapes, rows, hits });
}
runtimeGlobal.__SUPERCOV_COMPACT_SNAPSHOT__ = compactSnapshotText;
runtimeGlobal.__SUPERCOV_COLUMNS_SNAPSHOT__ = () => JSON.stringify(coverageSnapshotColumns());
runtimeGlobal.__SUPERCOV_RESET__ = resetCoverage;
var workerEvidenceChannelName = "__supercov_worker_evidence__";
var workerEvidence = null;
function workerEvidenceChanged() {
if (workerEvidence === null || workerEvidence.changed)
return;
workerEvidence.changed = true;
if (!workerEvidence.pushed)
return;
workerEvidence.pushed = false;
try {
workerEvidence.channel.postMessage({ token: workerEvidence.token, current: false });
} catch (e) {
}
}
function pushWorkerEvidence() {
if (workerEvidence === null || workerEvidence.pushed)
return;
workerEvidence.changed = false;
workerEvidence.pushed = true;
try {
workerEvidence.channel.postMessage({ token: workerEvidence.token, url: workerEvidence.url, current: true, snapshot: coverageSnapshot() });
} catch (e) {
workerEvidence.pushed = false;
}
}
(function installWorkerEvidenceTransport() {
if (!isBrowser || typeof BroadcastChannel !== "function")
return;
if (typeof WorkerGlobalScope === "function" && runtimeGlobal instanceof WorkerGlobalScope) {
if (typeof Atomics !== "object" || typeof Atomics.wait !== "function" || runtimeGlobal.__SUPERCOV_WORKER_TOKEN__)
return;
try {
const token = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
const url = runtimeGlobal.location ? String(runtimeGlobal.location.href) : "";
workerEvidence = { channel: new BroadcastChannel(workerEvidenceChannelName), token, url, changed: true, pushed: false };
runtimeGlobal.__SUPERCOV_WORKER_TOKEN__ = token;
const wait = Atomics.wait;
Atomics.wait = function wait2(typedArray, index, value, timeout) {
pushWorkerEvidence();
return Reflect.apply(wait, Atomics, arguments);
};
} catch (e) {
workerEvidence = null;
}
return;
}
if (typeof document === "undefined" || runtimeGlobal.__SUPERCOV_WORKER_EVIDENCE__)
return;
const received = /* @__PURE__ */ new Map();
try {
const channel = new BroadcastChannel(workerEvidenceChannelName);
channel.onmessage = (event) => {
const message = event.data;
if (!message || typeof message.token !== "string")
return;
const pushed = received.get(message.token);
if (message.current)
received.set(message.token, { url: message.url, snapshot: message.snapshot, current: true });
else if (pushed)
pushed.current = false;
};
} catch (e) {
return;
}
runtimeGlobal.__SUPERCOV_WORKER_EVIDENCE__ = () => Array.from(received, ([token, pushed]) => ({ token, url: pushed.url, current: pushed.current, snapshot: pushed.snapshot }));
})();
var persistBrowserListenersInstalled = false;
function evidenceSize() {
let size = state.hits.length + state.eventLog.id.length;
for (const decision of state.decisions.values())
size += decision.vectors.size;
for (const vectors of state.logicals.values())
size += vectors.size;
for (const outcomes of state.comparisons.values())
size += outcomes.size;
return size;
}
var handedOverSize = -1;
function persistBrowserNow() {
if (!isBrowser)
return;
try {
if (handedOverSize === evidenceSize())
localStorage.removeItem(storageKey);
else
localStorage.setItem(storageKey, JSON.stringify(coverageSnapshot()));
} catch (e) {
}
}
function handOverBrowser() {
try {
if (typeof runtimeGlobal.__supercovLeaving === "function") {
runtimeGlobal.__supercovLeaving(compactSnapshotText(coverageSnapshot()));
handedOverSize = evidenceSize();
}
} catch (e) {
}
}
function persistBrowser() {
if (!isBrowser)
return;
if (persistBrowserListenersInstalled)
return;
persistBrowserListenersInstalled = true;
try {
addEventListener("beforeunload", handOverBrowser);
if (typeof window !== "undefined" && window !== window.top)
addEventListener("pagehide", handOverBrowser);
addEventListener("pagehide", persistBrowserNow);
addEventListener("visibilitychange", () => {
if (typeof document !== "undefined" && document.visibilityState === "hidden")
persistBrowserNow();
});
} catch (e) {
}
}
function attemptKey(scope) {
return `${scope.runId}\0${scope.workerId}\0${scope.attemptId}`;
}
const NARROW_DECISION = 6;
const NARROW_VECTORS = [2, 6, 18, 54, 162, 486, 1458];
const DECISION_KEYS = 2916;
function newLog(runId, scope, location, journal) {
return startTables({
runId,
scope,
location,
journal,
contextsByPhase: /* @__PURE__ */ new Map(),
contextsByRequest: journal && scope === void 0 ? /* @__PURE__ */ new WeakMap() : void 0,
notes: "",
serial: 0,
modules: void 0,
probes: void 0,
contexts: void 0,
marks: void 0,
ids: void 0,
time: 0,
context: void 0,
phaseAt: 0
});
}
function startTables(log) {
log.serial = state.logSerial += 1;
log.modules = [];
log.probes = [];
log.contexts = [];
log.marks = [];
log.ids = [];
log.time = 0;
log.context = void 0;
return log;
}
function tablesOf(log) {
return { modules: Array.from(new Set(log.modules)), probes: log.probes, contexts: log.contexts, marks: log.marks, ids: log.ids };
}
function recordedIn(log, context) {
const seen = /* @__PURE__ */ new Set();
const end = log.context === context ? log.ids.length : context.end;
for (let position = context.start; position < end; position += 1) {
const id = log.ids[position];
builtinSetAdd.call(seen, id % 4 === 3 ? log.probes[(id - 3) / 4] : id);
}
return seen;
}
function closeLog() {
state.open.epoch = Number.NaN;
state.open.lane = Number.NaN;
}
function openLog(open, epoch) {
open.lane = Number.NaN;
open.epoch = epoch;
open.given = runtimeGlobal.__SUPERCOV_PHASE_ID__;
open.active = runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__;
const carried = carriedRequestContext();
const phaseId = currentPhaseId(carried) || void 0;
const scope = carried ? carried.scope : open.active;
const log = open.log = state.snapshot !== void 0 ? state.snapshot : scope ? attemptLog(scope) : backgroundLog(process.env["SUPERCOV_RUN_ID"]);
if (log === void 0)
return;
let contexts = log.contextsByPhase;
let request;
if (log.contextsByRequest !== void 0) {
const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
if (stored && stored.request && !answered(stored)) {
request = stored.request;
contexts = builtinWeakMapGet.call(log.contextsByRequest, stored);
if (contexts === void 0) {
contexts = /* @__PURE__ */ new Map();
builtinWeakMapSet.call(log.contextsByRequest, stored, contexts);
}
}
}
let context = builtinMapGet.call(contexts, phaseId);
if (context === void 0) {
const described = {};
if (phaseId !== void 0)
described.phaseId = phaseId;
if (request !== void 0)
described.request = request;
const once = phaseId !== void 0 || scope === void 0 || log === state.snapshot || String(scope.workerId).startsWith("node:test-");
context = { described, log: 0, index: 0, start: 0, end: 0, once, seen: void 0 };
if (context.once && log.journal)
context.seen = /* @__PURE__ */ new Set();
builtinMapSet.call(contexts, phaseId, context);
} else if (context.once && context.seen === void 0) {
context.seen = recordedIn(log, context);
}
open.context = context;
open.seen = context.seen;
}
function attemptLog(scope) {
if (!scope.runId)
return void 0;
const buffered = builtinMapGet.call(state.buffers, cachedAttemptKey(scope));
if (buffered !== void 0)
return buffered;
const location = scopedEvidenceLocation(scope);
let log = builtinMapGet.call(state.journals, location.path);
if (log === void 0) {
log = newLog(scope.runId, scope, location, true);
builtinMapSet.call(state.journals, location.path, log);
runtimeGlobal.__SUPERCOV_HANDED_ON__ = true;
}
return log;
}
function backgroundLog(runId) {
if (!runId)
return void 0;
let log = builtinMapGet.call(state.backgrounds, runId);
if (log === void 0) {
log = newLog(runId, void 0, void 0, true);
builtinMapSet.call(state.backgrounds, runId, log);
}
return log;
}
function record(epoch, module, number, known) {
const open = state.open;
if (open.epoch !== epoch || open.given !== runtimeGlobal.__SUPERCOV_PHASE_ID__ || open.active !== runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__)
openLog(open, epoch);
const log = open.log, seen = open.seen;
if (log === void 0)
return;
const name = known === void 0 ? number : known.probe;
if (seen !== void 0 && builtinSetHas.call(seen, name))
return;
const now = Date.now();
if (now !== log.time || open.context !== log.context)
markLog(log, open.context, now);
const listed = known === void 0 ? module : known;
if (listed.log !== log.serial) {
listed.log = log.serial;
if (known === void 0) {
log.modules[log.modules.length] = module.row;
} else {
known.index = log.probes.length;
log.probes[known.index] = known.probe;
}
}
log.ids[log.ids.length] = known === void 0 ? number : 4 * known.index + 3;
if (seen !== void 0) {
builtinSetAdd.call(seen, name);
} else if (!log.journal && now > log.phaseAt) {
open.lane = epoch;
open.serial = log.serial;
open.ids = log.ids;
}
}
function markLog(log, context, now) {
if (log.journal) {
if (state.serverTransportFailure)
throw state.serverTransportFailure;
if (log.ids.length >= 2048)
flushJournals();
if (log.ids.length === 0)
awaitFlush(log);
}
const time = Number.isSafeInteger(Math.trunc(now)) ? Math.trunc(now) : log.time;
const position = log.ids.length;
if (context !== log.context) {
if (log.context !== void 0)
log.context.end = position;
if (context.log !== log.serial) {
context.log = log.serial;
context.index = log.contexts.length;
context.start = position;
log.contexts[context.index] = context.described;
}
} else if (time === log.time) {
return;
}
log.marks[log.marks.length] = [position, context.index, time - log.time];
log.time = time;
log.context = context;
}
function describedProbe(probes, key) {
let known = builtinMapGet.call(probes, key);
if (known === void 0) {
known = { epoch: 0, probe: void 0, log: 0, index: 0 };
builtinMapSet.call(probes, key, known);
}
return known;
}
function mapIn(maps, key) {
let map = builtinMapGet.call(maps, key);
if (map === void 0) {
map = /* @__PURE__ */ new Map();
builtinMapSet.call(maps, key, map);
}
return map;
}
function noteServedAttempt(scope) {
if (!state.servedAttempts)
state.servedAttempts = /* @__PURE__ */ new Set();
const key = attemptKey(scope);
if (state.servedAttempts.has(key))
return;
state.servedAttempts.add(key);
const log = backgroundLog(scope.runId);
if (log === void 0 || state.serverTransportFailure)
return;
log.notes += stringify({ type: "served", id: scope.attemptId, timestampMs: Date.now() }) + "\n";
awaitFlush(log);
}
function nextUnscopedRequest() {
state.unscopedRequests = (state.unscopedRequests || 0) + 1;
return state.unscopedRequests;
}
function beginBufferedServerEvidence(scope) {
if (isBrowser)
return;
holdSignals();
switchWasmOwner(scope);
const key = attemptKey(scope);
if (state.buffers.has(key))
return;
state.buffers.set(key, newLog(scope.runId, scope, scopedEvidenceLocation(scope), false));
closeLog();
}
function attemptsKnownElsewhere() {
return runtimeGlobal.__SUPERCOV_HANDED_ON__ || process.env["SUPERCOV_EXECUTION_LOG_SHARD"] !== void 0;
}
function flushBufferedServerEvidence(scope, inline = false) {
if (isBrowser)
return void 0;
switchWasmOwner(void 0);
const key = attemptKey(scope);
const log = state.buffers.get(key);
if (log === void 0)
return void 0;
state.buffers.delete(key);
closeLog();
if (log.ids.length === 0)
return void 0;
const { path } = log.location;
if (inline && !state.journals.has(path) && !(attemptsKnownElsewhere() && getFs().existsSync(path)))
return { log: tablesOf(log) };
flushJournals();
writeLog(log);
return void 0;
}
function enableRuntimeSnapshotEvidence() {
state.snapshot = newLog(void 0, void 0, void 0, false);
closeLog();
renewEpochs();
state.probeV2Clock.e = Number.NaN;
}
function runtimeSnapshot() {
const snapshot = { log: tablesOf(state.snapshot) };
if (state.comparisons.size)
snapshot.comparisons = comparisonSnapshot();
return snapshot;
}
function flushAllBufferedServerEvidence() {
for (const log of Array.from(state.buffers.values()))
flushBufferedServerEvidence(log.scope);
}
function flushBufferedBackgroundEvidence(runId) {
return state.backgroundWriters.get(runId);
}
function writeExclusiveBackgroundRecord(fs, runId, writer, initialSequence, payload) {
let sequence = initialSequence;
for (let attempt = 0; attempt < 1e4; attempt += 1) {
const candidate = backgroundEvidencePath(runId, `${writer}-${sequence++}`);
try {
fs.writeFileSync(candidate, payload, { flag: "wx" });
return sequence;
} catch (error) {
if (error.code === "EEXIST")
continue;
throw error;
}
}
throw Object.assign(new Error("Could not allocate a collision-free Supercov background evidence record"), { code: "SUPERCOV_BACKGROUND_COLLISION_LIMIT" });
}
var systemRandom = Math.random;
function backgroundWriterToken(clone) {
if (!clone && !process.env["SUPERCOV_EXECUTION_LOG_SHARD"])
return Math.floor(systemRandom() * 4294967296).toString(16);
try {
const crypto = nodeModule("node:crypto");
if (crypto)
return crypto.randomBytes(4).toString("hex");
} catch (e) {
}
return Math.floor(Math.random() * 4294967295).toString(16);
}
function writeLog(log) {
const fs = getFs();
const text = log.notes + (log.ids.length === 0 ? "" : stringify({ log: tablesOf(log) }) + "\n");
log.notes = "";
startTables(log);
try {
if (log.scope === void 0)
writeBackgroundLines(fs, log.runId, text);
else
appendAttemptLines(fs, log, text);
} catch (cause) {
const failure = serverTransportError(log.runId, cause);
if (log.journal)
state.serverTransportFailure = failure;
throw failure;
}
}
function makeEvidenceDirectory(fs, directory) {
const first = fs.mkdirSync(directory, { recursive: true });
markContainerWriting(fs);
if (!first || typeof process === "undefined" || !process.env || process.env.SUPERCOV_CONTAINER !== "1")
return;
let current = first;
const opened = [current];
for (const part of directory.slice(first.length).split(/[\\/]/).filter(Boolean)) {
current = `${current}/${part}`;
opened.push(current);
}
for (const made of opened) {
try {
fs.chmodSync(made, 0o777);
} catch (e) {
}
}
}
function markContainerWriting(fs) {
const mark = typeof process !== "undefined" && process.env ? process.env.SUPERCOV_CONTAINER_MARK : void 0;
if (!mark || state.containerMarked)
return;
state.containerMarked = true;
try {
fs.mkdirSync(mark.slice(0, mark.lastIndexOf("/")), { recursive: true });
fs.writeFileSync(mark, "", { mode: 0o666 });
fs.chmodSync(mark, 0o666);
} catch (e) {
}
}
function writeBackgroundLines(fs, runId, payload) {
var _a8;
const directory = backgroundEvidenceDirectory(runId);
if (!state.createdEvidenceDirectories.has(directory)) {
makeEvidenceDirectory(fs, directory);
state.createdEvidenceDirectories.add(directory);
}
let path = state.backgroundWriters.get(runId);
let clone = false;
if (path) {
let currentSize = -1;
try {
currentSize = fs.statSync(path).size;
} catch (e) {
}
if (currentSize !== (state.backgroundShardSizes.has(path) ? state.backgroundShardSizes.get(path) : -1)) {
closeBackgroundShard(fs, path);
path = void 0;
clone = true;
}
}
if (!path) {
const shard = (_a8 = process.env["SUPERCOV_EXECUTION_LOG_SHARD"]) != null ? _a8 : "process";
const writer = `${shard}-${process.pid}-${backgroundWriterToken(clone)}`;
payload = stringify({ type: "values" }) + "\n" + payload;
const nextSequence = writeExclusiveBackgroundRecord(fs, runId, writer, state.backgroundSequence, payload);
state.backgroundSequence = nextSequence;
path = backgroundEvidencePath(runId, `${writer}-${nextSequence - 1}`);
state.backgroundWriters.set(runId, path);
state.backgroundShardSizes.set(path, capturedBuffer.byteLength(payload));
return;
}
let descriptor = state.backgroundDescriptors.get(path);
if (descriptor === void 0) {
descriptor = fs.openSync(path, "a");
state.backgroundDescriptors.set(path, descriptor);
}
const bytes = capturedBuffer.from(payload);
writeAllSync(fs, descriptor, bytes);
state.backgroundShardSizes.set(path, (state.backgroundShardSizes.get(path) || 0) + bytes.length);
}
function closeBackgroundShard(fs, path) {
const descriptor = state.backgroundDescriptors.get(path);
if (descriptor === void 0)
return;
state.backgroundDescriptors.delete(path);
try {
fs.closeSync(descriptor);
} catch (e) {
}
}
var _a7;
function flushOnTermination(flush) {
var _a9;
if (typeof process === "undefined")
return;
const flushers = (_a9 = runtimeGlobal.__SUPERCOV_TERMINATION_FLUSHERS__) != null ? _a9 : /* @__PURE__ */ new Set();
runtimeGlobal.__SUPERCOV_TERMINATION_FLUSHERS__ = flushers;
flushers.add(flush);
if (runtimeGlobal.__SUPERCOV_TERMINATION_INSTALLED__)
return;
runtimeGlobal.__SUPERCOV_TERMINATION_INSTALLED__ = true;
try {
const ending = process[Symbol.for("supercov.ending")];
if (ending)
ending.noteListeners();
process.on("exit", function supercovDrains(code) {
drainBeforeEnd();
if (ending)
ending.leaveAtOnce(code);
});
} catch (e) {
}
beforeCall("execve", drainBeforeEnd);
beforeCall("abort", drainBeforeEnd);
beforeCall("kill", (pid, signal) => {
if (signal === 0 || pid > 0 && Number(pid) !== process.pid)
return;
drainBeforeEnd();
const watch = signalWatch();
if (watch) {
ENDING_SIGNALS.forEach((name) => watch.stop(name));
watch.held = false;
}
});
}
function drainBeforeEnd() {
var _a9;
for (const flush of (_a9 = runtimeGlobal.__SUPERCOV_TERMINATION_FLUSHERS__) != null ? _a9 : []) {
try {
flush();
} catch (e) {
}
}
}
function beforeCall(name, before) {
try {
const original = process[name];
if (typeof original === "function")
process[name] = { [name]() {
before.apply(void 0, arguments);
return original.apply(this, arguments);
} }[name];
} catch (e) {
}
}
var ENDING_SIGNALS = ["SIGTERM", "SIGINT", "SIGHUP", "SIGBREAK"];
function signalWatch() {
if (runtimeGlobal.__SUPERCOV_SIGNAL_WATCH__ !== void 0)
return runtimeGlobal.__SUPERCOV_SIGNAL_WATCH__;
let watch = null;
try {
const real = nodeModule("node:process");
const start = real.listeners("newListener").find((listener) => listener.name === "startListeningIfSignal");
const stop = real.listeners("removeListener").find((listener) => listener.name === "stopListeningIfSignal");
if (start && stop) {
watch = { real, start, stop, kill: real.kill, held: false };
real.on("removeListener", (name) => {
if (ENDING_SIGNALS.indexOf(name) >= 0)
watch.held = false;
});
}
} catch (e) {
}
return runtimeGlobal.__SUPERCOV_SIGNAL_WATCH__ = watch;
}
function holdSignals() {
const watch = signalWatch();
if (watch === null || watch.held)
return;
watch.held = true;
const { real, start } = watch;
const own = Object.getOwnPropertyDescriptor(real, "emit");
try {
real.emit = endBySignal;
runOutside(() => ENDING_SIGNALS.forEach((name) => start(name)));
} catch (e) {
} finally {
if (own)
Object.defineProperty(real, "emit", own);
else
delete real.emit;
}
}
function endBySignal(signal) {
const { real, kill } = signalWatch();
if (real.listenerCount(signal) > 0)
return real.emit.apply(real, arguments);
kill.call(real, real.pid, signal);
}
var WASM_REGION_PREFIX = "__supercov_region_";
function wasmRegionsWanted() {
if (runtimeGlobal.__SUPERCOV_WASM_REGIONS__ === true)
return true;
return typeof process !== "undefined" && process.env != null && process.env.SUPERCOV_WASM_REGIONS === "1";
}
function wasmStrongRoots() {
if (Array.isArray(runtimeGlobal.__SUPERCOV_WASM_STRONG__))
return runtimeGlobal.__SUPERCOV_WASM_STRONG__;
const named = typeof process !== "undefined" && process.env != null ? process.env.SUPERCOV_WASM_STRONG : void 0;
if (typeof named !== "string" || named === "")
return void 0;
if (parsedWasmRoots === void 0 || parsedWasmRoots[0] !== named)
parsedWasmRoots = [named, JSON.parse(named)];
return parsedWasmRoots[1];
}
var parsedWasmRoots;
function installWasmRegistry() {
if (runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ || typeof WebAssembly === "undefined" || !(wasmRegionsWanted() || wasmStrongRoots()))
return;
runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ = true;
if (!runtimeGlobal.__supercovWasm)
runtimeGlobal.__supercovWasm = [];
registerWasmRealm(runtimeGlobal);
}
function registerWasmRealm(realm) {
if (!runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ || !realm || !realm.WebAssembly)
return;
if (!runtimeGlobal.__supercovWasmRealms)
runtimeGlobal.__supercovWasmRealms = new WeakSet();
const wasm = realm.WebAssembly;
if (runtimeGlobal.__supercovWasmRealms.has(wasm))
return;
runtimeGlobal.__supercovWasmRealms.add(wasm);
const instances = runtimeGlobal.__supercovWasm;
const Instance = wasm.Instance;
function Recorded(module, imports) {
const instance = new Instance(module, imports);
holdSignals();
instances.push(instance);
activateWasm(instance);
return instance;
}
Recorded.prototype = Instance.prototype;
try {
wasm.Instance = Recorded;
} catch (e) {
}
["instantiate", "instantiateStreaming"].forEach(function(name) {
const original = wasm[name];
if (typeof original !== "function")
return;
try {
wasm[name] = function() {
return original.apply(wasm, arguments).then(function(result) {
const instance = result instanceof Instance ? result : result.instance;
holdSignals();
instances.push(instance);
activateWasm(instance);
return result;
});
};
} catch (e) {
}
});
}
function activateWasm(instance) {
const roots = wasmStrongRoots();
const exports = instance && instance.exports;
if (!roots || !exports || !exports.memory)
return;
const strong = strongState();
let file = "";
let index = BigInt.asUintN(64, BigInt(-1));
for (const root of roots) {
if (typeof strong.file === "string" && strong.index >= 0 && strong.file.startsWith(root)) {
file = strong.file.slice(root.length);
index = BigInt(strong.index);
break;
}
}
const bytes = new TextEncoder().encode(file);
for (const name of Object.keys(exports)) {
if (name.indexOf("__supercov_strong_activate_") !== 0)
continue;
const buffer = exports["__supercov_strong_buffer_" + name.slice("__supercov_strong_activate_".length)];
if (typeof buffer !== "function" || bytes.length > 4096)
continue;
try {
new Uint8Array(exports.memory.buffer, Number(buffer()), bytes.length).set(bytes);
exports[name](bytes.length, index);
} catch (e) {
}
}
}
function activateWasmInstances() {
const instances = runtimeGlobal.__supercovWasm;
if (!instances || !wasmStrongRoots())
return;
for (const instance of instances)
activateWasm(instance);
}
installWasmRegistry();
function wasmBase64(bytes) {
if (typeof Buffer !== "undefined")
return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
let text = "";
for (let index = 0; index < bytes.length; index += 32768)
text += String.fromCharCode.apply(null, bytes.subarray(index, Math.min(bytes.length, index + 32768)));
return btoa(text);
}
function takeWasmRegions() {
const out = [];
const instances = runtimeGlobal.__supercovWasm;
if (!instances)
return out;
if (!runtimeGlobal.__supercovWasmTaken)
runtimeGlobal.__supercovWasmTaken = new WeakSet();
const seen = runtimeGlobal.__supercovWasmTaken;
for (const instance of instances) {
const exports = instance && instance.exports;
if (!exports || !exports.memory)
continue;
for (const name of Object.keys(exports)) {
if (name.indexOf(WASM_REGION_PREFIX) !== 0)
continue;
try {
const crate = name.slice(WASM_REGION_PREFIX.length);
const packed = BigInt.asUintN(64, BigInt(exports[name]()));
const at = Number(packed >> BigInt(32));
const length = Number(packed & BigInt(4294967295));
if (!length)
continue;
const view = new DataView(exports.memory.buffer, at, length);
const first = !seen.has(exports);
if (!first && view.getUint32(40, true) === 0 && view.getUint32(44, true) === 0)
continue;
seen.add(exports);
const bytes = new Uint8Array(exports.memory.buffer, at, length);
const bodyAt = view.getUint32(32, true);
const segments = [[0, wasmBase64(bytes.subarray(0, bodyAt))]];
for (let page = 0; bodyAt + page * 4096 < length; page++) {
if (bytes[128 + (page >> 3)] & 1 << (page & 7)) {
const from = bodyAt + page * 4096;
segments.push([from, wasmBase64(bytes.subarray(from, Math.min(length, from + 4096)))]);
}
}
out.push([crate, length, segments]);
const clear = exports["__supercov_clear_" + crate];
if (typeof clear === "function")
clear();
} catch (e) {
}
}
}
return out;
}
function appendWasmRecord(attemptId, regions) {
if (isBrowser || !regions || regions.length === 0)
return;
const fs = getFs();
if (!fs)
return;
try {
const directory = configuredServerEvidenceRoot() + "/wasm";
makeEvidenceDirectory(fs, directory);
if (!state.wasmFile)
state.wasmFile = directory + "/" + process.pid + "-" + Math.random().toString(36).slice(2) + ".jsonl";
fs.appendFileSync(state.wasmFile, JSON.stringify({ owner: attemptId || null, regions }) + "\n");
} catch (e) {
}
}
function switchWasmOwner(scope) {
if (!runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ || isBrowser)
return;
const owner = state.wasmOwner || null;
state.wasmOwner = scope && scope.attemptId ? scope.attemptId : null;
appendWasmRecord(owner, takeWasmRegions());
}
if (!isBrowser) {
const flushers = (_a7 = runtimeGlobal.__SUPERCOV_BUFFER_FLUSHERS__) != null ? _a7 : /* @__PURE__ */ new Set();
runtimeGlobal.__SUPERCOV_BUFFER_FLUSHERS__ = flushers;
flushers.add(flushAllBufferedServerEvidence);
flushers.add(function() {
switchWasmOwner(void 0);
});
if (!runtimeGlobal.__SUPERCOV_BUFFER_EXIT_INSTALLED__) {
flushOnTermination(() => {
var _a8;
for (const flush of (_a8 = runtimeGlobal.__SUPERCOV_BUFFER_FLUSHERS__) != null ? _a8 : [])
flush();
});
runtimeGlobal.__SUPERCOV_BUFFER_EXIT_INSTALLED__ = true;
}
}
function serverTransportError(runId, cause) {
const detail = cause instanceof Error ? cause.message : String(cause);
const failure = new Error(`Supercov could not persist coverage evidence for run ${runId}: ${detail}`);
failure.code = "SUPERCOV_EVIDENCE_TRANSPORT_FAILED";
failure.cause = cause;
return failure;
}
if (!isBrowser && typeof process !== "undefined" && typeof process.send === "function") {
process.send = new Proxy(process.send, {
apply(send, receiver, args) {
flushJournals();
return Reflect.apply(send, receiver, args);
}
});
}
function flushJournals() {
for (const log of state.pendingLogs) {
state.pendingLogs.delete(log);
writeLog(log);
}
}
var ATTEMPT_DESCRIPTORS_KEPT = 32;
function appendAttemptLines(fs, log, text) {
const { directory, path } = log.location;
if (!state.createdEvidenceDirectories.has(directory)) {
makeEvidenceDirectory(fs, directory);
state.createdEvidenceDirectories.add(directory);
}
const descriptors = state.attemptDescriptors || (state.attemptDescriptors = /* @__PURE__ */ new Map());
let descriptor = descriptors.get(path);
if (descriptor !== void 0) {
if (descriptorLinked(fs, descriptor)) {
try {
writeAllSync(fs, descriptor, capturedBuffer.from(text));
return;
} catch (e) {
}
}
closeAttemptDescriptor(fs, path);
}
descriptor = fs.openSync(path, "a");
if (descriptors.size >= ATTEMPT_DESCRIPTORS_KEPT)
closeAttemptDescriptor(fs, descriptors.keys().next().value);
descriptors.set(path, descriptor);
try {
const headed = state.headedAttempts || (state.headedAttempts = /* @__PURE__ */ new Set());
const header = headed.has(path) && fs.fstatSync(descriptor).size !== 0 ? "" : stringify({ type: "values", scope: log.scope }) + "\n";
headed.add(path);
writeAllSync(fs, descriptor, capturedBuffer.from(header + text));
} finally {
if (process.platform === "win32")
closeAttemptDescriptor(fs, path);
}
}
function descriptorLinked(fs, descriptor) {
try {
return fs.fstatSync(descriptor).nlink > 0;
} catch (e) {
return false;
}
}
function closeAttemptDescriptor(fs, path) {
const descriptor = state.attemptDescriptors.get(path);
state.attemptDescriptors.delete(path);
try {
fs.closeSync(descriptor);
} catch (e) {
}
}
function writeAllSync(fs, descriptor, bytes) {
for (let written = 0; written < bytes.length; )
written += fs.writeSync(descriptor, bytes, written, bytes.length - written);
}
function awaitFlush(log) {
state.pendingLogs.add(log);
scheduleServerFlush();
}
function scheduleServerFlush() {
if (!state.serverExitHookInstalled && typeof process !== "undefined") {
state.serverExitHookInstalled = true;
try {
flushOnTermination(flushJournals);
} catch (e) {
}
}
if (!state.serverFlushScheduled) {
state.serverFlushScheduled = true;
holdSignals();
queueMicrotask(() => {
state.serverFlushScheduled = false;
flushJournals();
});
}
}
var attemptKeys = /* @__PURE__ */ new WeakMap();
function cachedAttemptKey(scope) {
let key = attemptKeys.get(scope);
if (key === void 0) {
key = attemptKey(scope);
attemptKeys.set(scope, key);
}
return key;
}
var decodedEnvironmentCarrier = { env: void 0, context: void 0 };
function environmentRequestContext() {
if (isBrowser || typeof process === "undefined")
return void 0;
const env = process.env;
if (env === decodedEnvironmentCarrier.env)
return decodedEnvironmentCarrier.context;
const carrier = decodeCoverageCarrier(env[COVERAGE_CARRIER_ENV]);
const context = carrier ? contextOf(carrier) : void 0;
decodedEnvironmentCarrier = { env, context };
return context;
}
function carriedRequestContext() {
const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
if (stored !== void 0) {
if ((stored.scope || stored.phaseId) && !answered(stored))
return stored;
return void 0;
}
const environment = environmentRequestContext();
if ((environment == null ? void 0 : environment.scope) || (environment == null ? void 0 : environment.phaseId))
return environment;
}
function currentRequestContext() {
const carried = carriedRequestContext();
if (carried)
return carried;
return runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ ? { scope: runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ } : {};
}
function activateCoverageScope(scope) {
switchWasmOwner(scope);
if (scope)
runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ = scope;
else
runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ = void 0;
renewEpochs();
state.probeV2Clock.e = Number.NaN;
}
function coverageCarrier() {
const context = currentRequestContext();
return { version: 1, ...contextOf(context) };
}
function withCoverageCarrier(carrier, callback) {
const decoded = typeof carrier === "string" ? decodeCoverageCarrier(carrier) : carrier;
if (!serverPhaseStorage || !decoded)
return callback();
const context = contextOf(decoded);
return serverPhaseStorage.run(context, withProbeV2Context, context, callback);
}
function assertionPhaseState(scope) {
const key = attemptKey(scope);
const existing = state.assertionPhases.get(key);
if (existing) {
if (existing.phaseIds == null)
existing.phaseIds = new Set(existing.phases.filter(phase => phase.kind === "assertion").map(phase => phase.id));
return existing;
}
const created = { counter: 0, phases: [], phaseIds: new Set() };
state.assertionPhases.set(key, created);
return created;
}
function openAssertionPhase(attempt, scope, operation, source) {
const phase = {
id: `${scope.attemptId}:assertion:${++attempt.counter}`,
kind: "assertion",
operation,
...(source ? { source } : {}),
startedAtMs: Date.now()
};
attempt.phases.push(phase);
attempt.phaseIds.add(phase.id);
const open = state.open;
open.lane = Number.NaN;
const log = state.snapshot !== void 0 ? state.snapshot : open.log !== void 0 && open.log.scope === scope ? open.log : builtinMapGet.call(state.buffers, cachedAttemptKey(scope));
if (log !== void 0)
log.phaseAt = phase.startedAtMs;
return phase;
}
function finishAssertionPhase(phase, error) {
phase.endedAtMs = Date.now();
phase.status = error === void 0 ? "passed" : "failed";
if (error !== void 0)
phase.error = error instanceof Error ? error.message : String(error);
}
const INSTRUMENTATION_FRAME = /[\\/]\.supercov[\\/](?:node_modules[\\/])?(?:playwright|nodeTest|vitest|own|runtime|launchSupervisor|nodeAssert|nodeAssertStrict|nodeAssertAdapter|register|processStart|moduleHooks)\.[cm]?js(?::|\))/u;
const NODE_FRAME = /^\s*at .*\(?node:internal\//u;
const CARRIER_FRAME = /^\s*at AsyncLocalStorage\.run \(node:internal\//u;
const OWN_ROOM = 24;
function withStackRoom(callback) {
const limit = Error.stackTraceLimit;
if (typeof limit !== "number" || !Number.isFinite(limit) || limit <= 0)
return callback();
Error.stackTraceLimit = limit + OWN_ROOM;
try {
return callback();
} finally {
if (Error.stackTraceLimit === limit + OWN_ROOM)
Error.stackTraceLimit = limit;
}
}
function withinStackLimit(lines) {
const limit = Error.stackTraceLimit;
if (typeof limit !== "number" || !Number.isFinite(limit) || limit < 0)
return lines;
let frames = 0;
return lines.filter((line) => !/^\s*at /.test(line) || ++frames <= limit);
}
function cleanInstrumentationStack(error, lexical = false) {
if (!error || typeof error !== "object" || typeof error.stack !== "string")
return error;
const lines = error.stack.split("\n");
const hidden = lines.map((line, index) => index > 0 && INSTRUMENTATION_FRAME.test(line));
if (!hidden.includes(true))
return error;
const frame = /^(\s*at (?:async )?)(?:(.*?) \()?(.*?:\d+:\d+)\)?$/;
const file = (location) => location.replace(/:\d+:\d+$/, "");
let merged;
let at = -1;
for (let start = 2; lexical && !merged && start < lines.length; start += 1) {
if (!hidden[start] || hidden[start - 1])
continue;
let last = start;
for (let index = start; index < lines.length && (hidden[index] || NODE_FRAME.test(lines[index])); index += 1) {
if (hidden[index])
last = index;
}
const added = frame.exec(lines[start - 1]);
const written = last + 1 < lines.length ? frame.exec(lines[last + 1]) : null;
if (added && written && file(added[3]) === file(written[3])) {
const named = added[2] !== void 0 && added[2] !== "<anonymous>";
at = start - 1;
merged = {
last: last + 1,
text: named || written[2] === void 0 ? lines[at] : `${written[1]}${written[2]} (${added[3]})`
};
}
start = last;
}
const visible = lines.flatMap((line, index) => {
if (merged && index === at)
return [merged.text];
if (merged && index > at && index <= merged.last)
return [];
if (CARRIER_FRAME.test(line) && (hidden[index - 1] || hidden[index + 1]))
return [];
return hidden[index] ? [] : [line];
});
try {
error.stack = withinStackLimit(visible).join("\n");
} catch (e) {
}
return error;
}
function withNodeAssertionPhase(operation, source, callback) {
var _a8;
const lexical = typeof source === "string";
const context = currentRequestContext();
const scope = context.scope;
if (!scope) {
const unscoped = runtimeGlobal.__SUPERCOV_UNSCOPED_ASSERTION__;
if (typeof unscoped === "function")
unscoped();
try {
return withStackRoom(callback);
} catch (error) {
throw cleanInstrumentationStack(error, lexical);
}
}
const nested = context.phaseId && assertionPhaseState(scope).phaseIds.has(context.phaseId);
if (nested && typeof source !== "string")
return callback();
if (typeof source === "function")
source = source();
const bridged = (_a8 = runtimeGlobal.__SUPERCOV_ASSERTION_PHASE_BRIDGE__) == null ? void 0 : _a8.call(runtimeGlobal, operation, source, callback);
if (bridged == null ? void 0 : bridged.handled)
return bridged.value;
const attempt = assertionPhaseState(scope);
const phase = openAssertionPhase(attempt, scope, operation, source);
const phaseObserver = runtimeGlobal.__SUPERCOV_ASSERTION_PHASE_STARTED__;
if (phaseObserver) phaseObserver(scope, phase);
try {
const result = withStackRoom(() => withCoverageCarrier({ version: 1, scope, phaseId: phase.id }, callback));
if (result && typeof result.then === "function")
return Promise.resolve(result).then((value) => {
finishAssertionPhase(phase);
return value;
}, (error) => {
finishAssertionPhase(phase, error);
throw cleanInstrumentationStack(error, lexical);
});
finishAssertionPhase(phase);
return result;
} catch (error) {
finishAssertionPhase(phase, error);
throw cleanInstrumentationStack(error, lexical);
}
}
function bindNodeAssertionPhase(operation, source, target, property = null) {
const callback = property === null ? target : target[property];
const receiver = property === null ? undefined : target;
return (...args) => withNodeAssertionPhase(operation, source, () => Reflect.apply(callback, receiver, args));
}
function enterCoverageCarrier(carrier) {
if (!serverPhaseStorage)
return () => {
};
const keeps = keepsEpoch();
const clock = state.probeV2Clock;
const previousStore = serverPhaseStorage.getStore();
const previousEpoch = clock.e;
const generation = state.probeV2EpochGeneration;
const context = contextOf(carrier);
serverPhaseStorage.enterWith(context);
if (keeps)
activateProbeV2Context(context);
return () => {
serverPhaseStorage.enterWith(previousStore);
if (keeps)
clock.e = generation === state.probeV2EpochGeneration ? previousEpoch : Number.NaN;
};
}
var inertAssertionPhase = { close: (value) => value, fail: (error) => error };
function openNodeAssertionPhase(operation, source) {
var _a8;
const context = currentRequestContext();
const scope = context.scope;
if (!scope)
return inertAssertionPhase;
const nested = context.phaseId && assertionPhaseState(scope).phaseIds.has(context.phaseId);
if (nested && typeof source !== "string")
return inertAssertionPhase;
if (typeof source === "function")
source = source();
let carrier;
let finish;
let release;
const bridged = (_a8 = runtimeGlobal.__SUPERCOV_ASSERTION_PHASE_OPENER__) == null ? void 0 : _a8.call(runtimeGlobal, operation, source);
if (bridged) {
({ carrier, finish, release } = bridged);
} else {
const attempt = assertionPhaseState(scope);
const phase = openAssertionPhase(attempt, scope, operation, source);
const phaseObserver = runtimeGlobal.__SUPERCOV_ASSERTION_PHASE_STARTED__;
if (phaseObserver) phaseObserver(scope, phase);
carrier = { version: 1, scope, phaseId: phase.id };
finish = (error) => finishAssertionPhase(phase, error);
}
const restore = enterCoverageCarrier(carrier);
let open = true;
const settle = () => {
if (!open)
return false;
open = false;
restore();
release == null ? void 0 : release();
return true;
};
return {
close(value) {
if (!settle())
return value;
if (value && typeof value.then === "function")
return Promise.resolve(value).then((resolved) => {
finish();
return resolved;
}, (error) => {
finish(error);
throw cleanInstrumentationStack(error);
});
finish();
return value;
},
fail(error) {
if (settle())
finish(error);
return cleanInstrumentationStack(error);
}
};
}
function takeNodeAssertionPhases(scope) {
var _a8, _b;
const key = attemptKey(scope);
const phases = (_b = (_a8 = state.assertionPhases.get(key)) == null ? void 0 : _a8.phases) != null ? _b : [];
state.assertionPhases.delete(key);
return phases;
}
function bindCoverageContext(callback, carrier = coverageCarrier()) {
return function boundCoverageContext(...args) {
return withCoverageCarrier(carrier, () => Reflect.apply(callback, this, args));
};
}
function coverageContextHeaders() {
const context = currentRequestContext();
if (!context.scope)
return {};
runtimeGlobal.__SUPERCOV_HANDED_ON__ = true;
return {
[COVERAGE_SCOPE_HEADER]: encodeCoverageScope(context.scope),
...(context.phaseId ? { [COVERAGE_PHASE_HEADER]: context.phaseId } : {})
};
}
function coverageContextEnvironment() {
const carrier = coverageCarrier();
if (carrier.scope)
runtimeGlobal.__SUPERCOV_HANDED_ON__ = true;
return { [COVERAGE_CARRIER_ENV]: encodeCoverageCarrier(carrier) };
}
function installServerFetchPropagation() {
if (isBrowser || runtimeGlobal.__SUPERCOV_FETCH_PATCHED__ || typeof globalThis.fetch !== "function")
return;
const originalFetch = globalThis.fetch.bind(globalThis);
globalThis.fetch = ((input, init) => {
var _a8;
const coverage = coverageContextHeaders();
if (Object.keys(coverage).length === 0)
return originalFetch(input, init);
const headers = new Headers((_a8 = init == null ? void 0 : init.headers) != null ? _a8 : input instanceof Request ? input.headers : void 0);
for (const [name, value] of Object.entries(coverage))
headers.set(name, value);
return originalFetch(input, { ...init, headers });
});
runtimeGlobal.__SUPERCOV_FETCH_PATCHED__ = true;
}
installServerFetchPropagation();
const promisifyCustom = Symbol.for("nodejs.util.promisify.custom");
function keepPromisifiedShape(original, wrapper) {
if (typeof original[promisifyCustom] !== "function")
return wrapper;
Object.defineProperty(wrapper, promisifyCustom, {
configurable: true,
value: (...args) => {
let settle, reject;
const promise = new Promise((ok, fail) => {
settle = ok;
reject = fail;
});
promise.child = wrapper(...args, (error, stdout, stderr) => {
if (error !== null) {
error.stdout = stdout;
error.stderr = stderr;
reject(error);
} else
settle({ stdout, stderr });
});
return promise;
}
});
return wrapper;
}
function installServerChildPropagation() {
if (isBrowser || runtimeGlobal.__SUPERCOV_CHILD_PATCHED__ || typeof process === "undefined")
return;
const onBuiltin = process[Symbol.for("supercov.onBuiltin")];
if (onBuiltin)
onBuiltin("child_process", propagateToChildren);
else {
const child = nodeModule("node:child_process");
if (!child)
return;
propagateToChildren(child);
nodeModule("node:module").syncBuiltinESMExports();
}
runtimeGlobal.__SUPERCOV_CHILD_PATCHED__ = true;
}
function propagateToChildren(child) {
const optionIndex = (method, args) => {
if (method === "spawn" || method === "spawnSync" || method === "fork" || method === "execFile" || method === "execFileSync")
return Array.isArray(args[1]) || args[1] == null && args.length > 2 ? 2 : 1;
return 1;
};
for (const method of [
"exec",
"execFile",
"execFileSync",
"execSync",
"fork",
"spawn",
"spawnSync"
]) {
const original = child[method];
if (typeof original !== "function")
continue;
child[method] = keepPromisifiedShape(original, function(...args) {
var _a9;
const index = optionIndex(method, args);
const existing = args[index] && typeof args[index] === "object" ? args[index] : {};
const options = {
...existing,
env: { ...((_a9 = existing.env) != null ? _a9 : process.env), ...coverageContextEnvironment() }
};
const scoped = [...args];
if (typeof scoped[index] === "function")
scoped.splice(index, 0, options);
else
scoped[index] = options;
return Reflect.apply(original, child, scoped);
});
}
}
installServerChildPropagation();
function phaseBelongsToAttempt(phaseId, attemptId) {
return typeof phaseId === "string" && typeof attemptId === "string" && attemptId.length > 0 && phaseId.startsWith(`${attemptId}:`);
}
function currentPhaseId(context) {
if (runtimeGlobal.__SUPERCOV_PHASE_ID__)
return runtimeGlobal.__SUPERCOV_PHASE_ID__;
if (!isBrowser) {
if (!context)
return void 0;
const active = runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__;
if (context.phaseId && active && !phaseBelongsToAttempt(context.phaseId, active.attemptId))
return void 0;
return context.phaseId;
}
try {
const local = localStorage.getItem(phaseStorageKey);
const attemptId = runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__ != null ? runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__ : testId;
if (local && phaseBelongsToAttempt(local, attemptId))
return local;
return void 0;
} catch (e) {
return void 0;
}
}
function requestHeaders(value) {
if (!value || typeof value !== "object")
return void 0;
const directHeaders = value.headers;
const request = directHeaders && typeof directHeaders === "object" ? value : value.request;
if (!request || typeof request !== "object")
return void 0;
const headers = request.headers;
if (!headers || typeof headers !== "object")
return void 0;
const get = headers.get;
if (typeof get === "function")
return {
get(name) {
return Reflect.apply(get, headers, [name]);
}
};
const values = headers;
return Object.keys(values).length > 0 ? {
get(name) {
var _a8;
return (_a8 = values[name]) != null ? _a8 : values[name.toLowerCase()];
}
} : void 0;
}
function requestCoverageContext(value) {
var _a8, _b;
const headers = requestHeaders(value);
if (!headers)
return void 0;
const rawCookie = headers.get("cookie");
const cookies = /* @__PURE__ */ new Map();
if (typeof rawCookie === "string") {
for (const part of rawCookie.split(";")) {
const separator = part.indexOf("=");
if (separator < 0)
continue;
const name = part.slice(0, separator).trim();
const encoded = part.slice(separator + 1).trim();
try {
cookies.set(name, decodeURIComponent(encoded));
} catch (e) {
}
}
}
const encodedScope = (_a8 = headers.get(COVERAGE_SCOPE_HEADER)) != null ? _a8 : cookies.has(COVERAGE_SCOPE_COOKIE) ? cookies.get(COVERAGE_SCOPE_COOKIE) : cookies.get(COVERAGE_SCOPE_SITE_COOKIE);
const rawPhaseId = (_b = headers.get(COVERAGE_PHASE_HEADER)) != null ? _b : cookies.has(COVERAGE_PHASE_COOKIE) ? cookies.get(COVERAGE_PHASE_COOKIE) : cookies.get(COVERAGE_PHASE_SITE_COOKIE);
const scope = decodeCoverageScope(typeof encodedScope === "string" ? encodedScope : void 0);
const phaseId = typeof rawPhaseId === "string" && rawPhaseId.length > 0 && (!scope || phaseBelongsToAttempt(rawPhaseId, scope.attemptId)) ? rawPhaseId : void 0;
return contextOf({ scope, phaseId });
}
if (runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__ == null)
runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__ = new Map();
const emitterContextMaps = runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__;
const emitterCoverageContexts = emitterContextMaps.get(runtimeInstance) || new WeakMap();
emitterContextMaps.set(runtimeInstance, emitterCoverageContexts);
function carryContext(emitter, context) {
const { patchEmit } = emitterCoverageContexts;
if (patchEmit) patchEmit();
emitterCoverageContexts.set(emitter, context);
}
if (runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__ == null)
runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__ = new Set();
const patchedEmitterInstances = runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__;
var supportNoted = { served: new Set(), modules: new Set(), lastUnscoped: 0 };
function noteSupport(scope) {
const file = typeof process !== "undefined" && process.env ? process.env.__SUPERCOV_SUPPORT_FILE : void 0;
if (!file)
return;
const fs = getFs();
if (!fs)
return;
const lines = [];
if (scope) {
if (!supportNoted.served.has(scope.testId)) {
supportNoted.served.add(scope.testId);
lines.push({ served: scope.testId });
}
} else {
const now = Date.now();
if (now - supportNoted.lastUnscoped >= 5) {
supportNoted.lastUnscoped = now;
lines.push({ unscoped: now });
}
}
try {
const moduleBuiltin = nodeModule("node:module");
const cache = moduleBuiltin && moduleBuiltin._cache;
const root = process.env.SUPERCOV_PROJECT_ROOT;
const loads = runtimeGlobal.__SUPERCOV_MODULE_LOADS__;
const unchanged = typeof loads === "number" && loads === supportNoted.loads;
supportNoted.loads = loads;
if (cache && root && !unchanged) {
for (const name of Object.keys(cache)) {
if (supportNoted.modules.has(name))
continue;
supportNoted.modules.add(name);
const inside = name.indexOf(root) === 0 ? name.slice(root.length).replace(/^[\\/]/, "") : "";
if (inside === "" || /^\.supercov[\\/]/.test(inside) || /(?:^|[\\/])node_modules[\\/]/.test(inside))
continue;
lines.push({ loaded: name });
}
}
} catch (e) {
}
if (lines.length === 0)
return;
try {
fs.appendFileSync(file, lines.map((line) => JSON.stringify(line)).join("\n") + "\n");
} catch (e) {
}
}
function installNodeRequestPropagation() {
if (isBrowser || patchedEmitterInstances.has(runtimeInstance) || typeof process === "undefined") return;
const events = nodeModule("node:events");
const EventEmitter = events && events.EventEmitter;
let Server, SecureServer;
const isServer = (emitter) => {
if (!Server) {
const module = nodeModule("node:http");
Server = module && module.Server;
}
if (Server && emitter instanceof Server) return true;
if (!SecureServer) {
const module = nodeModule("node:https");
SecureServer = module && module.Server;
}
return SecureServer && emitter instanceof SecureServer;
};
if (!EventEmitter) return;
const requestContexts = new WeakMap();
const owningRequest = (server, request, response) => {
if (requestContexts.has(request))
return requestContexts.get(request);
let context = emitterCoverageContexts.get(server);
const incoming = requestCoverageContext(request);
noteSupport(incoming && incoming.scope);
if (incoming) context = incoming.scope ? incoming : context != null ? context : currentRequestContext();
if (incoming && incoming.scope)
noteServedAttempt(incoming.scope);
if (incoming && serverPhaseStorage && !(context && (context.scope || context.phaseId)))
context = { request: nextUnscopedRequest() };
if (incoming && context && request && typeof request === "object" && response && typeof response.once === "function")
context = { ...context, [REQUEST_LIFETIME]: requestLifetime(request, response) };
if (incoming && context) {
for (const emitter of [request, response]) {
if (emitter && typeof emitter === "object" && typeof emitter.emit === "function")
carryContext(emitter, context);
}
}
if (request && typeof request === "object")
requestContexts.set(request, incoming ? context : void 0);
return incoming ? context : void 0;
};
try {
const channels = nodeModule("node:diagnostics_channel");
if (channels && typeof channels.subscribe === "function")
channels.subscribe("http.server.request.start", (message) => {
if (message && message.request)
owningRequest(message.server, message.request, message.response);
});
} catch {}
let patched = false;
const patchEmit = emitterCoverageContexts.patchEmit = () => {
if (patched) return;
patched = true;
const original = EventEmitter.prototype.emit;
EventEmitter.prototype.emit = function(event) {
let context = emitterCoverageContexts.get(this);
if ((event === "request" || event === "upgrade") && isServer(this)) {
const owner = owningRequest(this, arguments[1], arguments[2]);
if (owner) context = owner;
}
try {
if (!context || !serverPhaseStorage || serverPhaseStorage.getStore() === context)
return Reflect.apply(original, this, arguments);
return serverPhaseStorage.run(context, withProbeV2Context, context, () => Reflect.apply(original, this, arguments));
} finally {
if (event === "close") emitterCoverageContexts.delete(this);
}
};
};
const onBuiltin = nodeModule("node:module").registerHooks && process[Symbol.for("supercov.onBuiltin")];
if (onBuiltin) {
for (const name of ["http", "https", "_http_server"])
onBuiltin(name, patchEmit);
} else {
patchEmit();
}
patchedEmitterInstances.add(runtimeInstance);
}
installNodeRequestPropagation();
function servedRequestContext(context) {
return context !== void 0 && context[REQUEST_LIFETIME] !== void 0 ? context : void 0;
}
function withRequestPhase(handler, event) {
if (!serverPhaseStorage)
return handler;
const registeredContext = servedRequestContext(serverPhaseStorage.getStore()) ? {} : currentRequestContext();
return function coverageRequestPhase(...args) {
var _a8, _b;
const requestContext = args.map((argument) => requestCoverageContext(argument)).find((context2) => context2 !== void 0);
const inheritedContext = requestContext && requestContext.scope ? {} : registeredContext.scope ? registeredContext : requestContext === void 0 ? currentRequestContext() : {};
const context = contextOf({
scope: (_a8 = requestContext == null ? void 0 : requestContext.scope) != null ? _a8 : inheritedContext.scope,
phaseId: (_b = requestContext == null ? void 0 : requestContext.phaseId) != null ? _b : inheritedContext.phaseId
});
if (requestContext !== void 0 && !context.scope)
context.request = nextUnscopedRequest();
let lifetime = requestContext !== void 0 ? args.map((argument) => argument && typeof argument === "object" ? argument[REQUEST_LIFETIME] : void 0).find((found) => found !== void 0) : void 0;
const served = servedRequestContext(serverPhaseStorage.getStore());
if (lifetime === void 0 && requestContext !== void 0 && served !== void 0 && (context.scope ? served.scope !== void 0 && served.scope.attemptId === context.scope.attemptId : served.scope === void 0))
lifetime = served[REQUEST_LIFETIME];
if (lifetime !== void 0)
context[REQUEST_LIFETIME] = lifetime;
const invoke = () => {
if (event === "connection" && context.scope && args[0] &&
typeof args[0] === "object" && typeof args[0].emit === "function")
carryContext(args[0], context);
return Reflect.apply(handler, this, args);
};
return requestContext !== void 0 || context.scope || context.phaseId ? serverPhaseStorage.run(context, withProbeV2Context, context, invoke) : invoke();
};
}
function eventSeen(seen, type, id, vector, phaseId, decisionKey) {
const phase = phaseId != null ? phaseId : "unscoped";
let keys = builtinMapGet.call(seen, phase);
if (keys === void 0) {
keys = /* @__PURE__ */ new Set();
builtinMapSet.call(seen, phase, keys);
}
const key = type === "hit" ? id : `${type}\0${type === "decision" ? `${id}:${decisionKey === void 0 ? vectorKey(vector) : decisionKey}` : id}`;
if (builtinSetHas.call(keys, key))
return true;
builtinSetAdd.call(keys, key);
return false;
}
function phaseEventKey(phaseId) {
return phaseId ? phaseId : void 0;
}
function recordEvent(into, type, id, vector, timestampMs, phaseId, environment, decisionKey) {
if (eventSeen(into.eventKeys, type, id, vector, phaseEventKey(phaseId), decisionKey))
return false;
appendEvent(into.eventLog, type, id, vector, timestampMs, phaseId, environment);
return true;
}
function appendEvent(log, type, id, vector, timestampMs, phaseId, environment) {
log.type[log.type.length] = type;
log.id[log.id.length] = id;
log.vector[log.vector.length] = vector;
log.timestampMs[log.timestampMs.length] = timestampMs;
log.phaseId[log.phaseId.length] = phaseId;
log.environment[log.environment.length] = environment;
}
function recordBrowserEvent(type, id, vector, timestampMs, phaseId, environment, decisionKey) {
if (!recordEvent(state, type, id, vector, timestampMs, phaseId, environment, decisionKey))
return false;
workerEvidenceChanged();
return true;
}
function coverageHit(id) {
const point = isBrowser ? pointSlot(state, id) : describedProbe(state.pointsById, id);
if (point.epoch === state.probeV2Clock.e)
return;
const epoch = contextEpoch();
if (isBrowser)
return recordPoint(point, epoch);
if (point.epoch === epoch)
return;
point.epoch = epoch;
if (point.probe === void 0)
point.probe = { type: "hit", id };
record(epoch, void 0, 0, point);
}
function recordPoint(slot, epoch) {
if (slot.epoch === epoch)
return;
slot.epoch = epoch;
includePoint(state, slot);
if (recordBrowserEvent("hit", slot.id, void 0, Date.now(), currentPhaseId(void 0), "browser"))
persistBrowser();
}
function hitEvent(id, timestampMs, phaseId, environment) {
return phaseId ? { type: "hit", id, timestampMs, phaseId, environment } : { type: "hit", id, timestampMs, environment };
}
function decisionEvent(id, vector, timestampMs, phaseId, environment) {
return phaseId ? { type: "decision", id, vector, timestampMs, phaseId, environment } : { type: "decision", id, vector, timestampMs, environment };
}
function firstPlaces(count, repeated) {
const firsts = new Uint32Array(count);
for (let index = 0; repeated && index + 1 < repeated.length; index += 2) {
const first = repeated[index + 1];
firsts[repeated[index]] = first + 1;
firsts[first] = first + 1;
}
return firsts;
}
function firstPlace(firsts, place) {
return firsts[place] === 0 ? place : firsts[place] - 1;
}
function sameWidths(known, widths) {
let place = 0;
while (place < widths.length && known[place] === widths[place])
place += 1;
return place === widths.length;
}
function moduleOf(definition) {
const { key, points, decisionWidths: widths } = definition;
const known = builtinMapGet.call(state.modules, key);
if (known !== void 0 && sameWidths(known.widths, widths))
return known;
const decisionFirsts = firstPlaces(widths.length, definition.decisionAliases);
const vectorStarts = new Int32Array(widths.length);
let vectors = 0;
for (let place = 0; place < widths.length; place += 1) {
const first = firstPlace(decisionFirsts, place);
if (widths[place] > NARROW_DECISION) {
vectorStarts[place] = -1;
} else if (first !== place && widths[first] === widths[place]) {
vectorStarts[place] = vectorStarts[first];
} else {
vectorStarts[place] = vectors;
vectors += NARROW_VECTORS[widths[place]];
}
}
const hitEpochs = new Uint32Array(points);
const vectorEpochs = new Uint32Array(vectors);
const clock = state.probeV2Clock;
const module = {
key,
points,
widths,
point: state.nextPoint,
decision: state.nextDecision,
row: [key, state.nextPoint, points, state.nextDecision, widths.length],
log: 0,
pointFirsts: firstPlaces(points, definition.pointAliases),
decisionFirsts,
selection: definition.selectionPoints ? definition.selectionPoints[0] : 0,
selections: definition.selectionPoints ? 4 * definition.selectionPoints[1] : 0,
hitEpochs,
pointEpochs: new Uint32Array(points),
vectorStarts,
vectorEpochs,
pointSlots: [],
decisionNames: [],
wideVectors: [],
hit(index) {
if (hitEpochs[index] !== clock.e)
recordHitApart(module, index);
},
end(decision, encoded, outcome) {
const start = vectorStarts[decision];
if (encoded !== 0 && !(start >= 0 && vectorEpochs[start + encoded * 2 + (outcome ? 1 : 0)] === clock.e))
recordVectorApart(module, decision, encoded, outcome);
}
};
state.nextPoint += points;
state.nextDecision += widths.length;
builtinMapSet.call(state.modules, key, module);
return module;
}
function modulePointSlot(module, index) {
return module.pointSlots[index] || (module.pointSlots[index] = pointSlot(state, `~p${module.key}.${firstPlace(module.pointFirsts, index)}`));
}
function moduleDecisionName(module, decision) {
return module.decisionNames[decision] || (module.decisionNames[decision] = `~d${module.key}.${firstPlace(module.decisionFirsts, decision)}`);
}
function moduleVectors(module, decision) {
return module.wideVectors[decision] || (module.wideVectors[decision] = mapIn(state.vectors, `${moduleDecisionName(module, decision)}\0${module.widths[decision]}`));
}
function registerProbeV2(definition) {
var _a8, _b;
const module = moduleOf(definition);
const file = {
module,
clock: state.probeV2Clock,
hitEpochs: module.hitEpochs,
hit: module.hit,
end: module.end,
pendingDefaults: new Uint32Array(definition.defaultCount || 0),
selectionTrees: definition.selectionTrees,
none: optionalCallEmptySpread
};
try {
markModuleLoading(file);
} catch {
}
file.loaded = () => {
try {
valueReadState().loading.delete(file);
} catch {
}
};
if (isBrowser)
activateProbeV2Key(`browser\0${(_a8 = runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _a8 : testId}\0${(_b = runtimeGlobal.__SUPERCOV_PHASE_ID__) != null ? _b : "unscoped"}`);
return file;
}
function coverageHitV2(file, index) {
if (file.hitEpochs[index] !== file.clock.e)
recordHit(file.module, index);
}
var recordHitApart = typeof Proxy === "function" ? new Proxy(recordHit, {}) : recordHit;
function recordHit(module, index) {
const open = state.open;
if (open.lane === state.probeV2Clock.e && open.serial === module.log && module.pointFirsts[index] === 0) {
const ids = open.ids, point = module.point + index, selection = index - module.selection;
module.hitEpochs[index] = open.lane;
ids[ids.length] = 4 * point;
if (selection >= 0 && selection < module.selections)
ids[ids.length] = 4 * (4 * point + (selection & 3)) + 1;
return;
}
const epoch = contextEpoch();
const hitEpochs = module.hitEpochs;
if (hitEpochs[index] === epoch || hitEpochs[index] === void 0)
return;
hitEpochs[index] = epoch;
const selection = index - module.selection;
const selected = selection >= 0 && selection < module.selections;
if (isBrowser) {
const slot = modulePointSlot(module, index);
recordPoint(slot, epoch);
if (selected)
recordLogicalOutcome(slot.id, selection & 3);
return;
}
const first = firstPlace(module.pointFirsts, index);
const point = module.point + first;
if (module.pointEpochs[first] !== epoch) {
module.pointEpochs[first] = epoch;
record(epoch, module, 4 * point);
}
if (selected)
record(epoch, module, 4 * (4 * point + (selection & 3)) + 1);
}
function decodeProbeV2Vector(conditionCount, encoded, outcome) {
if (!Number.isSafeInteger(conditionCount) || conditionCount < 0 || conditionCount > 32 || !Number.isSafeInteger(encoded) || encoded < 0)
return void 0;
const values = [];
let remaining = encoded;
for (let index = 0; index < conditionCount; index += 1) {
const digit = remaining % 3;
values[index] = digit === 0 ? null : digit === 2;
remaining = Math.floor(remaining / 3);
}
return remaining === 0 ? { values, outcome } : void 0;
}
function mcdcEndV2(file, decision, encoded, value) {
file.end(decision, encoded, value);
return value;
}
var recordVectorApart = typeof Proxy === "function" ? new Proxy(recordVector, {}) : recordVector;
function recordVector(module, decision, encoded, value) {
const open = state.open;
const width = module.widths[decision];
const outcome = Boolean(value);
const vector = encoded * 2 + (outcome ? 1 : 0);
const narrow = width <= NARROW_DECISION;
if (narrow && open.lane === state.probeV2Clock.e && open.serial === module.log && encoded >>> 0 === encoded && vector < NARROW_VECTORS[width]) {
const ids = open.ids, first = module.decisionFirsts[decision];
module.vectorEpochs[module.vectorStarts[decision] + vector] = open.lane;
ids[ids.length] = 4 * (DECISION_KEYS * (module.decision + (first === 0 ? decision : first - 1)) + NARROW_VECTORS[width] + vector) + 2;
return;
}
if (width === void 0 || !Number.isSafeInteger(encoded) || encoded < 0)
return;
if (narrow && vector >= NARROW_VECTORS[width])
return;
const epoch = contextEpoch();
let known;
if (narrow) {
const place = module.vectorStarts[decision] + vector;
if (module.vectorEpochs[place] === epoch)
return;
module.vectorEpochs[place] = epoch;
} else {
known = describedProbe(moduleVectors(module, decision), vector);
if (known.epoch === epoch)
return;
known.epoch = epoch;
}
if (isBrowser) {
const observed = decodeProbeV2Vector(width, encoded, outcome);
if (observed)
recordDecision(moduleDecisionName(module, decision), observed);
} else if (narrow) {
record(epoch, module, 4 * (DECISION_KEYS * (module.decision + firstPlace(module.decisionFirsts, decision)) + NARROW_VECTORS[width] + vector) + 2);
} else {
if (known.probe === void 0) {
const observed = decodeProbeV2Vector(width, encoded, outcome);
if (!observed)
return;
known.probe = { type: "decision", id: moduleDecisionName(module, decision), vector: observed };
}
record(epoch, void 0, 0, known);
}
}
function applyInferredName(value, inferredName) {
if (inferredName && typeof value === "function" && value.name === "") {
Object.defineProperty(value, "name", {
__proto__: null,
value: inferredName,
configurable: true
});
}
return value;
}
var hostNamesParenthesizedAssignments = (() => {
let candidate;
candidate = function() {
};
return candidate.name === "candidate";
})();
function parenthesizedAssignmentValue(value, inferredName) {
return hostNamesParenthesizedAssignments ? applyInferredName(value, inferredName) : value;
}
var selectionOutcomeKeys = ["SF", "ST", "RF", "RT"];
function recordLogicalOutcome(point, outcome) {
const vectors = mapIn(state.logicals, point);
const key = selectionOutcomeKeys[outcome];
if (!builtinMapHas.call(vectors, key)) {
builtinMapSet.call(vectors, key, { right: outcome >= 2, truthy: (outcome & 1) === 1 });
workerEvidenceChanged();
}
}
function compareRelation(left, right) {
const lt = typeof left, rt = typeof right;
if (lt === "number" && rt === "number" || lt === "string" && rt === "string" || lt === "bigint" && rt === "bigint") {
if (left < right) return "lt";
if (left > right) return "gt";
return left === right ? "eq" : "unordered";
}
if (left instanceof Date && right instanceof Date) {
const a = Date.prototype.getTime.call(left), b = Date.prototype.getTime.call(right);
return a < b ? "lt" : a > b ? "gt" : a === b ? "eq" : "unordered";
}
if ((lt === "number" || lt === "bigint") && (rt === "number" || rt === "bigint")) {
if (left < right) return "lt";
if (left > right) return "gt";
return left == right ? "eq" : "unordered";
}
return "other";
}
function compareV2(site, left, right, op) {
const result = op === 4 ? left : op === 0 ? left < right : op === 1 ? left <= right : op === 2 ? left > right : left >= right;
try {
recordProbeOutcome(site, op === 4 ? result ? "true" : "false" : compareRelation(left, right));
} catch {
}
return result;
}
function recordProbeOutcome(site, outcome) {
if (isBrowser || state.snapshot !== void 0) {
let outcomes = state.comparisons.get(site);
if (outcomes === void 0) {
outcomes = /* @__PURE__ */ new Set();
state.comparisons.set(site, outcomes);
}
if (outcomes.has(outcome))
return;
outcomes.add(outcome);
workerEvidenceChanged();
return;
}
const known = describedProbe(mapIn(state.outcomes, site), outcome);
if (known.epoch === state.probeV2Clock.e)
return;
const epoch = contextEpoch();
if (known.epoch === epoch)
return;
known.epoch = epoch;
if (known.probe === void 0)
known.probe = { type: "comparison", id: site, outcome };
record(epoch, void 0, 0, known);
}
function probePrimitive(value) {
return value === null || typeof value !== "object" && typeof value !== "function" && typeof value !== "symbol";
}
const probeArithmeticSwap = [1, 0, 3, 2, 2, 6, 5, 8, 7];
function probeArithmetic(left, right, op) {
switch (op) {
case 0: return left + right;
case 1: return left - right;
case 2: return left * right;
case 3: return left / right;
case 4: return left % right;
case 5: return left << right;
case 6: return left >> right;
case 7: return left & right;
default: return left | right;
}
}
function probeCounterpart(result, left, right, op) {
if (!probePrimitive(left) || !probePrimitive(right)) return "unknown";
if ((op === 0 || op === 1) && (typeof left === "string" || typeof right === "string")) return "differs";
let other;
try {
other = probeArithmetic(left, right, probeArithmeticSwap[op]);
} catch {
return "differs";
}
return Object.is(result, other) ? "same" : "differs";
}
function arithV2(site, left, right, op) {
const result = probeArithmetic(left, right, op);
try {
recordProbeOutcome(site, probeCounterpart(result, left, right, op));
} catch {
}
return result;
}
function assignV2(site, current, value, op) {
try {
let result;
let outcome;
try {
result = probeArithmetic(current, value, op);
outcome = probeCounterpart(result, current, value, op);
} catch {
outcome = "unknown";
}
recordProbeOutcome(site, outcome);
} catch {
}
return value;
}
function valueV2(site, value) {
try {
recordProbeOutcome(site, value === void 0 ? "undefined" : "defined");
} catch {
}
return value;
}
const valueReadStateKey = Symbol.for("supercov.valueReads");
const capturedQueueMicrotask = typeof queueMicrotask === "function" ? queueMicrotask : void 0;
function valueReadState() {
let reads = globalThis[valueReadStateKey];
if (reads === void 0) {
reads = { loading: /* @__PURE__ */ new Set(), resetQueued: false, targets: /* @__PURE__ */ new WeakMap(), cloneWrapped: false };
try {
Object.defineProperty(globalThis, valueReadStateKey, { __proto__: null, value: reads, configurable: true });
} catch {
return reads;
}
}
return reads;
}
function markModuleLoading(file) {
const reads = valueReadState();
reads.loading.add(file);
if (reads.resetQueued)
return;
reads.resetQueued = true;
const reset = () => {
reads.loading.clear();
reads.resetQueued = false;
};
if (capturedQueueMicrotask !== void 0)
capturedQueueMicrotask(reset);
else
Promise.resolve().then(reset);
}
function resumeV2(file, value) {
try {
markModuleLoading(file);
} catch {
}
return value;
}
function trackV2(file, base, keys, value) {
if (value === null || typeof value !== "object" && typeof value !== "function")
return value;
let reads;
try {
reads = valueReadState();
wrapStructuredClone(reads);
} catch {
return value;
}
const places = /* @__PURE__ */ new Map();
for (let place = 0; place < keys.length; place += 1)
places.set(keys[place], place);
const note = (key) => {
try {
const place = typeof key === "string" ? places.get(key) : void 0;
const loading = reads.loading.size > 0 ? 1 : 0;
file.hit(base + loading);
if (place !== void 0)
file.hit(base + 2 + 2 * place + loading);
} catch {
}
};
const proxy = new Proxy(value, {
__proto__: null,
get(target, key, receiver) {
note(key);
return Reflect.get(target, key, receiver);
},
has(target, key) {
note(key);
return Reflect.has(target, key);
},
getOwnPropertyDescriptor(target, key) {
note(key);
return Reflect.getOwnPropertyDescriptor(target, key);
},
ownKeys(target) {
note(void 0);
return Reflect.ownKeys(target);
},
set(target, key, assigned, receiver) {
note(key);
return Reflect.set(target, key, assigned, receiver === proxy ? target : receiver);
},
defineProperty(target, key, descriptor) {
note(key);
return Reflect.defineProperty(target, key, descriptor);
},
deleteProperty(target, key) {
note(key);
return Reflect.deleteProperty(target, key);
}
});
reads.targets.set(proxy, value);
return proxy;
}
function wrapStructuredClone(reads) {
if (reads.cloneWrapped)
return;
reads.cloneWrapped = true;
const native = globalThis.structuredClone;
if (typeof native !== "function")
return;
const cloning = function structuredClone(value, options) {
try {
return arguments.length > 1 ? native(value, options) : native(value);
} catch (error) {
const copies = /* @__PURE__ */ new Map();
let held = false;
const copy = (inner) => {
if (inner === null || typeof inner !== "object")
return inner;
if (copies.has(inner))
return copies.get(inner);
const tracked = reads.targets.has(inner);
held || (held = tracked);
if (!tracked && !Array.isArray(inner) && Object.getPrototypeOf(inner) !== Object.prototype && !(inner instanceof Map) && !(inner instanceof Set))
return inner;
if (inner instanceof Map) {
const made2 = /* @__PURE__ */ new Map();
copies.set(inner, made2);
for (const [key, entry] of inner)
made2.set(copy(key), copy(entry));
return made2;
}
if (inner instanceof Set) {
const made2 = /* @__PURE__ */ new Set();
copies.set(inner, made2);
for (const entry of inner)
made2.add(copy(entry));
return made2;
}
const made = Array.isArray(inner) ? new Array(inner.length) : {};
copies.set(inner, made);
for (const key of Object.keys(inner))
made[key] = copy(inner[key]);
return made;
};
const unwrapped = copy(value);
if (!held)
throw error;
return arguments.length > 1 ? native(unwrapped, options) : native(unwrapped);
}
};
try {
Object.defineProperty(globalThis, "structuredClone", { __proto__: null, value: cloning, writable: true, configurable: true, enumerable: false });
} catch {
}
}
class MutantTimeoutError extends Error {
constructor(file, index, hits) {
super(`Supercov: mutant ${index} of ${file} was evaluated more than ${hits - 1} times`);
this.name = "MutantTimeoutError";
this.code = "SUPERCOV_MUTANT_TIMEOUT";
this.file = file;
this.index = index;
}
}
const strongStateKey = Symbol.for("supercov.strongMutation");
function environmentHitLimit() {
try {
const given = typeof process !== "undefined" && process.env ? Number(process.env["SUPERCOV_MUTANT_HIT_LIMIT"]) : NaN;
return Number.isSafeInteger(given) && given > 0 ? given : 1e6;
} catch (e) {
return 1e6;
}
}
function strongState() {
let strong = globalThis[strongStateKey];
if (strong === void 0) {
strong = { slots: /* @__PURE__ */ new Map(), file: void 0, index: -1, hits: 0, limit: environmentHitLimit() };
Object.defineProperty(globalThis, strongStateKey, { value: strong, configurable: true });
}
return strong;
}
const parsedMutants = /* @__PURE__ */ new Map();
function parseMutant(text) {
if (typeof text !== "string")
return void 0;
let parsed = parsedMutants.get(text);
if (parsed !== void 0)
return parsed;
if (text === "-") {
parsed = { file: void 0, index: -1, key: text };
} else {
const at = text.lastIndexOf("#");
const index = Number(text.slice(at + 1));
if (at <= 0 || !/^\d+$/.test(text.slice(at + 1)) || !Number.isSafeInteger(index))
return void 0;
parsed = { file: text.slice(0, at), index, key: text };
}
parsedMutants.set(text, parsed);
return parsed;
}
function requestMutant(strong) {
for (const resolve of strong.resolvers) {
const scope = resolve();
if (scope !== void 0)
return parseMutant(scope.mutant);
}
return void 0;
}
function slotIndex(file) {
const strong = strongState();
if (strong.perRequest) {
const mutant = requestMutant(strong);
if (mutant !== void 0)
return mutant.file === file ? mutant.index : -1;
}
return strong.file === file ? strong.index : -1;
}
function requestSlot(slot, file) {
Object.defineProperty(slot, "a", {
configurable: true,
enumerable: true,
get: () => slotIndex(file),
set: () => {
}
});
return slot;
}
function enablePerRequestMutants() {
if (isBrowser)
return;
const strong = strongState();
if (strong.resolvers === void 0)
strong.resolvers = /* @__PURE__ */ new Set();
strong.resolvers.add(requestScopeOfThisRuntime);
if (strong.perRequest)
return;
strong.perRequest = true;
strong.requestHits = /* @__PURE__ */ new Map();
for (const [file, slot] of strong.slots)
requestSlot(slot, file);
}
function requestScopeOfThisRuntime() {
const scope = currentRequestContext().scope;
return scope !== void 0 && scope.mutant !== void 0 ? scope : void 0;
}
function noteMutantTimeout(file, index, attemptId) {
const strong = strongState();
try {
if (typeof strong.onTimeout === "function") {
strong.onTimeout(file, index, attemptId);
return;
}
if (isBrowser || typeof process === "undefined")
return;
const results = process.env["SUPERCOV_STRONG_RESULTS"];
const fs = results ? getFs() : void 0;
if (!fs)
return;
fs.appendFileSync(`${results}.timeouts.jsonl`, JSON.stringify({
mutant: `${file}#${index}`,
attemptId: attemptId != null ? attemptId : null,
pass: process.env["SUPERCOV_STRONG_RESTART"] || "main"
}) + "\n");
} catch (e) {
}
}
function strongHit() {
const strong = strongState();
if (strong.perRequest) {
let attemptId;
for (const resolve of strong.resolvers) {
const scope = resolve();
if (scope !== void 0) {
attemptId = scope.attemptId;
break;
}
}
const mutant = attemptId !== void 0 ? requestMutant(strong) : void 0;
if (mutant !== void 0 && mutant.file !== void 0) {
const key = `${attemptId}\0${mutant.key}`;
const hits = (strong.requestHits.get(key) || 0) + 1;
strong.requestHits.set(key, hits);
if (hits === 1)
noteRequestHit(mutant.key, attemptId);
if (hits > strong.limit) {
noteMutantTimeout(mutant.file, mutant.index, attemptId);
throw new MutantTimeoutError(mutant.file, mutant.index, hits);
}
return;
}
}
if (++strong.hits > strong.limit) {
noteMutantTimeout(strong.file, strong.index);
throw new MutantTimeoutError(strong.file, strong.index, strong.hits);
}
if (strong.hits === 1)
noteEverywhereHit(strong);
}
function noteRequestHit(mutant, attemptId) {
try {
if (isBrowser || typeof process === "undefined" || !process.env)
return;
const results = process.env["SUPERCOV_STRONG_RESULTS"];
const fs = results ? getFs() : void 0;
if (fs)
fs.appendFileSync(`${results}.reached.jsonl`, JSON.stringify({ attemptId, mutant }) + "\n");
} catch (e) {
}
}
function noteEverywhereHit(strong) {
try {
if (isBrowser || typeof process === "undefined" || !process.env)
return;
const env = process.env;
const invocation = env["SUPERCOV_PLAYWRIGHT_INVOCATION"];
const results = env["SUPERCOV_STRONG_RESULTS"];
if (!invocation || !results || env["TEST_WORKER_INDEX"] !== void 0 || String(process.pid) === invocation)
return;
if (env["SUPERCOV_ACTIVE_MUTANT"] !== `${strong.file}#${strong.index}`)
return;
const fs = getFs();
if (fs)
fs.appendFileSync(`${results}.everywhere.jsonl`, JSON.stringify({ pid: process.pid, invocation, mutant: env["SUPERCOV_ACTIVE_MUTANT"] }) + "\n");
} catch (e) {
}
}
function strongSlot(file) {
const strong = strongState();
let slot = strong.slots.get(file);
if (slot === void 0) {
slot = { a: strong.file === file ? strong.index : -1, h: strongHit };
if (strong.perRequest)
requestSlot(slot, file);
strong.slots.set(file, slot);
}
return slot;
}
function setActiveMutant(file, index) {
const strong = strongState();
const previous = strong.slots.get(strong.file);
if (previous !== void 0)
previous.a = -1;
strong.file = file;
strong.index = index;
strong.hits = 0;
const slot = strong.slots.get(file);
if (slot !== void 0)
slot.a = index;
activateWasmInstances();
}
function clearActiveMutant() {
setActiveMutant(void 0, -1);
}
function setMutantHitLimit(limit) {
strongState().limit = limit;
}
function mutantHitCount() {
return strongState().hits;
}
(function activateProcessMutant() {
if (isBrowser || typeof process === "undefined" || !process.env)
return;
try {
const named = parseMutant(process.env["SUPERCOV_ACTIVE_MUTANT"]);
const carried = named === void 0 ? environmentRequestContext() : void 0;
const mutant = named !== void 0 ? named : parseMutant(carried && carried.scope && carried.scope.mutant);
if (mutant !== void 0 && mutant.file !== void 0 && strongState().file !== mutant.file)
setActiveMutant(mutant.file, mutant.index);
} catch (e) {
}
})();
function isMutantTimeout(error) {
return error instanceof MutantTimeoutError || error != null && error.code === "SUPERCOV_MUTANT_TIMEOUT";
}
const probeArray = Array.prototype, probeString = String.prototype, probeDate = Date.prototype;
function builtinsOf(prototype, names) {
const builtins = { __proto__: null };
for (const name of names)
builtins[name] = prototype[name];
return builtins;
}
const probeBuiltins = {
array: builtinsOf(probeArray, ["some", "every", "filter", "reverse", "slice", "sort", "find", "findIndex", "findLast", "findLastIndex"]),
string: builtinsOf(probeString, ["charAt", "endsWith", "startsWith", "substr", "substring", "slice", "toLocaleLowerCase", "toLocaleUpperCase", "toLowerCase", "toUpperCase", "trim", "trimEnd", "trimStart"]),
date: builtinsOf(probeDate, ["setDate", "setTime", "setFullYear", "setMonth", "setHours", "setMinutes", "setSeconds", "setMilliseconds", "setUTCDate", "setUTCFullYear", "setUTCMonth", "setUTCHours", "setUTCMinutes", "setUTCSeconds", "setUTCMilliseconds"]),
min: Math.min,
max: Math.max,
getTime: probeDate.getTime
};
const probeSwaps = {
__proto__: null,
endsWith: "startsWith", startsWith: "endsWith", every: "some", some: "every",
toLocaleLowerCase: "toLocaleUpperCase", toLocaleUpperCase: "toLocaleLowerCase",
toLowerCase: "toUpperCase", toUpperCase: "toLowerCase", trimEnd: "trimStart", trimStart: "trimEnd",
min: "max", max: "min", setDate: "setTime", setTime: "setDate", setFullYear: "setMonth", setMonth: "setFullYear",
setHours: "setMinutes", setMinutes: "setHours", setSeconds: "setMilliseconds", setMilliseconds: "setSeconds",
setUTCDate: "setTime", setUTCFullYear: "setUTCMonth", setUTCMonth: "setUTCFullYear",
setUTCHours: "setUTCMinutes", setUTCMinutes: "setUTCHours", setUTCSeconds: "setUTCMilliseconds",
setUTCMilliseconds: "setUTCSeconds"
};
const probeRemoved = /* @__PURE__ */ new Set(["charAt", "filter", "reverse", "slice", "sort", "substr", "substring", "trim"]);
function probeAllPrimitive(values) {
for (const value of values) if (!probePrimitive(value)) return false;
return true;
}
function probeObservedCallback(callback, arrow, observe) {
return function(value, index) {
const result = Reflect.apply(callback, this, arguments);
try {
observe(result, index);
if (arrow !== void 0) recordProbeOutcome(arrow, result === void 0 ? "undefined" : "defined");
} catch {
}
return result;
};
}
function probeArrayCall(site, receiver, name, arrow, args, pure) {
const builtin = probeBuiltins.array[name];
const length = receiver.length;
if (name === "some" || name === "every" || name === "filter" || name.startsWith("find")) {
if (typeof args[0] !== "function") return Reflect.apply(builtin, receiver, args);
let calls = 0, lastIndex = -1;
const observed = [probeObservedCallback(args[0], arrow, (_, index) => {
calls++;
lastIndex = index;
})];
for (let index = 1; index < args.length; index++) observed.push(args[index]);
const result = Reflect.apply(builtin, receiver, observed);
try {
if (name === "filter") recordProbeOutcome(site, result !== receiver ? "differs" : "unknown");
else if (name === "some" || name === "every") {
const stoppedEarly = name === "some" ? result : !result;
let outcome;
if (calls === 0) outcome = "differs";
else if (!stoppedEarly) outcome = "same";
else if (calls > 1) outcome = "differs";
else if (lastIndex === length - 1) outcome = "same";
else if (typeof pure === "function") {
try {
const other = Reflect.apply(name === "some" ? probeBuiltins.array.every : probeBuiltins.array.some, receiver, [pure]);
outcome = other === result ? "same" : "differs";
} catch {
outcome = "unknown";
}
} else outcome = "unknown";
recordProbeOutcome(site, outcome);
}
} catch {
}
return result;
}
if (name === "sort" || name === "reverse") {
const before = probeBuiltins.array.slice.call(receiver);
const result = Reflect.apply(builtin, receiver, args);
try {
let changed = before.length !== receiver.length;
for (let index = 0; !changed && index < before.length; index++) changed = !Object.is(before[index], receiver[index]);
recordProbeOutcome(site, changed ? "differs" : "same");
} catch {
}
return result;
}
const result = Reflect.apply(builtin, receiver, args);
try {
recordProbeOutcome(site, result !== receiver ? "differs" : "unknown");
} catch {
}
return result;
}
function probeStringCall(site, receiver, name, args) {
const builtin = probeBuiltins.string[name];
const result = Reflect.apply(builtin, receiver, args);
try {
if (probeRemoved.has(name)) recordProbeOutcome(site, Object.is(result, receiver) ? "same" : "differs");
else if (probeSwaps[name] !== void 0) {
if (!probeAllPrimitive(args)) recordProbeOutcome(site, "unknown");
else {
let other, threw = false;
try {
other = Reflect.apply(probeBuiltins.string[probeSwaps[name]], receiver, args);
} catch {
threw = true;
}
recordProbeOutcome(site, threw || !Object.is(result, other) ? "differs" : "same");
}
}
} catch {
}
return result;
}
function probeDateCall(site, receiver, name, args) {
const builtin = probeBuiltins.date[name];
let copy;
try {
copy = probeAllPrimitive(args) ? new Date(probeBuiltins.getTime.call(receiver)) : void 0;
} catch {
}
const result = Reflect.apply(builtin, receiver, args);
try {
if (copy === void 0) recordProbeOutcome(site, "unknown");
else {
let other, threw = false;
try {
other = Reflect.apply(probeBuiltins.date[probeSwaps[name]], copy, args);
} catch {
threw = true;
}
recordProbeOutcome(site, threw || !Object.is(result, other) ? "differs" : "same");
}
} catch {
}
return result;
}
function probeMathCall(site, name, args) {
const result = Reflect.apply(probeBuiltins[name], Math, args);
try {
let numbers = true;
for (const value of args) if (typeof value !== "number") numbers = false;
if (!numbers) recordProbeOutcome(site, "unknown");
else recordProbeOutcome(site, Object.is(result, Reflect.apply(probeBuiltins[probeSwaps[name]], Math, args)) ? "same" : "differs");
} catch {
}
return result;
}
function methodV2(site, receiver, name, arrow, pure) {
try {
let call;
if (Array.isArray(receiver)) {
if (Object.getPrototypeOf(receiver) === probeArray && probeBuiltins.array[name] !== void 0 && receiver[name] === probeBuiltins.array[name])
call = (args) => probeArrayCall(site, receiver, name, arrow, args, pure);
} else if (typeof receiver === "string") {
if (probeBuiltins.string[name] !== void 0 && probeString[name] === probeBuiltins.string[name])
call = (args) => probeStringCall(site, receiver, name, args);
} else if (receiver instanceof Date) {
if (Object.getPrototypeOf(receiver) === probeDate && probeBuiltins.date[name] !== void 0 && receiver[name] === probeBuiltins.date[name])
call = (args) => probeDateCall(site, receiver, name, args);
} else if (receiver === Math) {
if ((name === "min" || name === "max") && Math[name] === probeBuiltins[name])
call = (args) => probeMathCall(site, name, args);
}
if (call !== void 0) return { [name]: (...args) => call(args) };
} catch {
}
return receiver;
}
function renderedValueV2(file, index, value) {
coverageHitV2(file, index);
return value;
}
function selectShortV2(file, first, value, kind) {
if (kind === 0 ? value : kind === 1 ? !value : value !== null && value !== void 0)
coverageHitV2(file, value ? first + 1 : first);
return value;
}
function selectRightV2(file, first, value) {
coverageHitV2(file, value ? first + 3 : first + 2);
return value;
}
function selectPathV2(file, value) {
for (let index = 2; index < arguments.length; index += 1) {
const step = arguments[index];
const code = step & 3;
const first = (step - code) / 4;
if (code === 3)
coverageHitV2(file, value ? first + 3 : first + 2);
else if (code === 0 ? value : code === 1 ? !value : value !== null && value !== void 0)
coverageHitV2(file, value ? first + 1 : first);
else
break;
}
return value;
}
function selectEnd2V2(file, first, value, right) {
coverageHitV2(file, first + (right ? 2 : 0) + (value ? 1 : 0));
return value;
}
function selectEndV2(file, tree, value, leaf) {
const steps = file.selectionTrees[tree][0][leaf];
for (let index = 0; index < steps.length; index += 1) {
const step = steps[index];
const code = step & 3;
const first = (step - code) / 4;
if (code === 3)
coverageHitV2(file, value ? first + 3 : first + 2);
else if (code === 0 ? value : code === 1 ? !value : value !== null && value !== void 0)
coverageHitV2(file, value ? first + 1 : first);
else
break;
}
return value;
}
function selectNextV2(file, tree, from, to) {
const points = file.selectionTrees[tree][1][to][from];
if (points)
for (let index = 0; index < points.length; index += 1)
coverageHitV2(file, points[index]);
}
function selectNamedRightV2(file, first, value, inferredName) {
coverageHitV2(file, value ? first + 3 : first + 2);
return applyInferredName(value, inferredName);
}
function selectAssignEndV2(file, first, value, right) {
if (!right)
coverageHitV2(file, value ? first + 1 : first);
return value;
}
var optionalChainCut = false;
function optionalSelectV2(file, first, value, links, call) {
if (links & 1 && optionalChainCut || links & 4 && call !== 2) {
optionalChainCut = (links & 2) !== 0;
return value;
}
var nullish = value === null || value === void 0;
coverageHitV2(file, nullish ? first : first + 1);
optionalChainCut = nullish && (links & 2) !== 0;
return value;
}
var optionalCallDone = { done: true, value: void 0 };
var optionalCallEmptyIterator = {
next() {
return optionalCallDone;
}
};
var optionalCallEmptySpread = {
[Symbol.iterator]() {
return optionalCallEmptyIterator;
}
};
function optionalCallEndV2(file, first, value, state) {
if (state)
coverageHitV2(file, state === 2 ? first + 1 : first);
return value;
}
function defaultSelectedV2(file, slot, value, inferredName) {
file.pendingDefaults[slot] += 1;
return inferredName ? applyInferredName(value, inferredName) : value;
}
function defaultEnteredV2(file, slot, defaultPoint, providedPoint) {
const pending = file.pendingDefaults;
if (pending[slot] > 0) {
pending[slot] -= 1;
coverageHitV2(file, defaultPoint);
} else {
coverageHitV2(file, providedPoint);
}
}
function mcdcBegin(id, width) {
return {
id,
values: Array.from({ length: width }, () => null)
};
}
function mcdcCondition(frame, index, value) {
frame.values[index] = Boolean(value);
return value;
}
function snapshotVectorKey(vector) {
const values = vector.values;
if (values.length > 30)
return vectorKey(vector);
let encoded = 1;
for (let index = values.length - 1; index >= 0; index -= 1) {
const value = values[index];
encoded = encoded * 3 + (value === null ? 0 : value ? 2 : 1);
}
return encoded * 2 + (vector.outcome ? 1 : 0);
}
function mcdcEnd(frame, value) {
const vector = { values: frame.values, outcome: Boolean(value) };
if (isBrowser) {
recordDecision(frame.id, vector);
return value;
}
const known = describedProbe(mapIn(state.vectors, frame.id), snapshotVectorKey(vector));
const epoch = contextEpoch();
if (known.epoch !== epoch) {
known.epoch = epoch;
if (known.probe === void 0)
known.probe = { type: "decision", id: frame.id, vector };
record(epoch, void 0, 0, known);
}
return value;
}
function recordDecision(id, vector) {
let decision = builtinMapGet.call(state.decisions, id);
if (decision === void 0) {
decision = { id, vectors: /* @__PURE__ */ new Map() };
builtinMapSet.call(state.decisions, id, decision);
}
const key = vectorKey(vector);
builtinMapSet.call(decision.vectors, key, vector);
if (recordBrowserEvent("decision", id, vector, Date.now(), currentPhaseId(void 0), "browser", key))
persistBrowser();
}
const directRuntimeApi = {
__proto__: null,
activateCoverageScope,
beginBufferedServerEvidence,
bindCoverageContext,
coverageCarrier,
coverageContextEnvironment,
coverageContextHeaders,
cleanInstrumentationStack,
withStackRoom,
coverageHit,
coverageHitV2,
coverageSnapshot,
coverageSnapshotColumns,
decodeProbeV2Vector,
defaultEnteredV2,
defaultSelectedV2,
enableRuntimeSnapshotEvidence,
flushBufferedBackgroundEvidence,
flushBufferedServerEvidence,
flushOnTermination,
followNodeTests,
holdSignals,
mcdcBegin,
mcdcCondition,
mcdcEnd,
mcdcEndV2,
optionalCallEndV2,
optionalSelectV2,
renderedValueV2,
parenthesizedAssignmentValue,
phaseBelongsToAttempt,
registerProbeV2,
resetCoverage,
runtimeSnapshot,
selectShortV2,
selectRightV2,
compareV2,
arithV2,
assignV2,
methodV2,
valueV2,
trackV2,
resumeV2,
strongSlot,
setActiveMutant,
clearActiveMutant,
setMutantHitLimit,
mutantHitCount,
isMutantTimeout,
MutantTimeoutError,
selectNamedRightV2,
selectAssignEndV2,
selectPathV2,
selectEnd2V2,
selectEndV2,
selectNextV2,
takeNodeAssertionPhases,
takeWasmRegions,
appendWasmRecord,
registerWasmRealm,
withCoverageCarrier,
withNodeAssertionPhase,
bindNodeAssertionPhase,
openNodeAssertionPhase,
withRequestPhase,
writeExclusiveBackgroundRecord
};
if (globalThis.__SUPERCOV_DIRECT_RUNTIME__ == null)
defineProperty(globalThis, "__SUPERCOV_DIRECT_RUNTIME__", { ...unlisted, value: directRuntimeApi });
if (typeof process !== "undefined" && process.__SUPERCOV_DIRECT_RUNTIME__ == null)
process.__SUPERCOV_DIRECT_RUNTIME__ = directRuntimeApi;
module.exports = directRuntimeApi;
},
"./sourceMaps.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { Buffer } = require("node:buffer");
const Module = require("node:module");
const { isAbsolute, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { inspect } = require("node:util");
const vm = require("node:vm");
const { callSites, compile, files, heldFile, maps, part, pathOf } = require("./processStart.cjs");
const { LINKING } = require("./moduleHooks.cjs");
const [major, minor] = process.versions.node.split(".").map(Number);
const SUPPORT = { nodeModules: false, generatedCode: true };
const setSupport = maps.setSourceMapsSupport ?? Module.setSourceMapsSupport;
function withMaps(work) {
const before = Module.getSourceMapsSupport();
if (before.enabled)
return work();
const { holding } = maps;
setSupport(true, SUPPORT);
try {
return work();
}
finally {
if (maps.holding === holding)
setSupport(false, before);
}
}
function give(url, text) {
const module = new Module(url);
Reflect.apply(compile, module, [text, url, "commonjs"]);
return module;
}
function giveFile(name, file) {
file.given ||= give(name.startsWith("file:") ? name : pathToFileURL(name).href, file.code.replace(/[^\n\u2028\u2029]/g, " ") + file.map);
}
function giveNode(name) {
const file = heldFile(name);
if (file !== undefined)
withMaps(() => giveFile(name, file));
}
function giveAll() {
for (const [name, file] of maps.held)
giveFile(name, file);
}
function release() {
maps.holding = false;
setSupport(true, SUPPORT);
giveAll();
}
function mappedCallSites(getCallSites, args) {
if (maps.holding)
withMaps(giveAll);
const { length } = getCallSites(...args);
const options = typeof args[0] === "object" ? args[0] : args[1];
return getCallSites(Math.min(length + 2, 200), ...(options?.sourceMap === undefined ? [] : [{ sourceMap: options.sourceMap }])).slice(2);
}
const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const DIGITS = new Uint8Array(128);
for (let digit = 0; digit < 64; digit += 1)
DIGITS[BASE64.charCodeAt(digit)] = digit;
const COMMA = 44;
const SEMICOLON = 59;
class LineMap {
#lines = [{ at: 0, source: 0, line: 0, column: 0, isMapped: false }];
#end;
constructor(payload) {
this.payload = payload;
}
findEntry(line, column) {
const lines = this.#lines;
const { mappings, sources } = this.payload;
while (lines.length <= line && this.#end === undefined) {
const end = this.#follow(lines.at(-1), Infinity);
if (end.at < mappings.length)
lines.push({ ...end, at: end.at + 1 });
else
this.#end = end;
}
const found = line < lines.length ? this.#follow(lines[line], column) : this.#end;
return found.isMapped ? { originalSource: sources[found.source], originalLine: found.line, originalColumn: found.column } : {};
}
#follow({ at, source, line, column, isMapped }, until) {
const { mappings } = this.payload;
const { length } = mappings;
const moved = [0, 0, 0, 0, 0];
let own = 0;
while (at < length && mappings.charCodeAt(at) !== SEMICOLON) {
if (mappings.charCodeAt(at) === COMMA) {
at += 1;
continue;
}
let next = at;
let fields = 0;
let unit;
do {
let value = 0;
let shift = 0;
let digit;
do {
digit = DIGITS[mappings.charCodeAt(next)];
next += 1;
value |= (digit & 31) << shift;
shift += 5;
} while (digit & 32);
moved[fields] = value & 1 ? -(value >>> 1) : value >>> 1;
fields += 1;
unit = mappings.charCodeAt(next);
} while (next < length && unit !== COMMA && unit !== SEMICOLON);
if (own + moved[0] > until)
break;
own += moved[0];
at = next;
if (fields > 1) {
source += moved[1];
line += moved[2];
column += moved[3];
}
isMapped = fields > 1 || at === length;
}
return { at, source, line, column, isMapped };
}
}
function ownMap(name, file) {
if (file.sourceMap === undefined && file.given)
file.sourceMap = Module.findSourceMap(name);
if (file.sourceMap === undefined) {
const text = String(file.map);
file.sourceMap = new LineMap(JSON.parse(Buffer.from(text.slice(text.indexOf(",") + 1), "base64").toString("utf8")));
}
return file.sourceMap;
}
function authoredPlace(name, line, column, callsOwn = false) {
const held = heldFile(name);
const map = held === undefined ? Module.findSourceMap(name) : ownMap(name, held);
const entry = map?.findEntry(line - 1, column - 1);
if (entry?.originalSource === undefined || entry.originalLine === undefined)
return undefined;
const { sources, sourcesContent } = map.payload;
const { originalSource } = entry;
const file = held === undefined ? sourcePath(originalSource, name) : heldSource(held, originalSource, name);
const text = sourcesContent?.[sources.indexOf(originalSource)];
let at = entry.originalColumn;
if (callsOwn) {
const written = lineOf(text, entry.originalLine + 1);
if (written?.[at] === "(")
at = /[\w$\u0080-\uffff]+\s*$/.exec(written.slice(0, at))?.index ?? at;
}
return { file, text, line: entry.originalLine + 1, column: at + 1 };
}
function sourcePath(source, name) {
if (isAbsolute(source))
return source;
const { href } = new URL(source, name.startsWith("file:") ? name : pathToFileURL(name).href);
return href.startsWith("file:") ? fileURLToPath(href) : href;
}
function heldSource(held, source, name) {
const paths = held.sources ??= new Map();
if (!paths.has(source))
paths.set(source, sourcePath(source, name));
return paths.get(source);
}
const lineOf = (text, line) => text?.split(/\r?\n/, line)[line - 1];
const OWN_DIRECTORY = __dirname + sep;
let ownName;
function isOwn(name) {
if (typeof name !== "string")
return false;
if (name === ownName)
return true;
if (pathOf(name)?.startsWith(OWN_DIRECTORY) !== true)
return false;
ownName = name;
return true;
}
function stackOf(error, trace) {
const frames = [];
let above;
for (const site of trace) {
const name = site?.getFileName?.();
frames.push(authoredFrame(site, name, above));
above = name;
}
const stack = maps.nodeStack(error, frames);
if (trace[0]?.getFileName?.() === LINKING)
correctImport(error, stack);
return stack;
}
function authoredFrame(site, name, above) {
const origin = typeof name === "string" ? undefined : site?.getEvalOrigin?.();
if (origin !== undefined)
return authoredOrigin(String(site));
const file = heldFile(name);
const [line, column] = file === undefined ? [] : [site.getLineNumber(), site.getColumnNumber()];
if (!line || !column)
return site;
const callsOwn = isOwn(above);
if (file.seenAs !== name) {
file.seenAs = name;
file.seen = new Map();
}
const key = (line * 0x1000000 + column) * 2 + Number(callsOwn);
let seen = file.seen.get(key);
if (seen === undefined)
file.seen.set(key, seen = { written: `${name}:${line}:${column}`, authored: authoredName(name, line, column, callsOwn) });
const { written, authored } = seen;
if (authored === undefined)
return site;
const text = String(site);
const at = text.lastIndexOf(written);
return at < 0 ? text : text.slice(0, at) + authored + text.slice(at + written.length);
}
function authoredOrigin(text) {
for (let at = text.indexOf(" ("); at >= 0; at = text.indexOf(" (", at + 2)) {
const [written, file, line, column] = /^(.+?):(\d+):(\d+)\)/.exec(text.slice(at + 2)) ?? [];
const place = written && authoredName(file, Number(line), Number(column));
if (place)
text = `${text.slice(0, at + 2)}${place})${text.slice(at + 2 + written.length)}`;
}
return text;
}
function authoredName(name, line, column, callsOwn) {
const place = heldFile(name) && authoredPlace(name, line, column, callsOwn);
return place ? `${fileAs(name, place.file)}:${place.line}:${place.column}` : undefined;
}
const fileAs = (name, file) => name.startsWith("file:") && isAbsolute(file) ? pathToFileURL(file).href + (/[?#].*$/.exec(name)?.[0] ?? "") : file;
const NOTED = /^(.+):(\d+)\n(.*)\n([ \t]*)(\^*)\n/;
function authoredNote(noted, error, stack) {
const [written, name, number, text, indent, marks] = NOTED.exec(noted) ?? [];
const file = heldFile(name);
const line = Number(number);
if (file === undefined || lineOf(file.code, line) !== text)
return undefined;
const [at, length] = marks ? [indent.length, marks.length] : importIn(text, error.message) ?? [undefined, 1];
const place = at === undefined ? frameIn(stack, name) : authoredPlace(name, line, at + 1);
const own = lineOf(place?.text, place?.line);
if (!own)
return undefined;
const below = own.slice(0, place.column - 1).replace(/[^\t]/g, " ") + "^".repeat(length);
return { name, written, file: fileAs(name, place.file), inFile: (file) => `${file}:${place.line}\n${own}\n${below}\n` };
}
function importIn(line, message) {
const [, from, missing] = /^The requested module '(.*?)' (?:does not provide an export named|contains conflicting star exports for name) '(.*?)'(?: with |$)/.exec(message) ?? [];
if (missing === undefined)
return undefined;
const module = [...line.matchAll(/(['"])(.*?)\1/g)].find(([, , text]) => text === from);
const before = line.slice(0, module?.index);
const words = [...before.matchAll(/(['"]).*?\1|[\p{ID_Continue}$]+/gu)];
const word = words.findLast(([text]) => text === missing || text.slice(1, -1) === missing) ??
words[words.findLastIndex(([text]) => text === "import") + 1];
if (word === undefined)
return undefined;
const end = word.index + word[0].length;
const renamed = /\bexport\s*\{[^}]*$/.test(before.slice(0, word.index)) && /^\s+as\s+(?:(['"]).*?\1|[\p{ID_Continue}$]+)/u.exec(before.slice(end));
return [word.index, word[0].length + (renamed ? renamed[0].length : 0)];
}
function frameIn(stack, name) {
const { sources: [source], sourcesContent } = ownMap(name, heldFile(name)).payload;
const file = sourcePath(source, name);
for (const [, frame, line, column] of stack.matchAll(/^ +at (?:.*\(|async )?(.+):(\d+):(\d+)\)?$/gm))
if (pathOf(frame) === file)
return { file, text: sourcesContent?.[0], line: Number(line), column: Number(column) };
return undefined;
}
let nameAuthored;
function correctImport(error, stack) {
const settle = (value) => Object.defineProperty(error, "stack", { configurable: true, enumerable: false, writable: true, value });
let waiting = true;
Object.defineProperty(error, "stack", {
configurable: true,
enumerable: false,
get: () => stack,
set(value) {
waiting = false;
settle(value);
const note = authoredNote(value, error, stack);
if (note === undefined)
return;
const under = (file) => note.inFile(file) + value.slice(note.written.length);
if (major !== 22)
return settle(under(note.file));
settle(under(note.name));
nameAuthored = () => error.stack === under(note.name) && settle(under(note.file));
queueMicrotask(nameAuthored);
},
});
queueMicrotask(() => waiting && settle(stack));
}
function correctFatal(error) {
const { message, stack } = error;
const frames = (text) => text.indexOf("\n    at", text.indexOf(message) + message.length);
if (frames(stack) < 0)
return;
const shown = inspect(error, { customInspect: false });
try {
new vm.Script("throw error; // node-do-not-add-exception-line").runInNewContext({ error });
}
catch {
nameAuthored?.();
const { stack: noted } = error;
if (noted === stack)
return;
const note = authoredNote(noted, error, stack);
const above = note === undefined ? noted.slice(0, noted.length - stack.length) : `${note.inFile(note.file)}\n`;
error.stack = above + shown.slice(0, frames(shown)) + stack.slice(frames(stack));
}
}
const LINE_BY_MAP = major >= 25 || (major === 24 && minor >= 9) || (major === 22 && minor >= 21);
const FALSY = "The expression evaluated to a falsy value:";
const PLACE = "file:///supercov/assertion";
let placed;
function assertionText(ok, value, above) {
let callsOwn = false;
for (const site of callSites(above, 30) ?? []) {
const name = site.getFileName();
if (isOwn(name))
callsOwn = true;
else if (typeof name !== "string" || !name.startsWith("node:"))
return pathOf(name) && textAt(ok, value, name, site, callsOwn);
else if (!callsOwn)
return undefined;
}
return undefined;
}
function textAt(ok, value, name, site, callsOwn) {
const path = pathOf(name);
const place = authoredPlace(name, site.getLineNumber(), site.getColumnNumber(), callsOwn) ??
{ line: site.getLineNumber(), column: site.getColumnNumber() };
const file = part("./sourceText.cjs").authoredFile(path);
let line;
try {
line = lineOf(place.text ?? files.readFileSync(file, "utf8"), place.line);
}
catch {
return undefined;
}
if (!line)
return undefined;
const column = place.column - 1;
if (!LINE_BY_MAP)
return messageOf(ok, value, { filename: name === path ? file : pathToFileURL(file).href, lineOffset: place.line - 1, columnOffset: column });
const map = JSON.stringify({ version: 3, sources: ["assertion"], sourcesContent: [line], names: [], mappings: `AAA${encoded(column)}` });
return withMaps(() => {
placed = give(PLACE, `//# sourceMappingURL=data:application/json;base64,${Buffer.from(map).toString("base64")}`);
return messageOf(ok, value, { filename: PLACE });
});
}
function messageOf(ok, value, place) {
try {
vm.compileFunction("ok(value)", ["ok", "value"], place)(ok, value);
}
catch (error) {
if (typeof error?.message === "string" && error.message.startsWith(FALSY))
return error.message;
}
return undefined;
}
function encoded(column) {
let text = "";
let rest = column * 2;
do {
const digit = rest % 32;
rest = Math.floor(rest / 32);
text += BASE64[rest > 0 ? digit + 32 : digit];
} while (rest > 0);
return text;
}
module.exports = { __proto__: null, LineMap, assertionText, authoredPlace, correctFatal, giveNode, mappedCallSites, release, stackOf };
},
"./sourceText.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { isAbsolute, resolve, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { callSites, files, measuredFiles, part, relativePath } = require("./processStart.cjs");
const { existsSync, readFileSync, realpathSync, statSync } = files;
const workspace = resolve(__dirname, "../..") + sep;
const authored = measuredFiles();
const authoredRoot = resolve(__dirname, ".authored");
const changedRoot = resolve(__dirname, ".changed");
const roots = [...new Set([workspace, (() => {
try {
return realpathSync(workspace);
}
catch {
return workspace;
}
})()])];
const prefixes = sep === "/" ? roots.map((root) => root.endsWith("/") ? root : `${root}/`) : undefined;
const local = (file) => {
if (prefixes && typeof file === "string" && file[0] === "/" && !/\/\.{0,2}(?:\/|$)/.test(file)) {
for (const prefix of prefixes)
if (file.startsWith(prefix))
return file.slice(prefix.length);
}
let absolute;
try {
absolute = resolve(file instanceof URL ? fileURLToPath(file) : file);
}
catch {
return undefined;
}
for (const root of roots) {
const inside = relativePath(root, absolute);
if (inside !== ".." && !inside.startsWith(`..${sep}`) && !isAbsolute(inside))
return inside.split(sep).join("/");
}
return undefined;
};
const authoredText = (file) => {
const changed = resolve(changedRoot, file);
return existsSync(changed) ? changed : resolve(authoredRoot, file);
};
const testFile = (file) => /(?:^|\/)(?:tests?|__tests__|specs?|e2e)\//.test(file) ||
/[._-](?:test|spec)\.[cm]?[jt]sx?$/.test(file);
const readByLoaderOrPackage = (above) => {
const sites = callSites(above, 8);
if (sites === undefined)
return false;
for (const site of sites) {
if (site.isEval())
return false;
const file = site.getFileName();
if (typeof file !== "string")
continue;
if (file.startsWith("node:internal/modules/"))
return true;
if (file.startsWith("node:"))
continue;
const segments = file.split(/[\\/]/);
const packages = segments.lastIndexOf("node_modules");
const own = segments.lastIndexOf(".supercov");
if (own >= 0 && packages === own + 1)
continue;
return packages > own && !(segments[packages + 1] ?? ".").startsWith(".");
}
return false;
};
const readByTest = (above) => {
if (readByLoaderOrPackage(above))
return false;
const holder = {};
const limit = Error.stackTraceLimit;
try {
Error.stackTraceLimit = 8;
Error.captureStackTrace(holder, above);
}
finally {
Error.stackTraceLimit = limit;
}
for (const line of String(holder.stack).split("\n").slice(1)) {
const frame = /\(?((?:file:\/\/)?[^\s()]+?):\d+:\d+\)?$/.exec(line.trim())?.[1];
if (frame === undefined || frame.startsWith("node:"))
continue;
const caller = frame.startsWith("file:") ? fileURLToPath(frame) : frame;
const inside = local(caller);
if (inside?.split("/").includes(".supercov"))
continue;
if (inside === undefined || inside.split("/").includes("node_modules"))
return false;
return testFile(inside);
}
return false;
};
function authoredFile(file) {
const inside = local(file);
return inside !== undefined && authored.has(inside) ? authoredText(inside) : file;
}
function asAuthored(target, above) {
const inside = local(target);
return inside !== undefined && authored.has(inside) && readByTest(above)
? authoredText(inside)
: target;
}
let byText;
let known;
const lengths = () => known ??= measuredLengths();
function measuredLengths() {
const directory = process.env.SUPERCOV_COMPILE_CACHE;
const kept = directory
? resolve(directory, `authored-lengths-${listName(authored)}.json`)
: undefined;
const changed = existsSync(changedRoot);
if (!changed && kept !== undefined) {
try {
return new Set(JSON.parse(readFileSync(kept, "utf8")));
}
catch { }
}
const found = new Set();
for (const file of authored) {
try {
found.add(statSync(changed ? authoredText(file) : resolve(authoredRoot, file)).size);
}
catch { }
}
if (!changed && kept !== undefined) {
try {
part("./atomic.cjs").writeFileWhole(kept, JSON.stringify([...found]));
}
catch { }
}
return found;
}
function copyOf(code) {
if (typeof code !== "string")
return undefined;
if (code.includes("__SUPERCOV_DIRECT_RUNTIME__"))
return code;
if (!lengths().has(Buffer.byteLength(code)))
return undefined;
if (byText === undefined) {
byText = new Map();
for (const file of authored) {
try {
byText.set(readFileSync(authoredText(file), "utf8"), resolve(roots[0], file));
}
catch { }
}
}
const copy = byText.get(code);
if (copy === undefined)
return undefined;
try {
const instrumented = readFileSync(copy, "utf8");
return instrumented.includes("__SUPERCOV_DIRECT_RUNTIME__") ? instrumented : undefined;
}
catch {
return undefined;
}
}
function listName(files) {
const text = JSON.stringify([...files]);
let hash = 0x811c9dc5;
for (let at = 0; at < text.length; at++)
hash = Math.imul(hash ^ text.charCodeAt(at), 0x01000193);
return `${text.length}-${(hash >>> 0).toString(16)}`;
}
module.exports = { asAuthored, authoredFile, copyOf };
},
"./strongJob.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { relative, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { readFileSync } = require("./processStart.cjs").files;
const jobKey = Symbol.for("supercov.strongJob");
function localFile(file) {
if (!file)
return undefined;
const absolute = String(file).startsWith("file:") ? fileURLToPath(file) : String(file);
return relative(process.cwd(), absolute).split(sep).join("/");
}
function read() {
const path = typeof process !== "undefined" ? process.env?.SUPERCOV_STRONG_JOB : undefined;
if (!path)
return null;
let spec;
try {
spec = JSON.parse(readFileSync(path, "utf8"));
}
catch {
return null;
}
const files = new Map(Object.entries(spec.files ?? {}).map(([file, tests]) => [file, tests === null ? null : new Set(tests)]));
const known = new Set(spec.known ?? []);
let failed = false;
return {
bail: spec.bail === true,
runsFile(file) {
const local = localFile(file);
return local === undefined || files.has(local) || !known.has(local);
},
selects(file, testId) {
const local = localFile(file);
if (local === undefined)
return true;
if (!files.has(local))
return !known.has(local);
const tests = files.get(local);
return tests === null || tests.has(testId);
},
fail() {
failed = true;
},
get stopped() {
return this.bail && failed;
},
};
}
function strongJob() {
const path = typeof process !== "undefined" ? process.env?.SUPERCOV_STRONG_JOB : undefined;
const cached = globalThis[jobKey];
if (cached === undefined || cached.path !== path)
Object.defineProperty(globalThis, jobKey, { value: { path, job: read() }, configurable: true, writable: true });
return globalThis[jobKey].job;
}
module.exports = { strongJob };
},
"./supportNotes.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const Module = require("node:module");
const fs = require("node:fs");
const path = require("node:path");
const { fileURLToPath } = require("node:url");
const { resolve, sep } = path;
const { appendFileSync, mkdirSync } = require("./processStart.cjs").files;
function noteSupport(supportDirectory) {
const supportFile = path.join(supportDirectory, `${process.pid}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}.jsonl`);
process.env.__SUPERCOV_SUPPORT_FILE = supportFile;
try {
mkdirSync(supportDirectory, { recursive: true });
}
catch {
}
const projectRoot = process.env.SUPERCOV_PROJECT_ROOT;
const INSTALLED = /[\\/]node_modules[\\/]/;
const DOTTED = /(?:^|[\\/])\.{1,2}(?:[\\/]|$)/;
const modulesOutside = Boolean(projectRoot) && !INSTALLED.test(`${projectRoot}${sep}`);
const read = new Set();
const noteRead = (target) => {
try {
if (modulesOutside && typeof target === "string" && target.startsWith(sep) && INSTALLED.test(target) && !DOTTED.test(target))
return;
const file = typeof target === "string"
? resolve(target)
: target instanceof URL && target.protocol === "file:"
? fileURLToPath(target)
: undefined;
const inside = file && projectRoot && file.startsWith(projectRoot + sep) ? file.slice(projectRoot.length + 1) : undefined;
if (!inside || inside.startsWith(`.supercov${sep}`) || inside.split(sep).includes("node_modules") || read.has(file))
return;
read.add(file);
appendFileSync(supportFile, `${JSON.stringify({ read: file })}\n`);
}
catch {
}
};
for (const name of ["readFileSync", "readFile"]) {
const original = fs[name];
fs[name] = function supercovNotedRead(target, ...rest) {
noteRead(target);
return original.call(this, target, ...rest);
};
}
const readPromised = fs.promises.readFile;
fs.promises.readFile = function supercovNotedRead(target, ...rest) {
noteRead(target);
return readPromised.call(this, target, ...rest);
};
Module.syncBuiltinESMExports();
return supportFile;
}
module.exports = { noteSupport };
},
"./transport.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const COVERAGE_SCOPE_HEADER = "x-supercov-scope";
const COVERAGE_PHASE_HEADER = "x-supercov-phase";
const COVERAGE_SCOPE_COOKIE = "__supercov_scope";
const COVERAGE_PHASE_COOKIE = "__supercov_phase";
const COVERAGE_SCOPE_SITE_COOKIE = "__supercov_scope_site";
const COVERAGE_PHASE_SITE_COOKIE = "__supercov_phase_site";
const COVERAGE_DOCUMENT_PHASE_COOKIE = "__supercov_document_phase";
const COVERAGE_DOCUMENT_PHASE_SITE_COOKIE = "__supercov_document_phase_site";
function startDocumentInPhase({ attemptId, phaseCookie, phaseSiteCookie }) {
try {
let phase;
for (const part of document.cookie.split(";")) {
const at = part.indexOf("=");
const name = part.slice(0, at).trim();
if (name !== phaseCookie && name !== phaseSiteCookie)
continue;
const value = decodeURIComponent(part.slice(at + 1));
if (!value.startsWith(`${attemptId}:`))
continue;
phase = value;
if (name === phaseCookie)
break;
}
if (!phase)
return;
const coverageGlobal = globalThis;
coverageGlobal.__SUPERCOV_PHASE_ID__ = phase;
coverageGlobal.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__?.(coverageGlobal.__SUPERCOV_MCDC_TEST_ID__ ?? "unscoped", phase);
}
catch {
}
}
const COVERAGE_CARRIER_ENV = "SUPERCOV_CONTEXT";
const DEFAULT_SERVER_EVIDENCE_ROOT = "/tmp/supercov-server-evidence";
var capturedBuffer = typeof Buffer === "undefined" ? void 0 : Buffer;
function configuredServerEvidenceRoot() {
return typeof process !== "undefined" &&
process.env?.["SUPERCOV_SERVER_EVIDENCE_ROOT"]
? process.env["SUPERCOV_SERVER_EVIDENCE_ROOT"]
: DEFAULT_SERVER_EVIDENCE_ROOT;
}
function nonEmpty(value) {
return typeof value === "string" && value.length > 0;
}
function safeKey(value) {
return /^[a-zA-Z0-9_-]+$/.test(value);
}
function pathComponent(value) {
const safe = value.replace(/[^a-zA-Z0-9_-]/g, "_");
return safe || "unscoped";
}
function encodeCoverageScope(scope) {
return new URLSearchParams({
v: String(scope.version),
r: scope.runId,
w: scope.workerId,
t: scope.testId,
k: scope.testKey,
a: String(scope.retry),
i: scope.attemptId,
...(scope.mutant ? { m: scope.mutant } : {}),
}).toString();
}
function decodeCoverageScope(encoded) {
if (!encoded)
return undefined;
try {
const values = new URLSearchParams(encoded);
const runId = values.get("r");
const workerId = values.get("w");
const testId = values.get("t");
const testKey = values.get("k");
const attemptId = values.get("i");
const retry = Number(values.get("a"));
const mutant = values.get("m");
if (values.get("v") !== "1" ||
(mutant !== null && !/^(?:-|.+#\d+)$/.test(mutant)) ||
!nonEmpty(runId) ||
!nonEmpty(workerId) ||
!nonEmpty(testId) ||
!nonEmpty(testKey) ||
!safeKey(testKey) ||
!nonEmpty(attemptId) ||
!safeKey(attemptId) ||
!Number.isSafeInteger(retry) ||
retry < 0)
return undefined;
return {
version: 1,
runId,
workerId,
testId,
testKey,
retry,
attemptId,
...(mutant !== null ? { mutant } : {}),
};
}
catch {
return undefined;
}
}
function encodeCoverageCarrier(carrier) {
return capturedBuffer.from(JSON.stringify(carrier), "utf8").toString("base64url");
}
function decodeCoverageCarrier(encoded) {
if (!encoded)
return undefined;
try {
const value = JSON.parse(capturedBuffer.from(encoded, "base64url").toString("utf8"));
if (value.version !== 1)
return undefined;
if (value.scope) {
const roundTrip = decodeCoverageScope(encodeCoverageScope(value.scope));
if (!roundTrip)
return undefined;
}
if (value.phaseId !== undefined && value.phaseId.length === 0)
return undefined;
return value;
}
catch {
return undefined;
}
}
function serverRunEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
return `${root.replace(/\/+$/, "")}/${pathComponent(runId)}`;
}
function serverEvidenceDirectory(scope, root = configuredServerEvidenceRoot()) {
return `${serverRunEvidenceDirectory(scope.runId, root)}/attempts`;
}
function serverEvidencePath(scope, root = configuredServerEvidenceRoot()) {
return `${serverEvidenceDirectory(scope, root)}/${pathComponent(scope.attemptId)}.jsonl`;
}
function backgroundEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
return `${serverRunEvidenceDirectory(runId, root)}/background`;
}
function backgroundEvidencePath(runId, processId = typeof process === "undefined" ? "unknown" : String(process.pid), root = configuredServerEvidenceRoot()) {
return `${backgroundEvidenceDirectory(runId, root)}/${pathComponent(processId)}.jsonl`;
}
module.exports = {
backgroundEvidenceDirectory,
backgroundEvidencePath,
COVERAGE_CARRIER_ENV,
COVERAGE_DOCUMENT_PHASE_COOKIE,
COVERAGE_DOCUMENT_PHASE_SITE_COOKIE,
COVERAGE_PHASE_COOKIE,
COVERAGE_PHASE_HEADER,
COVERAGE_PHASE_SITE_COOKIE,
COVERAGE_SCOPE_COOKIE,
COVERAGE_SCOPE_HEADER,
COVERAGE_SCOPE_SITE_COOKIE,
decodeCoverageCarrier,
decodeCoverageScope,
DEFAULT_SERVER_EVIDENCE_ROOT,
encodeCoverageCarrier,
encodeCoverageScope,
serverEvidenceDirectory,
serverEvidencePath,
serverRunEvidenceDirectory,
startDocumentInPhase,
};
},
"./vitestCache.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const Module = require("node:module");
const { resolve } = require("node:path");
const vm = require("node:vm");
const { FILE_MODE, files, makeDirectory, own, ownCrypto, part } = require("./processStart.cjs");
const { existsSync, readFileSync, renameSync, writeFileSync } = files;
const STATE = Symbol.for("supercov.compileCache");
const MARK = "__supercov";
function installCompileCache(directory, strong = false) {
if (!directory || vm.runInThisContext[STATE])
return;
const original = vm.runInThisContext;
const { createHash } = ownCrypto();
const state = { directory, unsaved: [] };
const cached = function runInThisContext(code, options) {
if (typeof code !== "string" || (options !== undefined && (options === null || typeof options !== "object")) ||
!(code.includes(MARK) || (strong && code.startsWith("'use strict';async (__vite_ssr_exports__,"))))
return Reflect.apply(original, this, arguments);
const key = createHash("sha256")
.update(code, "utf16le")
.update("\0")
.update(JSON.stringify([options?.filename, options?.lineOffset, options?.columnOffset]))
.digest("hex");
const file = resolve(directory, key);
let cachedData;
try {
cachedData = readFileSync(file);
}
catch {
cachedData = undefined;
}
const script = new vm.Script(code, { ...options, cachedData });
if (cachedData === undefined || script.cachedDataRejected)
state.unsaved.push([file, script]);
return script.runInThisContext(options);
};
cached[STATE] = state;
vm.runInThisContext = cached;
if (Module.getCompileCacheDir?.())
part("./runtime.mjs").holdSignals();
}
function saveCompileCache() {
own?.keep?.();
const state = vm.runInThisContext[STATE];
if (!state || state.unsaved.length === 0)
return;
const scripts = state.unsaved.splice(0);
try {
makeDirectory(state.directory);
for (const [file, script] of scripts) {
const partial = `${file}.${process.pid}.${Math.random().toString(36).slice(2)}`;
writeFileSync(partial, script.createCachedData(), { mode: FILE_MODE });
renameSync(partial, file);
}
}
catch {
}
}
function useViteFiles(state) {
const table = state?.providedContext?.__supercov_vite_files__;
if (typeof table !== "string" || !state.rpc || state.ctx?.pool !== "forks" || state.ctx.invalidates?.length)
return;
let files;
try {
const catalogue = JSON.parse(readFileSync(table, "utf8"));
if (catalogue.pid !== process.ppid)
return;
files = new Map(catalogue.files);
}
catch {
return;
}
const rpc = state.rpc;
function fetch(id, mode) {
const file = files.get(mode + ":" + id);
if (!file || !existsSync(table) || !existsSync(file))
return rpc.fetch(id, mode);
return Promise.resolve({ id: file });
}
const collecting = new Proxy(rpc, {
get(target, name, receiver) {
if (name === "onCollected")
restore();
return name === "fetch" ? fetch : Reflect.get(target, name, receiver);
},
});
function restore() {
files.clear();
if (state.rpc === collecting)
state.rpc = rpc;
}
state.rpc = collecting;
return restore;
}
module.exports = { installCompileCache, saveCompileCache, useViteFiles };
},
}))(Array, Boolean, Buffer, Error, JSON, Map, Math, Number, Object, Proxy, Reflect, Set, String, Symbol, WeakMap, globalThis, process)
