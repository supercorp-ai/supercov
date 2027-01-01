// The built-ins as they were when Supercov loaded. The runtime runs inside
// tests, which replace them or take them away: axios's set
// `globalThis.Buffer = undefined` to check it copes, zod's delete `Date`, `Set`
// and `Map` in turn, one of XState's has `Date.now` throw. It must not fail
// where the application does not, and what it calls for itself is no call that
// a test's spy counts.
const { Array, BigInt, Boolean, Date, Error, Int32Array, Map, Math, Number, Object, Promise, Proxy, RegExp, Set, String, Symbol, Uint32Array, Uint8Array, WeakMap, WeakSet } = globalThis;
// A copy of what these two hold, which a test can replace one by one.
const [JSON, Reflect] = [globalThis.JSON, globalThis.Reflect].map((holder) => Object.defineProperties({}, Object.getOwnPropertyDescriptors(holder)));
var capturedBuffer = typeof Buffer === "undefined" ? void 0 : Buffer;
var stringify = JSON.stringify;
var latin1Slice = capturedBuffer && capturedBuffer.prototype.latin1Slice;
// None of these asks what it is called on.
const { now: timeNow } = Date, { floor, random: systemRandom, trunc } = Math, { isSafeInteger } = Number, { apply } = Reflect;

// dist/transport.js
var COVERAGE_SCOPE_HEADER = "x-supercov-scope";
var COVERAGE_PHASE_HEADER = "x-supercov-phase";
var COVERAGE_SCOPE_COOKIE = "__supercov_scope";
var COVERAGE_PHASE_COOKIE = "__supercov_phase";
var COVERAGE_SCOPE_SITE_COOKIE = "__supercov_scope_site";
var COVERAGE_PHASE_SITE_COOKIE = "__supercov_phase_site";
var COVERAGE_CARRIER_ENV = "SUPERCOV_CONTEXT";
var DEFAULT_SERVER_EVIDENCE_ROOT = "/tmp/supercov-server-evidence";
// Supercov gives a process its evidence root when it starts it, so the root
// is read once per environment object, as SUPERCOV_CONTEXT is: a read of
// process.env is an interceptor's call, and a server made one for every
// record it wrote. A suite that swaps process.env for another object is read
// again.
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
    // A strong pass's attempt names its mutant (`file#index`, `-` for none).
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
// A process mostly has one of these, for each of its tests.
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
// A scope's evidence directory and file, made once per scope and root: a
// server works them out for every record it writes, thousands per test.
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

// dist/runtime.js
// The collections a probe records into, called through the built-in methods
// as they were when the runtime loaded: a test that spies on
// Map.prototype.set counts the calls its own code makes, and Supercov's
// first hits made three more, failing a test that passes without it.
var builtinMapGet = Map.prototype.get;
var builtinMapSet = Map.prototype.set;
var builtinMapHas = Map.prototype.has;
var builtinSetAdd = Set.prototype.add;
var builtinSetHas = Set.prototype.has;
var builtinWeakMapGet = WeakMap.prototype.get;
var builtinWeakMapSet = WeakMap.prototype.set;
var builtinWeakSetAdd = WeakSet.prototype.add;
var builtinWeakSetHas = WeakSet.prototype.has;
var builtinStartsWith = String.prototype.startsWith;
var builtinIncludes = String.prototype.includes;
var builtinReplace = String.prototype.replace;
const promiseOf = Promise.resolve.bind(Promise);
const builtinQueueMicrotask = typeof queueMicrotask === "function" ? queueMicrotask : void 0;
var runtimeGlobal = globalThis;
// Supercov keeps its state on globals, some first set while a test runs
// (the test's id, an async scope). A suite that checks for globals its tests
// add (Mocha's --check-leaks) lists the global object's enumerable keys, so
// each is made here, before any test, and never enumerable. One that is there
// keeps its value.
const { defineProperty, getPrototypeOf } = Object;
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
var runtimeInstanceToken = "__SUPERCOV_RUNTIME_INSTANCE__";
var runtimeInstance = runtimeInstanceToken === "__SUPERCOV_RUNTIME_INSTANCE__" ? "application" : runtimeInstanceToken;
var _a;
// A page can hold a `process` that names a version of Node, which a bundler's
// stand-in for it does. There is no file system behind that one, and what runs
// there is read from the page like any page's.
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
// One of Node's own modules, where this is Node. Supercov's preload has a way
// to them that does not count as the program asking (processStart.cjs), and the
// only one before 20.16 and 22.3, where there is no `process.getBuiltinModule`:
// without, a run there recorded no coverage at all.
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
// One slot per point of a page, shared by aliases, repeated evaluations of a
// file and calls by id. Slots keep neither a file nor an old snapshot alive.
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
// Snapshot hits already carry their position. A restored browser event
// can also name an id absent from the hit list.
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
    // The events as columns, one entry per event: a first hit of every point
    // of every test was an object of its own, millions on a large suite,
    // turned into columns again for the evidence (eventColumns).
    eventLog: emptyEventLog(),
    // Per value-position logical expression (`a && b`, `a || b`, `a ?? b`): the distinct
    // (right operand evaluated?, result truthy?) pairs seen, keyed by branch id.
    logicals: /* @__PURE__ */ new Map(),
    // Per relational comparison site ("file:line:column"): the operand
    // relations seen -- lt, eq, gt, unordered (NaN), or other (objects that
    // are not Dates) -- that decide comparison mutants, beside the coverage.
    comparisons: /* @__PURE__ */ new Map(),
    // The events already recorded, by phase: a hit by its id, anything else
    // by its type and what tells it apart (eventSeen).
    eventKeys: /* @__PURE__ */ new Map(),
    // The registered modules by key, and the numbers the next one's points
    // and decisions begin at (moduleOf).
    modules: /* @__PURE__ */ new Map(),
    nextPoint: 0,
    nextDecision: 0,
    // What a process that is no page keeps instead of the above (see "The
    // log"), but for the comparisons of a snapshot: the log of the test whose
    // snapshot is read here; the logs of the attempts that end here, by
    // attempt; every other attempt's journal, by its file; each run's work of
    // no attempt; which of those have something to write; and the log the
    // running code records in.
    snapshot: void 0,
    buffers: /* @__PURE__ */ new Map(),
    journals: /* @__PURE__ */ new Map(),
    backgrounds: /* @__PURE__ */ new Map(),
    pendingLogs: /* @__PURE__ */ new Set(),
    logSerial: 0,
    // What the last log to end was written in, for the next.
    spareBytes: void 0,
    open: { epoch: Number.NaN, given: void 0, active: void 0, log: void 0, context: void 0, seen: void 0, lane: Number.NaN, serial: 0 },
    // The probes a log describes rather than numbers (describedProbe): points
    // by id, comparisons by site and outcome, and the vectors of a decision by
    // its id (moduleVectors for those of a module's).
    pointsById: /* @__PURE__ */ new Map(),
    outcomes: /* @__PURE__ */ new Map(),
    vectors: /* @__PURE__ */ new Map(),
    backgroundWriters: /* @__PURE__ */ new Map(),
    backgroundShardSizes: /* @__PURE__ */ new Map(),
    backgroundDescriptors: /* @__PURE__ */ new Map(),
    backgroundSequence: 0,
    assertionPhases: /* @__PURE__ */ new Map(),
    // See "The clock". `e` is the epoch: every statement probe reads it by
    // name, and a minifier keeps a property's name, so it is one letter in
    // every bundle.
    probeV2Clock: { e: Number.NaN, fast: true },
    clockKeeper: void 0,
    everyCallbackTold: false,
    contextsWorkedOut: 0,
    unwatchScopes: void 0,
    // Each context's epoch, by its key and by its object, and which giving out
    // of them this is (renewEpochs).
    probeV2ContextEpochs: /* @__PURE__ */ new Map(),
    probeV2ContextEpochCache: /* @__PURE__ */ new WeakMap(),
    probeV2EpochGeneration: 0,
    // What the async hook puts back when the callbacks it interrupted go on.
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
// Runs a callback in no test's context: in that of a resource made before any
// test runs, by the function its class had then.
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
// A request's work, until its response has finished: what an attempt's
// request set off and left running after it was answered -- a promise no one
// awaits, a poller a first request started that later requests' work runs
// in -- keeps the request's context, and ran as that test's long after the
// test, or any request of it, waited for it. Such work is no test's: it is
// recorded as work no request named, and a strong pass switches no
// request's mutant on there, so it runs with the server started with it
// (docs/design/strong-mutation.md). A context carries its request's
// lifetime under this key, which spreads copy and JSON leaves out.
var REQUEST_LIFETIME = Symbol.for("supercov.requestLifetime");
// A context, of a carrier or of another: what it has of the three, no more.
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
// The request's lifetime, made by whichever copy of the runtime sees the
// request first. It ends once the response has finished (or its connection
// closed) and the listeners of that event have run: what they start goes
// on after it, and is no longer the request's.
function requestLifetime(request, response) {
  let lifetime = request[REQUEST_LIFETIME];
  if (lifetime !== void 0)
    return lifetime;
  lifetime = { answered: false };
  Object.defineProperty(request, REQUEST_LIFETIME, { __proto__: null, value: lifetime, configurable: true });
  const answer = () => builtinQueueMicrotask(() => {
    lifetime.answered = true;
  });
  for (const event of ["finish", "close"])
    response.once(event, answer);
  return lifetime;
}
// By the phase its records have, which can be none though it carries one.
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
// A context can have another epoch from here on. One saved around the running
// code may be of the test before, and is not put back: that code's next probe
// works out its own.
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
// A module's epochs are 32 bits each. V8 compiles all of a function that runs
// often, so what runs once in so many times is apart from it.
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
// The async hook activates the current request's context before every
// callback the server runs, and building its key and looking it up was most of
// a Next server's time in the hook. A request's context object is never
// changed once made but for its request's lifetime, and its key is made of it
// alone, so each keeps the epoch it was given until the epochs are cleared or
// its request is answered.
// Every copy of the runtime in a process shares one state, and the hook is the
// first copy's, so the cache and its generation live on that state too: a
// reset from another copy has to reach them.
var emptyProbeV2Context = Object.freeze({});
// The context a probe's records are of, given the one its code runs in
// (`openLog` tells them the same way). Code that carries no test or phase
// is the active test's where there is one: a Playwright worker runs its tests
// in turn and sets each active, and after an `await` a test's code was keyed
// as no test's, so a line an earlier test of the worker had reached there was
// that test's alone. Else a request that names no test is itself: the report
// credits its work to the test running when it came, and a second request's
// went unrecorded where the first had been. What a request left running after
// its answer is no request's.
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
  // A snapshot is one test's, whichever test, request or process its work was
  // done for, and keeps a probe once a phase: that is all its contexts are.
  if (state.snapshot !== void 0)
    return activateProbeV2Key(currentPhaseId(answered(given) ? void 0 : given) || void 0);
  const context = recordedContext(given);
  // Work no request owns is keyed by the test running when it runs, which
  // changes under the same context: only a request's context keeps its epoch.
  if (!context.scope && context.request === void 0)
    return activateProbeV2Key(probeV2ContextKey(context));
  const cached = builtinWeakMapGet.call(state.probeV2ContextEpochCache, context);
  if (cached !== void 0 && cached.generation === state.probeV2EpochGeneration) {
    state.probeV2Clock.e = cached.epoch;
    return cached.epoch;
  }
  // A request that names no test is one object, and needs no key.
  const epoch = context.scope ? activateProbeV2Key(probeV2ContextKey(context)) : activateNextProbeV2Epoch();
  builtinWeakMapSet.call(state.probeV2ContextEpochCache, context, { generation: state.probeV2EpochGeneration, epoch });
  return epoch;
}
// While the speed benchmark times a run: how often a server's async hook ran
// and how often a probe then had to work out its context, said once when the
// process ends.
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
// The context the running code is in: the request's store, or else the one
// the environment carries.
function runningContext() {
  const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
  if (stored !== void 0)
    return stored;
  const carried = environmentRequestContext();
  return carried !== void 0 ? carried : emptyProbeV2Context;
}
// What the async hook leaves to a callback's first probe.
function resolveProbeV2Epoch() {
  if (serverTiming)
    serverTiming.contextResolutions += 1;
  return activateProbeV2Context(runningContext());
}
// The clock
//
// A probe is recorded once in each context, so the first thing it does is to
// compare the epoch it was last recorded in with the clock's: the epoch of the
// context whose code is running, or NaN, which equals none, and then the probe
// works it out (`contextEpoch`). It trusts the clock with no check of anything
// else. What keeps it (`clockKeeper`):
//
// - Nothing, until the process enters a context: a test's, an assertion's, a
//   request's. All of its code is of the one it began with till then, and so
//   is what that code left to go on later: the first probe's epoch stays. Most
//   programs a test starts end so.
// - "hook": an async hook of Node's, and V8's for promises. As a callback
//   begins the epoch goes, and as it ends the one from before is back (`fast`:
//   a callback's first probe leaves the epoch it worked out).
// - "calls": in a file of Node's own test runner. It enters a context for each
//   test, most of which end in the same call, and there can be hundreds of
//   such files, each a process, which a hook costs more than all they record.
//   There is an epoch while a call that entered a context runs, and none
//   outside one, until the program could be called back inside such a call,
//   or has worked out so many epochs that a hook costs less (`keepByCalls`).
// - "none": there is no hook, and each probe works out its own.
function contextEpoch() {
  const clock = state.probeV2Clock;
  const epoch = clock.e;
  if (epoch === epoch)
    return epoch;
  const worked = resolveProbeV2Epoch();
  if (!clock.fast && !worthAHook())
    clock.e = Number.NaN;
  return worked;
}
// Whether to keep the clock's epoch while the call that enters a context runs.
// It is asked before each is entered, and at the first it is settled how: no
// hook made later is told of an `await` that began before there was any.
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
// Where no async hook says that a callback begins, the epoch is worked out
// where a probe reads it, from the context the storage holds there. The epoch
// a test's start had set was gone after its first `await`, and the one left
// was every such test's: a line several of Bun's tests reach after an `await`
// was the first one's alone. Only code outside any context goes by the epoch
// that was last set.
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
  state.clockKeeper = "hook";
  clock.fast = true;
  try {
    // Bun makes a hook, says on stderr that it will never call it, and never
    // does. It need not be asked.
    if (process.versions && process.versions.bun) {
      followStoredContext(serverPhaseStorage);
      return;
    }
    const { createHook } = nodeModule("node:async_hooks");
    const epochs = state.probeV2SavedEpochs;
    let depth = 0;
    let called = false;
    const callbacks = {
      // NaN, which no epoch equals: the callback's first probe works out
      // its context. Most callbacks a server or a test runner runs reach no
      // instrumented code, and working it out here, for every one, read the
      // environment twice and built a key each time: on a Next app's suite,
      // more of the server's time than any of Supercov's other work.
      before() {
        called = true;
        if (serverTiming)
          serverTiming.asyncHookCallbacks += 1;
        epochs[depth] = clock.e;
        depth += 1;
        clock.e = NaN;
      },
      // The hook can be made in the middle of a callback, which then ends here
      // and did not begin above: what comes after it works out its own.
      after() {
        if (depth === 0) {
          clock.e = NaN;
        } else {
          depth -= 1;
          clock.e = epochs[depth];
        }
      }
    };
    const hook = createHook(callbacks);
    // Node numbers every promise a hook is to be told of, by properties it adds
    // to it, and the process ended where a test had frozen one. A hook can do
    // without promises from 22.13 on, by this property of its own, and V8 tells
    // of theirs at a third of the time, with nothing to add.
    const symbols = Object.getOwnPropertySymbols(hook);
    for (let at = 0; at < symbols.length; at++) {
      if (symbols[at].description === "kNoPromiseHook") {
        nodeModule("node:v8").promiseHooks.createHook(callbacks);
        hook[symbols[at]] = true;
      }
    }
    hook.enable();
    // Another host may make hooks it never calls: Node calls one here.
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
// Has the clock kept by the calls that enter a context, where that is exact:
//
// - Node's test runner has an async hook from its first test on, and with it
//   every callback begun since is one that a hook made later is told of. A
//   promise says that there is such a hook, as Node numbers it. The runner of
//   24.23 and 26.14 and later has none, and there a hook of ours is made.
// - Within a call the context changes only through a scope of Node's (the
//   function every one of them is run by is seen here as it is read), or where
//   Node itself calls the program back, which takes a module the program has
//   to ask for (processStart.cjs).
function keepByCalls() {
  const beforeCallbacks = process[Symbol.for("supercov.beforeCallbacks")];
  if (!state.everyCallbackTold || !beforeCallbacks || Object.getOwnPropertySymbols((async () => {
  })()).length === 0)
    return false;
  const { prototype } = nodeModule("node:async_hooks").AsyncResource;
  const native = Object.getOwnPropertyDescriptor(prototype, "runInAsyncScope");
  if (!native || !native.configurable || !native.value || !beforeCallbacks(installProbeV2AsyncHook))
    return false;
  const clock = state.probeV2Clock;
  Object.defineProperty(prototype, "runInAsyncScope", {
    configurable: true,
    enumerable: native.enumerable,
    // What runs in the scope, and what the running call does after it, works
    // out its own context. The function can be kept and called later where the
    // program has the scope in hand: not that of a test or of one of Node's
    // own callbacks.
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
// Node's test runner runs the tests of this process (nodeTest.cjs).
function followNodeTests(followLocalRequests) {
  state.everyCallbackTold = true;
  if (!state.localRequests)
    state.localRequests = followLocalRequests(currentRequestContext);
}
// A loop that goes on after an `await` can reach a probe millions of times,
// and each one works its epoch out. This many take about as long as a hook
// costs a file of short tests, so from then on there is one.
const WORTH_A_HOOK = 4096;
function worthAHook() {
  if (state.clockKeeper !== "calls" || (state.contextsWorkedOut += 1) < WORTH_A_HOOK)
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
// coverageSnapshot as snapshots.mjs's columnarEvents gives it, built from the
// columns the events are kept in rather than from an object per event.
function coverageSnapshotColumns() {
  const log = state.eventLog;
  const hits = [...state.hits];
  // The comparisons go with the columns as with the objects: a snapshot
  // without them reads as if no comparison ran.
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
    // An event built without a phase -- phaseId falsy -- has none.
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
// A snapshot as the text the Playwright collector reads back. Its events
// become rows over one table of the strings they repeat -- point ids, phase
// ids, kinds -- each row in the key order of its event (`shapes`), and its
// hits indexes into the same table; snapshots.mjs's expandSnapshot gives
// back what JSON.parse of the whole would have. A large frontend's page
// holds tens of thousands of events, each naming its point, phase and
// environment in full, read back at the end of every test and from every
// page that leaves: relaying them cost the browser's own process more than
// its renderers spent running the app.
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
      // What JSON.stringify leaves out of an object.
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
// The text of a snapshot as the Playwright collector stores it: what
// JSON.stringify(columnarEvents(coverageSnapshot())) writes, made from the
// columns the events are kept in. Read through compactSnapshotText, every
// event became an object, then a row, and the collector made each an object
// again and then a column: on a page of 30,000 events, 26 ms at the end of
// each test against 7.
runtimeGlobal.__SUPERCOV_COLUMNS_SNAPSHOT__ = () => JSON.stringify(coverageSnapshotColumns());
runtimeGlobal.__SUPERCOV_RESET__ = resetCoverage;
// A dedicated worker blocked in `Atomics.wait` runs no evaluation, so the
// test runner could not read its evidence and reported the test as a lower
// bound: Actual's database worker waits that way between every query. The
// worker pushes its evidence to its pages instead, on a BroadcastChannel,
// each time it is about to block with something recorded since its last
// push; a worker that wakes and records something new says its push is no
// longer current. A page keeps the latest push of each worker, and the runner
// reads that when the worker itself does not answer: complete when current.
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
      const token = `${timeNow().toString(36)}-${systemRandom().toString(36).slice(2)}`;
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
// How much evidence the document holds. Every part of it only grows until a
// reset, so the same size twice is the same evidence.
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
// The evidence's size when this document gave it to the Playwright collector
// on the way out. Its next document need not inherit it then: carried through
// localStorage as well, every page of a test parsed all the evidence of the
// pages before it on load and wrote it all again on leaving, a test of thirty
// pages paying for the first one thirty times, and the collector merged the
// same evidence once per page. What runs after the hand-over -- the rest of a
// handler that set `location.href`, a render it started -- is still carried.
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
// The Playwright collector's binding takes the evidence of a document that
// is about to leave. localStorage gives it to the next document only on the
// same origin: a click that sent the page to another one (an admin's
// masquerade link, a sign-in redirect) lost every hit it made. Called from
// `pagehide` the binding never reached the collector; from `beforeunload`
// it does.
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
  // Persistence exists so evidence survives navigation, so it is written
  // when the page leaves. Written after every macrotask that recorded
  // anything, the whole snapshot was serialized again and again: a large
  // instrumented frontend doubled a Playwright suite's time. A page the
  // test closes is read by the collector before it closes.
  if (persistBrowserListenersInstalled)
    return;
  persistBrowserListenersInstalled = true;
  try {
    addEventListener("beforeunload", handOverBrowser);
    // An iframe the page removes (a client-side navigation away from the
    // page that held it, an embed closed) gets no `beforeunload`: what it ran
    // went with it, though the test clicked in it. Its `pagehide` reaches the
    // collector, unlike a top-level document's.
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
// The log
//
// A process that is no page keeps what it reaches as numbers. A test reaches
// hundreds of probes, each for the first time in its attempt: described one by
// one, by name and in full, they were most of what recording a test cost, in
// the tests' processes and in what those wrote.
//
// A log is one attempt's (node:test, AVA, tap, a server), a run's work of no
// attempt, or what a process did since it was last asked, which its runner's
// adapter says whose it was (Mocha, Vitest, Jest). It has a number for each
// probe a context reached, once, in the order they were. The lowest two bits
// say what it is:
//
//   4 * point                                  the point's hit
//   4 * (4 * point + outcome) + 1              what a selection there gave
//   4 * (DECISION_KEYS * decision + key) + 2   a vector of the decision
//   4 * index + 3                              one of the log's own `probes`
//
// `point` and `decision` count through the process's modules (moduleOf), and
// `modules` lists those a log names, by commas: `key point points decision
// decisions`, the first of each it has and how many. What no module numbers is
// described, in `probes`.
//
// `ids` is those numbers as text, written as they come. What runs next is most
// often what is next in the source, so a point is written as how far it is
// from the last one, and a decision from the last decision: 0, -1, 1, -2 as 0,
// 1, 2, 3 (`apart`). A vector's `key` follows its decision's number. Each is in
// base 32, its lowest digit first: `]` to `|` where another follows, `#` to `B`
// for the last, none of which JSON escapes (coverage_report.rs reads them). A
// list of the numbers took three times the bytes, and as long to write as the
// tests had taken to reach what it says.
//
// When and where they were reached is in `marks`, one for each change of
// either: `[position, context, milliseconds]`, from where in the text on, an
// index into `contexts` (a phase, and the request of work no attempt names),
// and the time since the mark before.
const NARROW_DECISION = 6;
// How many vectors a narrow decision has, by its conditions, and one more than
// the largest key of any: a vector's under a leading 1 (recordVector). Written
// out: V8 takes what `**` gives for a fraction, and then so each number made
// with it, an object each.
const NARROW_VECTORS = [2, 6, 18, 54, 162, 486, 1458];
const DECISION_KEYS = 2916;
// An attempt that ends in this process keeps its log until then, and hands it
// to its result. A journal's leaves with every turn. A snapshot's is of no
// attempt, and names none of the requests its work was done for.
function newLog(runId, scope, location, journal) {
  return startTables({
    runId,
    scope,
    location,
    journal,
    // By phase; the background's of a request by the request's context first.
    contextsByPhase: /* @__PURE__ */ new Map(),
    contextsByRequest: journal && scope === void 0 ? /* @__PURE__ */ new WeakMap() : void 0,
    // What a process notes beside its work, as lines (noteServedAttempt).
    notes: "",
    // Which tables these are: a module, a probe or a context knows by it
    // whether it is in them.
    serial: 0,
    modules: void 0,
    probes: void 0,
    contexts: void 0,
    marks: void 0,
    // The text, how much of it there is, and up to where there is room for
    // what one probe adds. The last point and the last decision in it.
    bytes: void 0,
    at: 0,
    room: 0,
    point: 0,
    decision: 0,
    time: 0,
    context: void 0,
    // When the last assertion phase of the test, or of the snapshot's, started.
    phaseAt: 0
  });
}
function startTables(log) {
  log.serial = state.logSerial += 1;
  log.modules = [];
  log.probes = [];
  log.contexts = [];
  log.marks = [];
  // The next log writes over it. A large one's is let go.
  if (log.bytes !== void 0 && log.bytes.length <= 1048576)
    state.spareBytes = log.bytes;
  log.bytes = void 0;
  log.at = 0;
  log.room = 0;
  log.point = 0;
  log.decision = 0;
  log.time = 0;
  log.context = void 0;
  return log;
}
// A module recorded in two logs by turns is listed at each turn.
function tablesOf(log) {
  return { modules: Array.from(new Set(log.modules)).join(","), probes: log.probes, contexts: log.contexts, marks: log.marks, ids: textOf(log) };
}
function textOf({ bytes, at: end }) {
  if (end === 0)
    return "";
  if (latin1Slice !== void 0)
    return latin1Slice.call(bytes, 0, end);
  let text = "";
  for (let at = 0; at < end; at += 8192)
    text += String.fromCharCode.apply(null, bytes.subarray(at, Math.min(at + 8192, end)));
  return text;
}
// A log starts without: most of a server's attempts reach nothing here.
function makeRoom(log) {
  const held = log.bytes;
  if (held === void 0) {
    log.bytes = state.spareBytes === void 0 ? new Uint8Array(4096) : state.spareBytes;
    state.spareBytes = void 0;
  } else {
    log.bytes = new Uint8Array(2 * held.length);
    log.bytes.set(held);
  }
  log.room = log.bytes.length - 16;
}
function apart(distance) {
  return distance < 0 ? -2 * distance - 1 : 2 * distance;
}
function writeNumber(log, number) {
  const bytes = log.bytes;
  while (number > 31) {
    bytes[log.at++] = 93 + number % 32;
    number = floor(number / 32);
  }
  bytes[log.at++] = 35 + number;
}
// Adds a probe's number. The lane writes the same (recordHit, recordVector).
function addNumber(log, number) {
  if (log.at >= log.room)
    makeRoom(log);
  const kind = number % 4;
  const rest = (number - kind) / 4;
  if (kind === 3) {
    writeNumber(log, number);
  } else if (kind === 2) {
    const key = rest % DECISION_KEYS, decision = (rest - key) / DECISION_KEYS;
    writeNumber(log, 4 * apart(decision - log.decision) + 2);
    writeNumber(log, key);
    log.decision = decision;
  } else {
    const outcome = kind * (rest % 4), point = kind === 0 ? rest : (rest - outcome) / 4;
    const from = apart(point - log.point);
    writeNumber(log, kind === 0 ? 4 * from : 4 * (4 * from + outcome) + 1);
    log.point = point;
  }
}
// A probe is recorded once in a context: a record in another context leaves
// that one's epoch on it, and then it is recorded in the first again. What a
// context has recorded is asked only where it can matter: a journal's contexts
// always know (`seen`), as their text has left, and one of an attempt's from
// the first time it is returned to. Its records up to there are one stretch,
// in which no other context's came between.
// An attempt's work in no phase never asks where the report can find its phase
// by the time, so each time counts. In a node:test test there is none to find:
// outside its assertions no phase means just that (coverage_report.rs), and one
// that checks its work in a loop would say all of it again after every check.
function recordedIn(log, context) {
  const seen = /* @__PURE__ */ new Set();
  const bytes = log.bytes;
  const end = log.context === context ? log.at : context.end;
  let { start: at, point, decision } = context;
  const next = () => {
    let number = 0, digit = 1;
    for (; bytes[at] > 92; at += 1, digit *= 32)
      number += (bytes[at] - 93) * digit;
    return number + (bytes[at++] - 35) * digit;
  };
  const distance = (number) => number % 2 === 0 ? number / 2 : -(number + 1) / 2;
  while (at < end) {
    const number = next();
    const kind = number % 4;
    const rest = (number - kind) / 4;
    if (kind === 3) {
      builtinSetAdd.call(seen, log.probes[rest]);
    } else if (kind === 2) {
      decision += distance(rest);
      builtinSetAdd.call(seen, 4 * (DECISION_KEYS * decision + next()) + 2);
    } else {
      const outcome = kind * (rest % 4);
      point += distance(kind === 0 ? rest : (rest - outcome) / 4);
      builtinSetAdd.call(seen, kind === 0 ? 4 * point : 4 * (4 * point + outcome) + 1);
    }
  }
  return seen;
}
// The log of the running code, and its context there. An epoch is one context's,
// but for the phase a runner gives its process and the test it has active,
// which `record` compares as well.
//
// Hundreds of records follow one another in one context of a test. The first
// of them leaves the others a lane: while the epoch is `lane`, a probe of a
// module the log lists goes straight into its text (recordHit, recordVector),
// under the mark that is there. Its time is then the first one's, which serves:
// what a time is read for is the last phase that had started (coverage_report.rs,
// phase_at), and a phase that starts ends the lane (openAssertionPhase). Only
// what is recorded in the millisecond the phase started in can be read as of the
// phase before it, so none begins there. A journal has none: what it is told, it
// writes by the turn.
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
    // Work done while handling a request that named no test -- a webhook a
    // mock server sends -- says so, with the request's number: the report
    // credits it to the test running when it came, and a later request's work
    // belongs to whichever test was running then.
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
    const once = phaseId !== void 0 || scope === void 0 || log === state.snapshot || builtinStartsWith.call(String(scope.workerId), "node:test-");
    // Where its first stretch in the log starts, after which point and which
    // decision, and where that ends.
    context = { described, log: 0, index: 0, start: 0, point: 0, decision: 0, end: 0, once, seen: void 0 };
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
// Records what a probe saw in the context of `epoch`: `number` is a probe of
// `module`, and `known` one that is described instead (describedProbe). Its
// caller has seen that the probe was not the last recorded in this epoch.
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
  const now = timeNow();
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
  addNumber(log, known === void 0 ? number : 4 * known.index + 3);
  if (seen !== void 0) {
    builtinSetAdd.call(seen, name);
  } else if (!log.journal && now > log.phaseAt) {
    open.lane = epoch;
    open.serial = log.serial;
  }
}
// What comes after is of `context`, at `now`.
function markLog(log, context, now) {
  if (log.journal) {
    // Fail closed with the original context: after one transport failure the
    // very next probe re-raises it synchronously.
    if (state.serverTransportFailure)
      throw state.serverTransportFailure;
    if (log.at >= 4096)
      flushJournals();
    if (log.at === 0)
      awaitFlush(log);
  }
  // A clock replaced before Supercov loaded can say anything.
  const time = isSafeInteger(trunc(now)) ? trunc(now) : log.time;
  const position = log.at;
  if (context !== log.context) {
    if (log.context !== void 0)
      log.context.end = position;
    if (context.log !== log.serial) {
      context.log = log.serial;
      context.index = log.contexts.length;
      context.start = position;
      context.point = log.point;
      context.decision = log.decision;
      log.contexts[context.index] = context.described;
    }
  } else if (time === log.time) {
    return;
  }
  log.marks[log.marks.length] = [position, context.index, time - log.time];
  log.time = time;
  log.context = context;
}
// What is kept of a probe no module numbers: the epoch it was last recorded
// in, what a log says of it, and where the last log to say so has that.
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
// Notes, once per test attempt, that this process served a request naming
// it. A request here that names no test is credited by time only among the
// attempts this process served: with a server per worker, the worker's test,
// whatever the other workers run meanwhile.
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
  log.notes += stringify({ type: "served", id: scope.attemptId, timestampMs: timeNow() }) + "\n";
  awaitFlush(log);
}
// Numbers the requests a server handles that name no test.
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
// Whether anything but this copy of the runtime can write of its attempts: a
// process or a server told of one, another copy of the runtime in this
// process, or a clone of the process, which knows what this one did.
function attemptsKnownElsewhere() {
  return runtimeGlobal.__SUPERCOV_HANDED_ON__ || process.env["SUPERCOV_EXECUTION_LOG_SHARD"] !== void 0;
}
// Ends an attempt's log. `inline` asks for its tables, for the attempt's
// result to carry in its own single append; undefined where there is nothing,
// or the attempt's journal has it.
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
  if (log.at === 0)
    return void 0;
  const { path } = log.location;
  // Where another writer has started the attempt's journal, that one's order
  // is kept. A later writer starts it with its own scope, and the report joins
  // it after the result's.
  if (inline && !state.journals.has(path) && !(attemptsKnownElsewhere() && getFs().existsSync(path))) {
    const tables = tablesOf(log);
    startTables(log);
    return { log: tables };
  }
  flushJournals();
  writeLog(log);
  return void 0;
}
// From here on this process keeps what it does as one test's, until it is
// reset: the next one's.
function enableRuntimeSnapshotEvidence() {
  if (state.snapshot !== void 0)
    startTables(state.snapshot);
  state.snapshot = newLog(void 0, void 0, void 0, false);
  closeLog();
  // What was recorded elsewhere until now is not in it.
  renewEpochs();
  state.probeV2Clock.e = Number.NaN;
}
// What it did since then, as a test's record carries it.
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
// The file this process writes a run's work of no attempt to, once it has.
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
function backgroundWriterToken(clone) {
  // V8 seeds each process's `Math.random` from the system, and Node's
  // cryptography takes milliseconds to load. Clones of one process share that
  // state: a remote guest, and a writer that met one, ask the system.
  if (!clone && !process.env["SUPERCOV_EXECUTION_LOG_SHARD"])
    return floor(systemRandom() * 4294967296).toString(16);
  try {
    const crypto = nodeModule("node:crypto");
    if (crypto)
      return crypto.randomBytes(4).toString("hex");
  } catch (e) {
  }
  return floor(systemRandom() * 4294967295).toString(16);
}
// Every writer says, before its first record, that it records the values its
// comparisons, selections and probes see: a writer that does not, a runtime
// older than them, leaves its silence about values unread rather than read as
// "never seen". An attempt's file says its scope there too, and each line
// without one is of the scope of the line before it in the same file.
function writeLog(log) {
  const fs = getFs();
  const text = log.notes + (log.at === 0 ? "" : stringify({ log: tablesOf(log) }) + "\n");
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
// In a container Supercov's `docker` launcher mounts the run's directory
// into, its user (root) owns what it creates there, and the run, outside,
// could not remove what went in it. There each directory made is opened to
// all.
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
// A container Supercov's relay measured says, once, that its evidence could
// be written: one that never does -- a server stopped at its first probe, a
// directory it may not write -- is named when the run ends.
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
  // A pid is not an identity: pool VMs restored from one snapshot run clones
  // of this very process, same pid and same cached shard path, and their
  // appends over a shared mount tear each other's lines. The shard name gets
  // a fresh random token, and an append that finds the file a different size
  // than this writer left it has met a clone: it moves to a new shard.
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
    // A writer's records are read together, by its name.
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
// What a process has recorded and not yet written is lost where it ends
// without an "exit": replaced by another program (`process.execve`, a cache
// front end that hands itself over to the runner's Node), aborted, or ended by
// a signal. `flush` is called before each of these too.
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
    // processStart.cjs has these, where it started the process.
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
  // Sent to the process itself, or to a group it may be in, a signal acts at
  // once, where nothing watches for it.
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
// A suite stops a server it started once that says it is ready, often in the
// middle of the turn that said so, and a signal nothing listens for ends a
// process at once. From the first thing a process has to write, these wait
// until its turn is over: it writes, and ends by the signal.
//
// Node watches a signal for as long as `process` has a listener for it. One of
// Supercov's would be seen: signal-exit ends a process only where all
// listeners are its own, a test counts them, or emits a signal itself. So
// Node's own two functions are asked instead, and `process.emit`, which Node
// calls when a signal it watches comes, is Supercov's while they begin. A
// signal the program listens for already they leave alone, and they stop
// watching once it no longer does: the next thing to write asks again.
//
// A script that never ends its turn is not ended by these signals where it has
// something to write, as where the program listens for them.
var ENDING_SIGNALS = ["SIGTERM", "SIGINT", "SIGHUP", "SIGBREAK"];
function signalWatch() {
  if (runtimeGlobal.__SUPERCOV_SIGNAL_WATCH__ !== void 0)
    return runtimeGlobal.__SUPERCOV_SIGNAL_WATCH__;
  // None in a worker, which no signal reaches, and in Bun.
  let watch = null;
  try {
    // The process itself: Jest gives a test file a copy of it.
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
    // What handles a signal runs in the context that began to watch it: in
    // no test's.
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
// Rust compiled to wasm and measured by the Rust frontend keeps what it ran
// in the module's memory, behind `__supercov_region_<crate>`. When the run
// measures such a crate (SUPERCOV_WASM_REGIONS, or the page flag the
// Playwright fixture sets), every instance the process or page creates is
// remembered, and its regions are taken -- copied and cleared -- at each
// test's edges: what was taken belongs to the test that just ended, or to no
// test. The Rust run reads the takes and credits each to its test.
var WASM_REGION_PREFIX = "__supercov_region_";
function wasmRegionsWanted() {
  if (runtimeGlobal.__SUPERCOV_WASM_REGIONS__ === true)
    return true;
  return typeof process !== "undefined" && process.env != null && process.env.SUPERCOV_WASM_REGIONS === "1";
}
// A strong pass over Rust compiled to wasm: the mutant each instance runs is
// handed to it through its exports (SUPERCOV_WASM_STRONG names the crates'
// directories, `docs/design/mutation-drivers.md`).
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
/** Remember the instances another realm creates too: Jest runs each test file in a context with a `WebAssembly` of its own. */
function registerWasmRealm(realm) {
  if (!runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ || !realm || !realm.WebAssembly)
    return;
  // By the `WebAssembly` itself: a flag on the realm's global would show
  // through in a context that exposes the outer globals, as Jest's does.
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
/**
 * Switches the active mutant on in a wasm instance, as the Rust strong
 * runtime exports it: the mutant's file, relative to its crate's Cargo
 * workspace, written into `__supercov_strong_buffer_<key>`, and its index
 * given to `__supercov_strong_activate_<key>`. A mutant of no crate's (or
 * none) switches every crate's off.
 */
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
/** Every instance the runtime remembers runs the active mutant. */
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
/** Each instrumented crate's region: its header and the pages a probe touched since the last take, then cleared. A region with nothing new is left out, but for the first take, which carries what `cfg!` said of the crate's gates. */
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
/** Write a take, owned by an attempt or by no test, where the Rust run reads it. */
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
      state.wasmFile = directory + "/" + process.pid + "-" + systemRandom().toString(36).slice(2) + ".jsonl";
    fs.appendFileSync(state.wasmFile, JSON.stringify({ owner: attemptId || null, regions }) + "\n");
  } catch (e) {
  }
}
/** The test whose wasm work is being recorded changes: what was recorded until now is the previous owner's. */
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
// A parent may finish the request and stop its forked worker as soon
// as it receives a reply, before the queued microtask runs. Publish the
// worker's pending records before IPC makes its work visible.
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
// An attempt's file, appended to through a descriptor kept open: opening
// and closing it for every turn's lines was most of what a server's first
// hits cost (a Next server renders a page over hundreds of turns). The bytes
// and their order are the same. A file removed since it was opened -- a
// test's fixture clears its attempt's file before the test starts -- is
// opened again, so nothing is written where no one reads it; a descriptor
// that fails is opened again once. Windows cannot remove a file a process
// holds open, so there it is closed after each turn's lines.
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
  // The oldest attempt's file is closed once a server holds more than a few:
  // its test has ended, and what comes later for it opens it again.
  if (descriptors.size >= ATTEMPT_DESCRIPTORS_KEPT)
    closeAttemptDescriptor(fs, descriptors.keys().next().value);
  descriptors.set(path, descriptor);
  try {
    // The header, in each file this process writes to: one cleared since had
    // the first.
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
// A journal is written once per event-loop turn, and on exit and the
// terminating signals. Written one by one, a test's first hits cost lru-cache's
// 10 ms TTL test a write and a stat for each of the 132 in its window, and the
// test missed its deadline under load. A process killed in the middle of a turn
// loses that turn's records.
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
  // One synchronous write per event-loop turn instead of one per probe: a
  // request handler's burst of first-touch records becomes a single append
  // that is still on disk before the process yields past this turn.
  if (!state.serverFlushScheduled) {
    state.serverFlushScheduled = true;
    holdSignals();
    builtinQueueMicrotask(() => {
      state.serverFlushScheduled = false;
      flushJournals();
    });
  }
}
// An attempt's key, made once per scope object: a request's scope is one
// object for all of the request's records.
var attemptKeys = /* @__PURE__ */ new WeakMap();
function cachedAttemptKey(scope) {
  let key = builtinWeakMapGet.call(attemptKeys, scope);
  if (key === void 0) {
    key = attemptKey(scope);
    builtinWeakMapSet.call(attemptKeys, scope, key);
  }
  return key;
}
// The context a parent process gave this one, in SUPERCOV_CONTEXT: read on
// every first hit, and fixed for the process's life. Supercov only ever gives
// it to a child, at spawn, so it is read once per environment object: a
// read of process.env, an interceptor, on every first hit of a large suite's
// tests was the runtime's largest cost. A suite that swaps process.env for
// another object is read again.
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
  // What carries no test is this one's from now on, and what does stays its
  // own: the running code can be either.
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
  const existing = builtinMapGet.call(state.assertionPhases, key);
  if (existing) {
    if (existing.phaseIds == null)
      existing.phaseIds = new Set(existing.phases.filter(phase => phase.kind === "assertion").map(phase => phase.id));
    return existing;
  }
  const created = { counter: 0, phases: [], phaseIds: new Set() };
  builtinMapSet.call(state.assertionPhases, key, created);
  return created;
}
function openAssertionPhase(attempt, scope, operation, source) {
  const phase = {
    id: `${scope.attemptId}:assertion:${++attempt.counter}`,
    kind: "assertion",
    operation,
    ...(source ? { source } : {}),
    startedAtMs: timeNow()
  };
  attempt.phases[attempt.phases.length] = phase;
  builtinSetAdd.call(attempt.phaseIds, phase.id);
  // The records from here on may be this phase's (openLog).
  const open = state.open;
  open.lane = Number.NaN;
  const log = state.snapshot !== void 0 ? state.snapshot : open.log !== void 0 && open.log.scope === scope ? open.log : builtinMapGet.call(state.buffers, cachedAttemptKey(scope));
  if (log !== void 0)
    log.phaseAt = phase.startedAtMs;
  return phase;
}
function finishAssertionPhase(phase, error) {
  phase.endedAtMs = timeNow();
  phase.status = error === void 0 ? "passed" : "failed";
  if (error !== void 0)
    phase.error = error instanceof Error ? error.message : String(error);
}

const INSTRUMENTATION_FRAME = /[\\/]\.supercov[\\/](?:node_modules[\\/])?(?:playwright|nodeTest|vitest|own|runtime|launchSupervisor|nodeAssert|nodeAssertStrict|nodeAssertAdapter|register|processStart|moduleHooks)\.[cm]?js(?::|\))/u;
// A lexical wrapper runs the assertion in a function of its own, so its
// stack had two frames where the author wrote one: the function Supercov
// added, at the assertion, and below the runtime's frames the function the
// author wrote, at the wrapper. Vitest printed both, `:12:35` and `:12:1`.
// They are one frame again: the author's function, where the assertion is.
//
// The runtime's frames are not always one run. `node:assert` called through
// its module is wrapped a second time, so an assertion that fails there has
// frames of the runtime above the added function too, and Node's own frame
// for `AsyncLocalStorage.run` lies among those below it: Mocha printed the
// added function, that frame and the author's function, three for one.
const NODE_FRAME = /^\s*at .*\(?node:internal\//u;
const CARRIER_FRAME = /^\s*at AsyncLocalStorage\.run \(node:internal\//u;
// An error keeps as many frames as `Error.stackTraceLimit` says, ten unless
// someone changed it, counted from where it was made. The runtime's frames
// were counted among them, so the author's own fell off the end: a failed
// `node:assert` under node:test kept the function Supercov added and lost
// the test's, and a test's stack lost the runner's frames below it. While
// the runtime's frames are on the stack there is room for them, and what is
// left when they are taken out is cut to the length the author asked for.
const OWN_ROOM = 24;
function withStackRoom(callback) {
  const limit = Error.stackTraceLimit;
  if (typeof limit !== "number" || !(limit > 0 && limit < Infinity))
    return callback();
  Error.stackTraceLimit = limit + OWN_ROOM;
  try {
    return callback();
  } finally {
    // Unless the code it ran set a limit of its own.
    if (Error.stackTraceLimit === limit + OWN_ROOM)
      Error.stackTraceLimit = limit;
  }
}
function withinStackLimit(lines) {
  const limit = Error.stackTraceLimit;
  if (typeof limit !== "number" || !(limit >= 0 && limit < Infinity))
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
  // The function Supercov added is the frame above a run of the runtime's
  // that ends at a frame of the same file: the author's.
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
    // Both are frames of the author's file, or the error is another's. A name
    // on the added one comes from a source map (Jest names a frame by what is
    // called at its position), and it is the name the author's line would
    // have; the function Supercov added has none of its own.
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
    // Node's frame for running code under Supercov goes with the runtime's
    // frames around it.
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
  // No test is known to be running: a runner Supercov has no adapter in, such
  // as Jest started from another tool's process. The assertion still fails
  // with the frames its author would see.
  if (!scope) {
    // An adapter that makes such an assertion a test's (a node:test file's
    // top level) is told, and the assertion runs as it would have.
    const unscoped = runtimeGlobal.__SUPERCOV_UNSCOPED_ASSERTION__;
    if (typeof unscoped === "function")
      unscoped();
    try {
      return withStackRoom(callback);
    } catch (error) {
      throw cleanInstrumentationStack(error, lexical);
    }
  }
  // A lexically instrumented occurrence is an authored assertion site in its
  // own right, even when it runs inside another assertion's callback: the
  // validator passed to assert.throws is the ordinary case, and its inner
  // assertions are what claim *what* the error says. Skipping every nested
  // phase left those with no passing occurrence, so they could never earn
  // credit however carefully they were mapped.
  //
  // What must still be skipped is the same call seen twice -- the module proxy
  // firing inside the lexical wrapper. That path has no lexical source and
  // arrives as a lazy stack fallback, so the shape of `source` tells them
  // apart without comparing coordinates the transform has moved.
  const nested = context.phaseId && builtinSetHas.call(assertionPhaseState(scope).phaseIds, context.phaseId);
  if (nested && typeof source !== "string")
    return callback();
  // A lexical occurrence already identifies its source. Stack fallback is lazy
  // and qualified so transformed coordinates cannot impersonate original ones.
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
      return promiseOf(result).then((value) => {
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
// Callee binding preserves receiver, getter/evaluation order, spreads and the
// original await/yield placement. Only the matcher call opens the phase.
function bindNodeAssertionPhase(operation, source, target, property = null) {
  const callback = property === null ? target : target[property];
  const receiver = property === null ? undefined : target;
  return (...args) => withNodeAssertionPhase(operation, source, () => Reflect.apply(callback, receiver, args));
}
// withCoverageCarrier for code that runs in place rather than in a callback:
// the carrier holds until the returned function restores what it replaced.
// Opened and restored within one synchronous run, it is what run() does.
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
// The phase withNodeAssertionPhase runs its callback in, opened before a
// TypeScript assertion's operands and closed after its call. The rewrite calls
// the assertion in place because TypeScript narrows nothing into a callback:
// `prior < id` under `if (prior !== undefined)`, an evolving `const ids = []`
// and an `asserts` signature all failed to typecheck once wrapped in one.
function openNodeAssertionPhase(operation, source) {
  var _a8;
  const context = currentRequestContext();
  const scope = context.scope;
  if (!scope)
    return inertAssertionPhase;
  const nested = context.phaseId && builtinSetHas.call(assertionPhaseState(scope).phaseIds, context.phaseId);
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
        return promiseOf(value).then((resolved) => {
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
  // The preload changes a built-in module when the program first asks for it
  // (processStart.cjs).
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
  // (file, args?, options?, callback?): options follow an argument list, or an
  // explicit null or undefined in its place. exec itself calls execFile as
  // (file, options, callback), and that object is the options, not a list.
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
      // An env the caller passed is the child's whole environment -- execa's
      // extendEnv: false keeps the parent's CI out of chalk's fixtures -- so
      // only the carrier joins it. Without one, the child inherits ours.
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
/**
 * Phase ids are minted as `<attemptId>:phase:<n>`, so a phase can be checked
 * against the attempt it claims to belong to without a lookup.
 */
function phaseBelongsToAttempt(phaseId, attemptId) {
  return typeof phaseId === "string" && typeof attemptId === "string" && attemptId.length > 0 && builtinStartsWith.call(phaseId, `${attemptId}:`);
}
function currentPhaseId(context) {
  if (runtimeGlobal.__SUPERCOV_PHASE_ID__)
    return runtimeGlobal.__SUPERCOV_PHASE_ID__;
  if (!isBrowser) {
    // Async work an earlier test started -- a stream, a socket, a timer --
    // keeps that test's context and can run after the next test has begun.
    // Its phase belongs to the earlier attempt, and tagging this test's
    // evidence with it made the whole run unreadable ("unknown frontend phase
    // reference"): axios's HTTP/2 upload tests did it three times in 2,201.
    // Where the process knows which test is running, only that test's phases
    // are honoured; a server process, which learns its test from the request,
    // keeps the carried phase.
    // The fallback active scope carries no phase. A hit outside a request
    // need not build a context object just to read an absent field.
    if (!context)
      return void 0;
    const active = runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__;
    if (context.phaseId && active && !phaseBelongsToAttempt(context.phaseId, active.attemptId))
      return void 0;
    return context.phaseId;
  }
  try {
    // The stored phase is per origin, so in a browser context that outlives
    // its test (a persistent profile shared by a whole worker) it still holds
    // the previous test's last phase when the next test's document loads. A
    // phase from another attempt would tag this test's evidence with a phase
    // it never reported, which the archive rightly rejects; only a phase of
    // the current attempt is honoured.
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
  // Node makes `headers` of a request as it is first read, and a framework
  // may leave them unread, as Fastify does and tests that it does. A request
  // a test made up has no others.
  const raw = value.rawHeaders;
  if (Array.isArray(raw) && typeof raw[0] === "string")
    return {
      get(name) {
        let found;
        for (let at = 0; at < raw.length; at += 2) {
          // One sent more than once is joined as Node joins it.
          if (raw[at].length === name.length && raw[at].toLowerCase() === name)
            found = found === void 0 ? raw[at + 1] : found + (name === "cookie" ? "; " : ", ") + raw[at + 1];
        }
        return found;
      }
    };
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
  // A frame of the app on another of its hosts carries only the cookies
  // made to cross sites.
  const encodedScope = (_a8 = headers.get(COVERAGE_SCOPE_HEADER)) != null ? _a8 : cookies.has(COVERAGE_SCOPE_COOKIE) ? cookies.get(COVERAGE_SCOPE_COOKIE) : cookies.get(COVERAGE_SCOPE_SITE_COOKIE);
  const rawPhaseId = (_b = headers.get(COVERAGE_PHASE_HEADER)) != null ? _b : cookies.has(COVERAGE_PHASE_COOKIE) ? cookies.get(COVERAGE_PHASE_COOKIE) : cookies.get(COVERAGE_PHASE_SITE_COOKIE);
  const scope = decodeCoverageScope(typeof encodedScope === "string" ? encodedScope : void 0);
  // The phase cookie outlives a test in a shared browser context just like
  // the stored phase does (see currentPhaseId); a request carrying a scope
  // and a phase from different attempts keeps the scope and drops the phase.
  const phaseId = typeof rawPhaseId === "string" && rawPhaseId.length > 0 && (!scope || phaseBelongsToAttempt(rawPhaseId, scope.attemptId)) ? rawPhaseId : void 0;
  if (!scope && !phaseId && state.localRequests) {
    const local = state.localRequests.received.get(value);
    if (local && local.scope.mutant)
      enablePerRequestMutants();
    if (local)
      return contextOf(local);
  }
  return contextOf({ scope, phaseId });
}
// Keep connection ownership on the emitter, without changing listener
// identity (removeListener/off and once still see the original callbacks).
if (runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__ == null)
  runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__ = new Map();
const emitterContextMaps = runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__;
const emitterCoverageContexts = emitterContextMaps.get(runtimeInstance) || new WeakMap();
emitterContextMaps.set(runtimeInstance, emitterCoverageContexts);
// The listeners of `emitter` run in `context`, which is as `contextOf` gives
// it, from here on.
function carryContext(emitter, context) {
  const { patchEmit } = emitterCoverageContexts;
  if (patchEmit) patchEmit();
  emitterCoverageContexts.set(emitter, context);
}
if (runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__ == null)
  runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__ = new Set();
const patchedEmitterInstances = runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__;
// Which tests this process served, and when it served a request that named
// none, in the file `register.mjs` named for it: the project files it loaded
// and read are reached by those tests, and a change to one is a change for
// them alone (`tests affected`, `merge`). Its CommonJS modules are noted
// here, once each, as requests come; the loader notes its ES modules.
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
    const now = timeNow();
    if (now - supportNoted.lastUnscoped >= 5) {
      supportNoted.lastUnscoped = now;
      lines.push({ unscoped: now });
    }
  }
  try {
    const moduleBuiltin = nodeModule("node:module");
    const cache = moduleBuiltin && moduleBuiltin._cache;
    const root = process.env.SUPERCOV_PROJECT_ROOT;
    // The in-thread module hooks count every load (moduleHooks.cjs): a
    // cache nothing was loaded into since the last request holds nothing
    // new. Listing a Next server's thousands of keys on every request was
    // the most of its time any of Supercov's code took. Without the count
    // (off-thread hooks), every request looks.
    const loads = runtimeGlobal.__SUPERCOV_MODULE_LOADS__;
    const unchanged = typeof loads === "number" && loads === supportNoted.loads;
    supportNoted.loads = loads;
    if (cache && root && !unchanged) {
      for (const name of Object.keys(cache)) {
        // Each is looked at once, whether it is noted or not.
        if (supportNoted.modules.has(name))
          continue;
        supportNoted.modules.add(name);
        // The copy lives under `.supercov/`: the project root decides.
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
  // Install both hooks before application code loads, but only initialize
  // the HTTP and TLS stacks in workers that actually emit requests.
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
  // The test a request is for, worked out once, from whichever sees it first.
  const requestContexts = new WeakMap();
  const owningRequest = (server, request, response) => {
    if (requestContexts.has(request))
      return requestContexts.get(request);
    let context = emitterCoverageContexts.get(server);
    // HTTP headers establish ownership even when Express/SDK listeners and
    // the server process were created by a shared before hook.
    const incoming = requestCoverageContext(request);
    noteSupport(incoming && incoming.scope);
    if (incoming) context = incoming.scope ? incoming : context != null ? context : currentRequestContext();
    if (incoming && incoming.scope)
      noteServedAttempt(incoming.scope);
    // A request that names no test, to a server no test owns, is numbered:
    // the report credits its work to the test running when it came.
    if (incoming && serverPhaseStorage && !(context && (context.scope || context.phaseId)))
      context = { request: nextUnscopedRequest() };
    // Until its response has finished.
    if (incoming && context && request && typeof request === "object" && response && typeof response.once === "function")
      context = { ...context, [REQUEST_LIFETIME]: requestLifetime(request, response) };
    // Node emits a request's body and its response's events outside the
    // handler's context, so a handler that reads the body -- `req.on('end')`
    // -- ran as no test's. The request and response carry it with them.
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
  // Node publishes every request here before it emits it. An `emit` of the
  // server's own, defined before this patch by a preload that called the
  // emit it found, hid every request from the patch below, and what ran on
  // the request's events -- a page rendered as the response went out --
  // was credited to no test. Nothing hides this channel.
  try {
    const channels = nodeModule("node:diagnostics_channel");
    if (channels && typeof channels.subscribe === "function")
      channels.subscribe("http.server.request.start", (message) => {
        if (message && message.request) {
          if (state.localRequests)
            state.localRequests.accept(message.request);
          owningRequest(message.server, message.request, message.response);
        }
      });
  } catch {}
  // Every event of a process went through this function, a test runner's own
  // among them, and most processes serve no request. It is put in place
  // before the program can make an HTTP server, or else before the first
  // emitter carries a context.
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
        // Most of what a request and its response tell is told by code that
        // runs in their context already.
        if (!context || !serverPhaseStorage || serverPhaseStorage.getStore() === context)
          return Reflect.apply(original, this, arguments);
        return serverPhaseStorage.run(context, withProbeV2Context, context, () => Reflect.apply(original, this, arguments));
      } finally {
        if (event === "close") emitterCoverageContexts.delete(this);
      }
    };
  };
  // Where Node tells of no `import`, waiting for one would load these now.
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

// The context of a request this process is serving, made as it came in
// (`owningRequest`): it carries the request's lifetime.
function servedRequestContext(context) {
  return context !== void 0 && context[REQUEST_LIFETIME] !== void 0 ? context : void 0;
}
// Frameworks also use on("request", value) for options or an array of
// hooks. Only a callable can be invoked in a request's context.
const requestHandlers = /* @__PURE__ */ new WeakMap();
function withRequestPhase(handler, event) {
  if (!serverPhaseStorage || typeof handler !== "function")
    return handler;
  // A handler wrapped while a request was being served -- a route module a
  // framework loads on its first request, as Next.js does -- belongs to no
  // test: that request was one attempt's, and every later request naming no
  // test (a webhook from a mock) ran as that attempt's, in a strong pass with
  // its mutant rather than the one of the test that set the request off.
  const registeredContext = servedRequestContext(serverPhaseStorage.getStore()) ? {} : currentRequestContext();
  const wrapped = function coverageRequestPhase(...args) {
    var _a8, _b;
    const requestContext = args.map((argument) => requestCoverageContext(argument)).find((context2) => context2 !== void 0);
    // An untagged request to a test-owned server must not erase that server's
    // owner. Shared servers have no captured test scope and stay unattributed.
    const inheritedContext = requestContext && requestContext.scope ? {} : registeredContext.scope ? registeredContext : requestContext === void 0 ? currentRequestContext() : {};
    const context = contextOf({
      scope: (_a8 = requestContext == null ? void 0 : requestContext.scope) != null ? _a8 : inheritedContext.scope,
      phaseId: (_b = requestContext == null ? void 0 : requestContext.phaseId) != null ? _b : inheritedContext.phaseId
    });
    if (requestContext !== void 0 && !context.scope)
      context.request = nextUnscopedRequest();
    let lifetime = requestContext !== void 0 ? args.map((argument) => argument && typeof argument === "object" ? argument[REQUEST_LIFETIME] : void 0).find((found) => found !== void 0) : void 0;
    // A framework's own request object -- the web `Request` a Next.js route
    // handler is given -- carries no lifetime, and work the handler left
    // running after the answer (`after()`) stayed the request's. The request
    // being served, whose context the handler is called in, has it.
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
  // Elysia reads the handler's text to decide whether to await a result.
  // Leave the original alone, including when a handler is wrapped twice.
  builtinWeakMapSet.call(requestHandlers, wrapped, builtinWeakMapGet.call(requestHandlers, handler) || handler);
  return wrapped;
}
// Whether a page already recorded `event`, recording it if not. Kept per
// phase, so a first hit looks up its id alone: one key joining the phase, the
// type and the id was built and hashed for every first hit of every test.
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
// The phase eventSeen keys an event under: an event object built without a
// falsy phase (hitEvent, decisionEvent) had none, which is "unscoped".
function phaseEventKey(phaseId) {
  return phaseId ? phaseId : void 0;
}
// An event's fields into the columns, unless it was recorded already; what
// hitEvent or decisionEvent would build of them is what coverageSnapshot
// gives back.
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
// A hit is recorded once per context, as a statement probe's is: selections,
// optional chains, defaults and loops reach here on every evaluation, and
// each built and serialized its record before the transport dropped it as a
// repeat.
function coverageHit(id) {
  const point = isBrowser ? pointSlot(state, id) : describedProbe(state.pointsById, id);
  // NaN where the clock does not say, which no recorded epoch equals.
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
// A point's hit in a page.
function recordPoint(slot, epoch) {
  if (slot.epoch === epoch)
    return;
  slot.epoch = epoch;
  includePoint(state, slot);
  if (recordBrowserEvent("hit", slot.id, void 0, timeNow(), currentPhaseId(void 0), "browser"))
    persistBrowser();
}
// A first hit's event, built as one literal in the order the spread helpers
// gave its keys: they walked every key of three objects for each first hit
// of every statement in every test.
function hitEvent(id, timestampMs, phaseId, environment) {
  return phaseId ? { type: "hit", id, timestampMs, phaseId, environment } : { type: "hit", id, timestampMs, environment };
}
function decisionEvent(id, vector, timestampMs, phaseId, environment) {
  return phaseId ? { type: "decision", id, vector, timestampMs, phaseId, environment } : { type: "decision", id, vector, timestampMs, environment };
}
// A module carries the key of its table of ids, which the manifest holds, and
// how many points and decisions it numbers: evidence names a probe by the key
// and its place, `~p<key>.<place>` or `~d<key>.<place>`, and the report reads
// the id there. A place whose id an earlier place has is named as that one,
// as it was one id: a selection's two short outcomes are one point. Each
// place's first, plus one; zero where the id is its alone.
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
// A key is of a module's file and all its ids. A program can write another
// version of the file whose decisions are in the same places.
function sameWidths(known, widths) {
  let place = 0;
  while (place < widths.length && known[place] === widths[place])
    place += 1;
  return place === widths.length;
}
// What a process keeps of a module's probes, for all of the module's
// evaluations: Vitest evaluates one again for every test file, and so does an
// import with a new query. In the process its points and its decisions have
// numbers of their own, from `point` and `decision` on: a log names them so.
function moduleOf(definition) {
  const { key, points, decisionWidths: widths } = definition;
  const known = builtinMapGet.call(state.modules, key);
  if (known !== void 0 && sameWidths(known.widths, widths))
    return known;
  const decisionFirsts = firstPlaces(widths.length, definition.decisionAliases);
  // A narrow decision's vectors have an epoch each, from its start on, and
  // one with an earlier one's id has that one's. A wide decision's are kept by
  // what they are (state.vectors).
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
    row: `${key} ${state.nextPoint} ${points} ${state.nextDecision} ${widths.length}`,
    // The last log that lists it (record).
    log: 0,
    pointFirsts: firstPlaces(points, definition.pointAliases),
    decisionFirsts,
    // A selection's outcomes -- short falsy, short truthy, right falsy, right
    // truthy -- are four consecutive points per site from the first index.
    selection: definition.selectionPoints ? definition.selectionPoints[0] : 0,
    selections: definition.selectionPoints ? 4 * definition.selectionPoints[1] : 0,
    // The epoch each place was last hit in, and each point by its first place.
    hitEpochs,
    pointEpochs: new Uint32Array(points),
    vectorStarts,
    vectorEpochs,
    // The names of its points and decisions, where a page or a wide decision
    // asks for one.
    pointSlots: [],
    decisionNames: [],
    wideVectors: [],
    // What a probe calls: this module's hit, by place alone. Outside a loop
    // the probe is the call alone and this makes its check, so it stays small
    // enough for V8 to inline where the code is hot. The epoch is NaN wherever
    // the clock is not fast, which no recorded epoch equals.
    hit(index) {
      if (hitEpochs[index] !== clock.e)
        recordHit(module, index);
    },
    // What a decision's outcome calls: this module's end, by decision alone,
    // with its vector and the outcome, which a false one leaves out
    // (`end(3, 1)`, `end(3, 2, 1)`). Nothing is evaluated in a decision used as
    // a value in a tree whose evaluation never reached it: every evaluation
    // evaluates its first condition.
    end(decision, encoded, outcome) {
      const start = vectorStarts[decision];
      if (encoded !== 0 && !(start >= 0 && vectorEpochs[start + encoded * 2 + (outcome ? 1 : 0)] === clock.e))
        recordVector(module, decision, encoded, outcome);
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
// What is kept of a wide decision's vectors, by their numbers, which say the
// same of the first conditions of any width: another version of the file can
// have more of them in that place.
function moduleVectors(module, decision) {
  return module.wideVectors[decision] || (module.wideVectors[decision] = mapIn(state.vectors, `${moduleDecisionName(module, decision)}\0${module.widths[decision]}`));
}
// A function's text is code for somewhere else: a worker or a page made of
// it, another process. No probe has its name there, and Vite's workers and
// tests of the AI SDK's failed on "__scH10 is not defined". A measured
// function tells its text without them. A probe that is a statement of its
// own is left out; any other name of Supercov's becomes what gives back what
// the helper does. Each begins as the name did, with a word: after a line
// without its semicolon a parenthesis would call what that line ends with.
// Two functions of the same text tell the same text. What runs from it is
// not measured.
function rewritesOfTexts() {
  const all = (pattern) => new RegExp(pattern, "g");
  const end = "\\d*(?:_[0-9a-f]{8})?(?![\\w$])";
  const file = `__scF${end}`;
  const giving = (parameters, value) => `Object((${parameters})=>${value})`;
  const nothing = giving("", "0"), second = giving("f,v", "v"), third = giving("f,i,v", "v"), fourth = giving("f,i,k,v", "v");
  const naming = giving("f,i,v,n", "n&&!v.name?Object.defineProperty(v,'name',{value:n,configurable:true}):v");
  const helpers = {
    __proto__: null,
    // No property of theirs is there: no mutant is on, no probe is new.
    C: "Reflect", S: "Reflect", Strong: "Reflect", F: "0",
    H: nothing, K: nothing, E: nothing, DE: nothing, CH: nothing, SelectNextV: nothing, McdcBegin: nothing,
    ParenthesizedAssignmentValue: giving("v", "v"), WithRequestPhase: giving("v", "v"),
    McdcEnd: second, SelectPathV: second, ValueV: second, ResumeV: second, MethodV: second,
    McdcCondition: third, AssignV: third, McdcEndV: fourth, TrackV: fourth,
    DS: naming, SelectNamedRightV: naming,
    CompareV: giving("f,l,r,o", "o===4?l:o===0?l<r:o===1?l<=r:o===2?l>r:l>=r"),
    ArithV: giving("f,l,r,o", `(${probeArithmetic})(l,r,o)`)
  };
  const helper = (name, short, long) => helpers[short || long] || name;
  const thirds = (_, short, long) => `${helpers[short || long] || third}(0,0`;
  const text = "'[^'\\\\]*'|\"[^\"\\\\]*\"";
  return [
    // hit(1);  last === now || hit(1);  frame && end(0, 1);
    [all(`([;{}]|\\*/|//[^\\n]*\\n)(\\s*)(?:(?:(?:1|_scF${end})\\s*&&\\s*|__scS${end}\\[\\d+\\]\\s*===\\s*__scC${end}\\.e\\s*\\|\\|\\s*)?__sc(?:H|K|E|DE|SE)${end}\\([^()]*\\);(\\s*))+`),
      (found, before, space, after, at, whole) => before + (whole[at + found.length] === "}" ? after : space)],
    // if (!entered) hit("case:0"); entered = true; hit(1);
    [all(`if\\s*\\(!(_scSw${end})\\)\\s*__scCH${end}\\([^()]*\\);\\s*\\1\\s*=\\s*true;\\s*(?:__scH${end}\\(\\d+\\);\\s*)*`), ""],
    // ((void end(0, 1)), value)
    [all(`\\(\\(?void __scE${end}\\([^()]*\\)\\)?,\\s*`), "("],
    [all(`__(?:sc(?:H|K|E|DE|CH)|supercov(?:SelectNextV|McdcBegin))${end}\\([^()]*\\)`), "0"],
    // A value without parentheses of its own stands alone.
    [all(`__(?:scOS|supercovSelect(?:Short|Right)V)${end}\\(\\s*${file},\\s*\\d+,\\s*((?!yield\\b)[\\w$.]+|${text})(?:,\\s*\\d+)*\\s*\\)`), "$1"],
    [all(`__scDS${end}\\(\\s*${file},\\s*\\d+,\\s*((?:[^()[\\]{},;\`'"/]|${text})+?|\\{\\s*\\}|\\[\\s*\\])\\s*\\)`), "$1"],
    [all(`${file}\\.none\\b`), "[]"],
    [all(`__supercovStrong${end}\\.a\\s*===\\s*\\d+`), "Reflect.a===0"],
    [all(`__(?:sc(OS|OCE|SE|RV|DS)|supercov(SelectShortV|SelectRightV|SelectNamedRightV|SelectAssignEndV))${end}\\(\\s*${file},\\s*\\d+`), thirds],
    [all(`__supercov()(CompareV|ArithV|AssignV|MethodV|ValueV)${end}\\(\\s*(?:\`[^\`]*\`|${text})`), (name, short, long) => `${helpers[long]}(0`],
    [all(`__(?:sc([A-Z]{1,3})|supercov([A-Z][A-Za-z]*))${end}`), helper]
  ];
}
let textRewrites;
function withoutProbes(text) {
  if (textRewrites === void 0)
    textRewrites = rewritesOfTexts();
  for (let index = 0; index < textRewrites.length; index += 1)
    text = builtinReplace.call(text, textRewrites[index][0], textRewrites[index][1]);
  // Supercov's variables, some of a parameter's or a field's declared around
  // the function: a property of an object that is everywhere stands for one.
  let declared = ",", count = 0;
  builtinReplace.call(text, /\b(?:let|var)\s([^;=(){}]*)/g, (_, names) => {
    declared += `${builtinReplace.call(names, /\s/g, "")},`;
  });
  const names = { __proto__: null };
  return builtinReplace.call(text, /\b_sc(?:Sel|AR|F|V|R|Try|Loop|Sw|Call)\d*(?:_[0-9a-f]{8})?(?![\w$])/g, (name) =>
    names[name] || (names[name] = `${builtinIncludes.call(declared, `,${name},`) ? "" : "Reflect."}_sc${count++}`));
}
const toldTexts = /* @__PURE__ */ new WeakMap();
const tellingRealms = /* @__PURE__ */ new WeakSet();
// `made` is an object of the realm whose code is loading: this one, or that
// of a Jest test, a page or an edge function in this process.
function tellTexts(made) {
  try {
    const functions = getPrototypeOf(getPrototypeOf(made).constructor);
    if (builtinWeakSetHas.call(tellingRealms, functions))
      return;
    builtinWeakSetAdd.call(tellingRealms, functions);
    const native = functions.toString;
    const { toString } = {
      toString() {
        const original = builtinWeakMapGet.call(requestHandlers, this) || this;
        const text = apply(native, original === toString ? native : original, []);
        if (!builtinIncludes.call(text, "__s"))
          return text;
        let told = builtinWeakMapGet.call(toldTexts, this);
        if (told === void 0) {
          told = withoutProbes(text);
          builtinWeakMapSet.call(toldTexts, this, told);
        }
        return told;
      }
    };
    defineProperty(functions, "toString", { __proto__: null, value: toString, writable: true, enumerable: false, configurable: true });
  } catch {
  }
}
function registerProbeV2(definition) {
  var _a8, _b;
  tellTexts(definition);
  const module = moduleOf(definition);
  // One for each evaluation, with what its code reads.
  const file = {
    module,
    clock: state.probeV2Clock,
    hitEpochs: module.hitEpochs,
    hit: module.hit,
    end: module.end,
    pendingDefaults: new Uint32Array(definition.defaultCount || 0),
    // For each tree of more than two leaves: what selectEndV2 and
    // selectNextV2 read.
    selectionTrees: definition.selectionTrees,
    none: optionalCallEmptySpread
  };
  // The module registering is loading until its top level ends: see trackV2.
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
// Every repeat of a probe in the same context ends at the first check, so it
// stays small enough for V8 to inline into the instrumented function; the
// rest runs once per context. minimatch's backtracking guard test needs a
// pathological match inside a second, and the full body in every call put it
// at ten times the uninstrumented time.
function coverageHitV2(file, index) {
  if (file.hitEpochs[index] !== file.clock.e)
    recordHit(file.module, index);
}
// Whether the log can list `module`, the first of whose probes this is in it,
// and leave the lane open: a test reaches each module it uses for the first
// time once, and most of those in the lane of the one before.
function joinsLane(open, module) {
  const log = open.log;
  // What an epoch does not say of its context (record).
  if (open.serial !== log.serial || open.given !== runtimeGlobal.__SUPERCOV_PHASE_ID__ || open.active !== runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__)
    return false;
  module.log = log.serial;
  log.modules[log.modules.length] = module.row;
  return true;
}
// The record a module's hit makes. It is one function, with all it does
// written out, so that V8's optimizing compiler never inlines it: that takes
// none of more than 460 bytes of bytecode. A hot hit was once compiled with
// the record inlined into it, and V8 then weighed inlining the hit at that
// compiled size (42 bytes of bytecode, 803 inlined): over its limit, so no
// hot caller inlined it. In Excalidraw's woff2 glue that left 600 million
// hits as calls, 2 s of one worker's time. The same goes for recordVector.
function recordHit(module, index) {
  const open = state.open, log = open.log;
  // The lane of the test that is running (openLog), as addNumber writes it. A
  // process has fewer than 2^27 points: each takes eight bytes of epochs.
  if (open.lane === state.probeV2Clock.e && module.pointFirsts[index] === 0 && (open.serial === module.log || joinsLane(open, module))) {
    if (log.at >= log.room)
      makeRoom(log);
    const bytes = log.bytes, point = module.point + index, selection = index - module.selection, distance = point - log.point;
    let at = log.at, number = distance < 0 ? -8 * distance - 4 : 8 * distance;
    module.hitEpochs[index] = open.lane;
    log.point = point;
    while (number > 31) {
      bytes[at++] = 93 + (number & 31);
      number >>>= 5;
    }
    bytes[at++] = 35 + number;
    if (selection >= 0 && selection < module.selections)
      bytes[at++] = 36 + 4 * (selection & 3);
    log.at = at;
    return;
  }
  const epoch = contextEpoch();
  const hitEpochs = module.hitEpochs;
  // Undefined where the module has no such place.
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
  if (!isSafeInteger(conditionCount) || conditionCount < 0 || conditionCount > 32 || !isSafeInteger(encoded) || encoded < 0)
    return void 0;
  const values = [];
  let remaining = encoded;
  for (let index = 0; index < conditionCount; index += 1) {
    const digit = remaining % 3;
    values[index] = digit === 0 ? null : digit === 2;
    remaining = floor(remaining / 3);
  }
  return remaining === 0 ? { values, outcome } : void 0;
}
function mcdcEndV2(file, decision, encoded, value) {
  file.end(decision, encoded, value);
  return value;
}
function recordVector(module, decision, encoded, value) {
  const open = state.open, log = open.log;
  const width = module.widths[decision];
  const outcome = Boolean(value);
  const vector = encoded * 2 + (outcome ? 1 : 0);
  const narrow = width <= NARROW_DECISION;
  if (narrow && open.lane === state.probeV2Clock.e && encoded >>> 0 === encoded && vector < NARROW_VECTORS[width] && (open.serial === module.log || joinsLane(open, module))) {
    if (log.at >= log.room)
      makeRoom(log);
    const bytes = log.bytes, first = module.decisionFirsts[decision];
    const named = module.decision + (first === 0 ? decision : first - 1), distance = named - log.decision;
    let at = log.at, number = (distance < 0 ? -8 * distance - 4 : 8 * distance) + 2, key = NARROW_VECTORS[width] + vector;
    module.vectorEpochs[module.vectorStarts[decision] + vector] = open.lane;
    log.decision = named;
    while (number > 31) {
      bytes[at++] = 93 + (number & 31);
      number >>>= 5;
    }
    bytes[at++] = 35 + number;
    while (key > 31) {
      bytes[at++] = 93 + (key & 31);
      key >>>= 5;
    }
    bytes[at++] = 35 + key;
    log.at = at;
    return;
  }
  if (width === void 0 || !isSafeInteger(encoded) || encoded < 0)
    return;
  // A short decision has a bounded set of vectors: this one's epoch, and its
  // key under a leading 1.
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
// A selection's outcome in a page, by the name of its point that was hit,
// whose branch the report reads from the point's id.
function recordLogicalOutcome(point, outcome) {
  const vectors = mapIn(state.logicals, point);
  const key = selectionOutcomeKeys[outcome];
  if (!builtinMapHas.call(vectors, key)) {
    builtinMapSet.call(vectors, key, { right: outcome >= 2, truthy: (outcome & 1) === 1 });
    workerEvidenceChanged();
  }
}
// A JSX expression container has nowhere to put a statement and cannot hold a
// bare comma operator, so a rendered expression carries its probe as a call
// that returns the value through. It records after the value evaluates: an
// expression that throws is reported unevaluated rather than covered.
// `a < b` (op 0), `a <= b` (1), `a > b` (2), `a >= b` (3). The operands were
// evaluated once, by the program, before this call; the relation is read
// from them only when both are primitives of one kind or both Dates, which
// no user code can observe, and the comparison itself runs once as written.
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
// Op 4: an equality the program evaluated as the argument; its value is
// recorded as "true" or "false" and handed back.
function compareV2(site, left, right, op) {
  const result = op === 4 ? left : op === 0 ? left < right : op === 1 ? left <= right : op === 2 ? left > right : left >= right;
  try {
    recordProbeOutcome(site, op === 4 ? result ? "true" : "false" : compareRelation(left, right));
  } catch {
  }
  return result;
}
// The mutants' probes (on unless SUPERCOV_MUTANTS=0). Each helper gets the
// values the program computed, does the program's own operation or
// call once, and records whether Stryker's replacement would have given a
// different value ("differs"), the same one ("same"), or cannot be told
// ("unknown"), under the site's id in the comparison records. Counterparts
// are computed only by built-ins on primitives (or on verified built-in
// arrays, strings, dates and Math), so no user code runs an extra time.
// Every repeat in the same context ends at the first check, as a hit's does:
// a snapshot keeps each outcome once per test, a process writing records
// once per context, and the report reads those as it reads a snapshot's.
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
// + - * / % << >> & | ; Stryker's replacement of each: - + / * * >> << | &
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
  // `+` with a string operand gives a string, and `-` always a number (and
  // the reverse): they differ, whatever the operands. Working the other out
  // would also turn a string the program builds by `+` (which V8 keeps as a
  // rope) flat at every step: a path built a segment at a time copied every
  // prefix of itself, and dot-prop's test of 100,000 levels ran out of memory.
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
// `x op= value`: `current` is x as the assignment read it, before `value`.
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
// A concise arrow's value: Stryker's mutant returns undefined.
function valueV2(site, value) {
  try {
    recordProbeOutcome(site, value === void 0 ? "undefined" : "defined");
  } catch {
  }
  return value;
}
// Module-level values (docs/design/strong-mutation.md, "Module-level
// values"). An object or array literal a module's top level makes, holding a
// module-level mutant, is read through a proxy: each read is a hit of a point
// of the literal -- one for any read, one for each key a mutant is under --
// credited as every hit is, to the test whose work read it. A read while a
// module loads is a hit of the literal's other points, its escapes: what that
// read took (a copy, a lookup table built from it) outlives the read, and the
// plan then takes every test that loaded the module, as without the proxies.
// The state is on the global object, so copies of this runtime in one realm
// agree on whether a module is loading.
const valueReadStateKey = Symbol.for("supercov.valueReads");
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
// A module is loading from its registration, the first thing its code does,
// to the end of its top level, where it calls its file's `loaded()`. One that
// throws there never gets to it: no module is loading once the code that
// loaded it gives up the thread, as module graphs evaluate synchronously, and
// the first microtask after runs once they are done. A module's top-level
// await gives it up too, and `resumeV2` marks it loading again where it
// resumes.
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
  if (builtinQueueMicrotask !== void 0)
    builtinQueueMicrotask(reset);
  else
    promiseOf().then(reset);
}
function resumeV2(file, value) {
  try {
    markModuleLoading(file);
  } catch {
  }
  return value;
}
// `file`'s points from `base`: any read, any read while loading, then a read
// and a read while loading for each of `keys`.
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
// structuredClone refuses a proxy. A value the program clones, which holds
// a tracked literal, is cloned as a copy read through it: every value the
// clone holds is read, as the clone reads it without the proxies.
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
// Strong mutation (mutant schemata). A file instrumented in strong mode has
// every listed mutant behind a switch and reads one record from here when
// it loads, `strongSlot(file, {})`, with `file` its path from the project root
// as mutants.json keys it and an object of its realm (`tellTexts`). Each switch reads the record's `a`, the index of
// the active mutant in the file's list (-1 for none), every time it is
// evaluated, and the active mutant's branch calls `h()`, which counts its
// evaluations and throws MutantTimeoutError past the limit, so a loop the
// mutant made endless ends where it runs. The state is kept on the global
// object, so copies of this runtime in one realm agree on it.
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
// SUPERCOV_MUTANT_HIT_LIMIT: how often the active mutant may be evaluated in
// a process before its switch throws (docs/design/mutation-drivers.md).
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
// `file#index`, or `-` for no mutant: what a strong pass's attempt names in
// its scope, and what SUPERCOV_ACTIVE_MUTANT names for a whole process.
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
// The mutant of the attempt whose request is being served: a strong pass of
// browser tests gives each attempt its own mutant in its scope, which comes
// with every request the attempt sends and stays with the request's work.
// `undefined` outside any such attempt's work: the process's own mutant
// applies there.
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
// Each switch reads the slot's `a`. Where requests carry their own mutants
// it is read from the request being served, so one server runs several
// attempts' mutants at once; everywhere else it is a plain value, as cheap
// as a switch can be.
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
// A mutant evaluated past the limit: a loop it made endless. The process
// says so where the strong pass reads it (SUPERCOV_STRONG_RESULTS beside),
// since the error may never reach a test.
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
// An attempt's own mutant ran here, in work one of its requests set off: the
// pass trusts a survivor of a shared server only where an attempt of it ran
// it (playwrightStrongReporter.mjs). A mutant its candidates reached when
// measured, which none of its attempts ran, ran where the request's switch
// never reached; it runs again alone, with the server started with it.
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
// A process started with a mutant switched on everywhere, in a round where
// each Playwright invocation runs one mutant of its own (its runner set
// SUPERCOV_ACTIVE_MUTANT for the processes it starts, the app's server among
// them): the mutant ran here, in a process that is neither the runner nor
// one of its workers. The round trusts a survivor only where its own server
// ran it.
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
function strongSlot(file, made) {
  tellTexts(made);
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
// A process a strong pass starts with a mutant switched on everywhere
// (SUPERCOV_ACTIVE_MUTANT=<file>#<index>: a server whose module-level code
// or background work the mutant changes), or a child started for one
// attempt's work, whose context names the attempt's mutant.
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
// Undefined where the engine has none of that name.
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
// Stryker's swaps (StrykerJS 10.1.1); a name it removes has none.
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
// The callback the program passed, called exactly as the built-in calls it;
// the wrapper only reads what it returned.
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
// `pure` is a copy of a some/every callback the instrumenter found pure
// (pure_callback: no calls, no writes, only its parameters' properties), without
// the program's probes: where the call stopped at the first of several
// elements, the probe runs it through the other method to decide.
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
      // Removing filter or slice gives back the receiver. A copy can be
      // changed independently even when every element was kept. A custom
      // species can return the receiver itself and have side effects.
      if (name === "filter") recordProbeOutcome(site, result !== receiver ? "differs" : "unknown");
      else if (name === "some" || name === "every") {
        // some stops at its first truthy outcome, every at its first falsy
        // one; the other method's value follows from the outcomes seen,
        // except when it stopped at the first element of several.
        const stoppedEarly = name === "some" ? result : !result;
        let outcome;
        if (calls === 0) outcome = "differs";
        else if (!stoppedEarly) outcome = "same";
        else if (calls > 1) outcome = "differs";
        else if (lastIndex === length - 1) outcome = "same";
        else if (typeof pure === "function") {
          // A throw from the copy (a property of null) is no answer.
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
// `receiver.name(...)` as `methodV2(site, receiver, "name", arrow).name(...)`.
// For a built-in receiver whose method is the built-in, the stand-in makes
// the program's one call itself and compares Stryker's replacement; any
// other receiver comes back unchanged and the call is the program's own.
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
// `a || b` (kind 0), `a && b` (1), `a ?? b` (2), with the program's own
// operator between the two calls: the left operand records its short outcome
// when it decides the result -- truthy, falsy, present -- and the right one
// whether it came out truthy. The outcomes are the selection's four points.
function selectShortV2(file, first, value, kind) {
  if (kind === 0 ? value : kind === 1 ? !value : value !== null && value !== void 0)
    coverageHitV2(file, value ? first + 1 : first);
  return value;
}
function selectRightV2(file, first, value) {
  coverageHitV2(file, value ? first + 3 : first + 2);
  return value;
}
// A leaf of nested selections, `(a && b) || c`: the program's operators stay
// between the leaves, so a coverage tool the tests run flattens them into the
// one branch it reads without Supercov. Each step after the value names a
// selection above the leaf, nearest first, as `first * 4 + code`: code 3 when
// the leaf is on its right side, which records that side's outcome, and the
// operator's kind (0 `||`, 1 `&&`, 2 `??`) when on its left, which records the
// short outcome when the value decides it; otherwise the selection goes on to
// its right side, and the leaf decides nothing further up.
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
// A selection tree whose leaves stay the program's own expressions: each is
// the last operand of a comma that names it in the site's frame, so a type
// checker reading the instrumented copy narrows through `a && a.b` as it does
// in the source, and the tree's value is recorded here, once, for the leaf
// that produced it. What a leaf before the last decided on the way is known
// from where evaluation went next, and is recorded there as plain hits.
// Two leaves: the left one is last only when it decided the result.
function selectEnd2V2(file, first, value, right) {
  coverageHitV2(file, first + (right ? 2 : 0) + (value ? 1 : 0));
  return value;
}
// More: the leaf's steps, the ones selectPathV2 takes as arguments, come from
// the file's table, whose entry for a tree is `[steps of each leaf, for each
// leaf the points each leaf before it has decided by then]`.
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
// Where one of several leaves can come before a leaf, the frame says which.
// Written out in the program as a choice, it would be a branch of the user's
// line to a coverage tool the tests run.
function selectNextV2(file, tree, from, to) {
  const points = file.selectionTrees[tree][1][to][from];
  if (points)
    for (let index = 0; index < points.length; index += 1)
      coverageHitV2(file, points[index]);
}
// `x ||= y`, `x &&= y`, `x ??= y` keep their operator and their single
// evaluation of the target: the right side goes through selectRightV2 (or the
// named form, for an anonymous function the assignment would have named), and
// a site temporary set to 1 after it tells the end whether the assignment was
// skipped, which is then the short outcome for the value the target kept.
function selectNamedRightV2(file, first, value, inferredName) {
  coverageHitV2(file, value ? first + 3 : first + 2);
  return applyInferredName(value, inferredName);
}
function selectAssignEndV2(file, first, value, right) {
  if (!right)
    coverageHitV2(file, value ? first + 1 : first);
  return value;
}
// `object?.member`: the short and continued outcomes are two V2 points.
// Whether the previous optional link of the chain being evaluated cut it
// short. In `a?.b?.c` the object of `?.c` is undefined when `a` is, though
// `?.c` never ran: `?.b` says so here and `?.c` records nothing. `links` has
// 1 when an earlier link of the chain runs first and 2 when a later one
// follows. Every link with a later one writes this and that later one reads
// and clears it, so code run in between -- a getter, a call -- that
// evaluates chains of its own leaves it as it found it. 4 means the earlier
// link is an optional call, whose frame `call` is 2 only if it went ahead.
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
// Spread into an optional call's arguments to mark that the call went ahead:
// it yields nothing, and allocates nothing per call.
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
// The site's state, read after the chain: 0 not reached, 1 reached and
// short-circuited, 2 called. Short and continued are two V2 points.
function optionalCallEndV2(file, first, value, state) {
  if (state)
    coverageHitV2(file, state === 2 ? first + 1 : first);
  return value;
}
// A default used is counted, in a slot of the file's typed array, until its
// function's body begins and records which of the two points it was. The
// slots were a Map keyed by the default's id: lru-cache's set and get
// destructure options with defaults, and the Map and the two calls behind
// each were a third of a hot loop.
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
// A leading ternary 1 preserves unevaluated trailing conditions. The
// outcome is the low bit. Through width 30 the whole key is exact in a
// Number. Wider vectors and browser storage keep text keys.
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
// A decision's vector in a page.
function recordDecision(id, vector) {
  let decision = builtinMapGet.call(state.decisions, id);
  if (decision === void 0) {
    decision = { id, vectors: /* @__PURE__ */ new Map() };
    builtinMapSet.call(state.decisions, id, decision);
  }
  const key = vectorKey(vector);
  builtinMapSet.call(decision.vectors, key, vector);
  if (recordBrowserEvent("decision", id, vector, timeNow(), currentPhaseId(void 0), "browser", key))
    persistBrowser();
}
// All that is exported below, by the same names, where no `import` reaches: the
// files of a program, and Supercov's own that Node loads as CommonJS (`part` in
// processStart.cjs).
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
  defineProperty(process, "__SUPERCOV_DIRECT_RUNTIME__", { ...unlisted, value: directRuntimeApi });
export {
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
