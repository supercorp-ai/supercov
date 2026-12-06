var __defProp = Object.defineProperty;
var __getOwnPropSymbols = Object.getOwnPropertySymbols;
var __hasOwnProp = Object.prototype.hasOwnProperty;
var __propIsEnum = Object.prototype.propertyIsEnumerable;
// The runtime runs inside the application under test, and its tests may
// pollute Object.prototype on purpose: axios's set `Object.prototype.get`, and
// a descriptor that inherits `get` makes defineProperty throw "Getter must be a
// function", failing tests that pass without Supercov. Every descriptor here has
// no prototype, and spreading copies values rather than descriptors.
var __defNormalProp = (obj, key, value) => key in obj ? __defProp(obj, key, { __proto__: null, enumerable: true, configurable: true, writable: true, value }) : obj[key] = value;
var __spreadValues = (a, b) => {
  for (var prop in b || (b = {}))
    if (__hasOwnProp.call(b, prop))
      __defNormalProp(a, prop, b[prop]);
  if (__getOwnPropSymbols)
    for (var prop of __getOwnPropSymbols(b)) {
      if (__propIsEnum.call(b, prop))
        __defNormalProp(a, prop, b[prop]);
    }
  return a;
};
var __spreadProps = (a, b) => __spreadValues(a, b);

// Buffer as it was when Supercov loaded. Tests replace globals -- axios's set
// `globalThis.Buffer = undefined` to check it copes -- and the runtime runs
// inside those tests; it must not fail where the application does not.
var capturedBuffer = typeof Buffer === "undefined" ? void 0 : Buffer;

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
    return __spreadValues({
      version: 1,
      runId,
      workerId,
      testId: testId2,
      testKey,
      retry,
      attemptId
    }, mutant !== null ? { mutant } : {});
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
function serverRunEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
  return `${root.replace(/\/+$/, "")}/${pathComponent(runId)}`;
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
var runtimeGlobal = globalThis;
// Supercov keeps its state on globals, some first set while a test runs
// (the test's id, an async scope). A suite that checks for globals its tests
// add (Mocha's --check-leaks) lists the global object's enumerable keys, so
// each is made here, before any test, and never enumerable.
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
  "__SUPERCOV_CAPTURE__",
  "__SUPERCOV_CHILD_PATCHED__",
  "__SUPERCOV_COLUMNS_SNAPSHOT__",
  "__SUPERCOV_COMPACT_SNAPSHOT__",
  "__SUPERCOV_COVERAGE_SNAPSHOT__",
  "__SUPERCOV_DIRECT_RUNTIME__",
  "__SUPERCOV_EMITTER_CONTEXT_MAPS__",
  "__SUPERCOV_EMITTER_PATCHED_INSTANCES__",
  "__SUPERCOV_FETCH_PATCHED__",
  "__SUPERCOV_MCDC_SNAPSHOT__",
  "__SUPERCOV_MCDC_STATES__",
  "__SUPERCOV_MCDC_TEST_ID__",
  "__SUPERCOV_MODULE_LOADS__",
  "__SUPERCOV_PHASE_ID__",
  "__SUPERCOV_RESET__",
  "__SUPERCOV_SERVER_PHASE_STORAGES__",
  "__SUPERCOV_TERMINATION_FLUSHERS__",
  "__SUPERCOV_TERMINATION_INSTALLED__",
  "__SUPERCOV_WASM_REGIONS__",
  "__SUPERCOV_WASM_REGISTRY__",
  "__SUPERCOV_WASM_STRONG__",
  "__SUPERCOV_WORKER_EVIDENCE__",
  "__SUPERCOV_WORKER_TOKEN__",
]) {
  if (!Object.prototype.hasOwnProperty.call(runtimeGlobal, name))
    Object.defineProperty(runtimeGlobal, name, { value: void 0, writable: true, configurable: true, enumerable: false });
}
var runtimeInstanceToken = "__SUPERCOV_RUNTIME_INSTANCE__";
var runtimeInstance = runtimeInstanceToken === "__SUPERCOV_RUNTIME_INSTANCE__" ? "application" : runtimeInstanceToken;
var _a;
var isBrowser = !(typeof process !== "undefined" && typeof ((_a = process.versions) == null ? void 0 : _a.node) === "string");
var _a2;
var testId = (_a2 = runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _a2 : "unscoped";
var storageKey = "__supercov_coverage_" + testId;
var phaseStorageKey = "__supercov_phase";
var pendingDefaults = /* @__PURE__ */ new Map();
function vectorKey(vector) {
  return vector.values.map((value) => value === null ? "-" : value ? "T" : "F").join("") + ":" + (vector.outcome ? "T" : "F");
}
function getFs() {
  if (isBrowser || typeof process === "undefined")
    return void 0;
  try {
    const getBuiltinModule = process.getBuiltinModule;
    return getBuiltinModule == null ? void 0 : getBuiltinModule("node:fs");
  } catch (e) {
    return void 0;
  }
}
function emptyEventLog() {
  return { type: [], id: [], vector: [], timestampMs: [], phaseId: [], environment: [] };
}
// The events as they were recorded, each the object hitEvent or
// decisionEvent built, in their key order.
function eventObjects(log) {
  const events = new Array(log.id.length);
  for (let position = 0; position < events.length; position += 1) {
    const phaseId = log.phaseId[position];
    events[position] = log.type[position] === "hit" ? hitEvent(log.id[position], log.timestampMs[position], phaseId, log.environment[position]) : decisionEvent(log.id[position], log.vector[position], log.timestampMs[position], phaseId, log.environment[position]);
  }
  return events;
}
function createState() {
  var _a8, _b, _c, _d;
  const state2 = {
    decisions: /* @__PURE__ */ new Map(),
    hits: /* @__PURE__ */ new Set(),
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
    // Each relation maps to the epoch a process writing records last wrote
    // it in (0 where none did): see noteValue.
    comparisons: /* @__PURE__ */ new Map(),
    // Per logical selection, outside a snapshot: each outcome's epoch, as
    // for comparisons.
    logicalEpochs: /* @__PURE__ */ new Map(),
    // The events already recorded, by phase: a hit by its id, anything else
    // by its type and what tells it apart (eventSeen).
    eventKeys: /* @__PURE__ */ new Map(),
    bufferedAttempts: /* @__PURE__ */ new Set(),
    serverBuffers: /* @__PURE__ */ new Map(),
    // The records written for each attempt, by attempt (attemptKey): a hit's
    // by its phase and then its id, any other by its serverRecordKey. One key
    // joining them all was built and hashed for every record.
    persistedServerRecords: /* @__PURE__ */ new Map(),
    backgroundBuffers: /* @__PURE__ */ new Map(),
    backgroundWriters: /* @__PURE__ */ new Map(),
    backgroundShardSizes: /* @__PURE__ */ new Map(),
    backgroundDescriptors: /* @__PURE__ */ new Map(),
    pendingBackgroundAppends: /* @__PURE__ */ new Map(),
    backgroundSequence: 0,
    runtimeSnapshots: false,
    assertionPhases: /* @__PURE__ */ new Map(),
    // Each registered file, held weakly where the engine can: only the
    // epochs' wrap below reads them, to clear what live files remember.
    probeV2Files: /* @__PURE__ */ new Set(),
    probeV2FilesSweepAt: 1024,
    // `e` is the epoch: every statement probe reads it by name, and a
    // minifier keeps a property's name, so it is one letter in every bundle.
    probeV2Clock: { e: Number.NaN, fast: false },
    probeV2ContextEpochs: /* @__PURE__ */ new Map(),
    probeV2NextEpoch: 1,
    probeV2HookInstalled: false,
    pendingServerAppends: /* @__PURE__ */ new Map(),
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
      state2.hits.add(id);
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
    const getBuiltinModule = process.getBuiltinModule;
    const AsyncLocalStorage = (_a8 = getBuiltinModule == null ? void 0 : getBuiltinModule("node:async_hooks")) == null ? void 0 : _a8.AsyncLocalStorage;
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
  const answer = () => queueMicrotask(() => {
    lifetime.answered = true;
  });
  for (const event of ["finish", "close"])
    response.once(event, answer);
  return lifetime;
}
function probeV2ContextKey(context) {
  var _a8, _b;
  const phase = (_a8 = context.phaseId) != null ? _a8 : "unscoped";
  if (!context.scope) {
    const runId = typeof process !== "undefined" ? process.env["SUPERCOV_RUN_ID"] : void 0;
    return `background\0${(_b = runId != null ? runId : runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _b : testId}\0${phase}`;
  }
  return `scope\0${attemptKey(context.scope)}\0${phase}`;
}
function activateProbeV2Key(key, force = false) {
  let epoch = force ? void 0 : builtinMapGet.call(state.probeV2ContextEpochs, key);
  if (epoch === void 0) {
    state.probeV2NextEpoch += 1;
    if (state.probeV2NextEpoch >= 4294967295) {
      state.probeV2NextEpoch = 1;
      state.probeV2ContextEpochs.clear();
      state.probeV2EpochGeneration = (state.probeV2EpochGeneration || 0) + 1;
      for (const held of state.probeV2Files) {
        const file = typeof held.deref === "function" ? held.deref() : held;
        if (file === void 0)
          continue;
        file.hitEpochs.fill(0);
        for (const vectors of file.decisionEpochs) {
          if (vectors.size === void 0)
            vectors.fill(0);
          else
            vectors.clear();
        }
      }
      for (const outcomes of state.comparisons.values()) {
        for (const outcome of outcomes.keys())
          outcomes.set(outcome, 0);
      }
      state.logicalEpochs.clear();
    }
    epoch = state.probeV2NextEpoch;
    builtinMapSet.call(state.probeV2ContextEpochs, key, epoch);
  }
  state.probeV2Clock.e = epoch;
  return epoch;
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
function activateProbeV2Context(context) {
  // What a request left running after its answer is no request's: only its
  // lifetime changes once the context is made, and is looked at first.
  if (answered(context))
    context = emptyProbeV2Context;
  // Work no request owns is keyed by the test running when it runs, which
  // changes under the same context: only a request's context keeps its epoch.
  if (!context.scope)
    return activateProbeV2Key(probeV2ContextKey(context));
  if (state.probeV2ContextEpochCache === void 0) {
    state.probeV2ContextEpochCache = /* @__PURE__ */ new WeakMap();
    state.probeV2EpochGeneration = 0;
  }
  const cached = builtinWeakMapGet.call(state.probeV2ContextEpochCache, context);
  if (cached !== void 0 && cached.generation === state.probeV2EpochGeneration) {
    state.probeV2Clock.e = cached.epoch;
    return cached.epoch;
  }
  const epoch = activateProbeV2Key(probeV2ContextKey(context));
  builtinWeakMapSet.call(state.probeV2ContextEpochCache, context, { generation: state.probeV2EpochGeneration, epoch });
  return epoch;
}
// While the speed benchmark times a run: how often a server's async hook ran
// and how often a probe then had to work out its context, said once when the
// process ends.
var serverTiming = !isBrowser && typeof process !== "undefined" && process.env && process.env["SUPERCOV_PHASE_TIMING"] === "1" ? { asyncHookCallbacks: 0, contextResolutions: 0 } : void 0;
if (serverTiming) {
  try {
    process.once("exit", () => {
      if (serverTiming.asyncHookCallbacks || serverTiming.contextResolutions)
        process.stderr.write(`[supercov-timing] server ${process.pid} asyncHookCallbacks=${serverTiming.asyncHookCallbacks} contextResolutions=${serverTiming.contextResolutions}\n`);
    });
  } catch (e) {
  }
}
// The context the async hook leaves to a callback's first probe: the
// request's store, or else the one the environment carries.
function resolveProbeV2Epoch() {
  var _a8, _b;
  if (serverTiming)
    serverTiming.contextResolutions += 1;
  return activateProbeV2Context((_b = (_a8 = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore()) != null ? _a8 : environmentRequestContext()) != null ? _b : emptyProbeV2Context);
}
// A statement probe trusts the clock's epoch with no check of `fast`: while
// the clock is not fast -- no async hook keeps it -- its epoch is NaN wherever
// instrumented code can run, which no recorded epoch equals, so every probe
// takes the slow path and works out its context there, as it did when probes
// checked `fast` first. What sets the epoch while not fast restores it before
// instrumented code runs, or does not set it.
function withProbeV2Context(context, callback) {
  if (!state.probeV2Clock.fast)
    return callback();
  const previous = state.probeV2Clock.e;
  activateProbeV2Context(context);
  try {
    return callback();
  } finally {
    state.probeV2Clock.e = previous;
  }
}
function installProbeV2AsyncHook() {
  var _a8;
  if (isBrowser || state.probeV2HookInstalled || typeof process === "undefined")
    return;
  try {
    const getBuiltinModule = process.getBuiltinModule;
    const createHook = (_a8 = getBuiltinModule == null ? void 0 : getBuiltinModule("node:async_hooks")) == null ? void 0 : _a8.createHook;
    if (!createHook)
      return;
    const epochs = [];
    createHook({
      // NaN, which no epoch equals: the callback's first probe works out
      // its context. Most callbacks a server or a test runner runs reach no
      // instrumented code, and working it out here, for every one, read the
      // environment twice and built a key each time: on a Next app's suite,
      // more of the server's time than any of Supercov's other work.
      before() {
        if (serverTiming)
          serverTiming.asyncHookCallbacks += 1;
        epochs.push(state.probeV2Clock.e);
        state.probeV2Clock.e = NaN;
      },
      after() {
        var _a9;
        state.probeV2Clock.e = (_a9 = epochs.pop()) != null ? _a9 : state.probeV2Clock.e;
      }
    }).enable();
    state.probeV2HookInstalled = true;
    state.probeV2Clock.fast = true;
  } catch (e) {
  }
}
runtimeGlobal.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__ = (browserTestId, browserPhaseId) => {
  state.probeV2Clock.fast = true;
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
    outcomes: [...outcomes.keys()]
  }));
}
function coverageSnapshot() {
  const snapshot = {
    decisions: decisionSnapshot(),
    hits: [...state.hits],
    events: eventObjects(state.eventLog),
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
  const decisions = decisionSnapshot();
  const hits = [...state.hits];
  const logicals = logicalSnapshot();
  // The comparisons go with the columns as with the objects: a snapshot
  // without them reads as if no comparison ran.
  const comparisons = state.comparisons.size ? { comparisons: comparisonSnapshot() } : {};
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
  // An event that is one of the hits names it by its position in `hits`
  // (snapshots.mjs's columnarEvents says why).
  const hitAt = /* @__PURE__ */ new Map();
  for (let position = 0; position < hits.length; position += 1)
    hitAt.set(hits[position], position);
  const columns = { id: [], type: [], phase: [], environment: [], t: [], vector: {} };
  let previous = 0;
  for (let position = 0; position < log.id.length; position += 1) {
    const id = log.id[position];
    const at = hitAt.get(id);
    columns.id.push(at === void 0 ? id : at);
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
  state.hits.clear();
  state.eventLog = emptyEventLog();
  state.logicals.clear();
  state.comparisons.clear();
  state.logicalEpochs.clear();
  state.eventKeys.clear();
  state.probeV2ContextEpochs.clear();
  state.probeV2EpochGeneration = (state.probeV2EpochGeneration || 0) + 1;
  activateProbeV2Key(`reset\0${state.probeV2NextEpoch}`, true);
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
// How much evidence the document holds. Every part of it only grows until a
// reset, so the same size twice is the same evidence.
function evidenceSize() {
  let size = state.hits.size + state.eventLog.id.length;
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
// Every writer says, before its first record, that it records the values
// its comparisons, selections and probes see (`comparison` and `logical`
// records): a writer that does not, a runtime older than them, leaves its
// silence about values unread rather than read as "never seen".
var valuesRecord = { type: "values" };
// An attempt's file says its scope once per writing process: each line
// without one is of the scope of the line before it in the same file. The
// first is the writer's note that it records values.
var scopedPathsWritten = /* @__PURE__ */ new Set();
function serverLine(record, path) {
  if (!path)
    return JSON.stringify(record);
  const { scope, ...line } = record;
  if (scope && !scopedPathsWritten.has(path)) {
    scopedPathsWritten.add(path);
    return JSON.stringify(__spreadProps(__spreadValues({}, valuesRecord), { scope })) + "\n" + JSON.stringify(line);
  }
  return JSON.stringify(line);
}
function serverRecordKey(record) {
  var _a8;
  const suffix = record.type === "decision" ? `${record.id}:${vectorKey(record.vector)}` : record.outcome !== void 0 ? `${record.id}\0${record.outcome}` : record.id;
  // Each request that names no test keeps its own first hits: the report
  // credits them to the test running when it came, and a later request's
  // work belongs to whichever test was running then.
  const request = record.request ? `request-${record.request}:` : "";
  return `${request}${(_a8 = record.phaseId) != null ? _a8 : "unscoped"}:${record.type}:${suffix}`;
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
  const fs = getFs();
  if (!fs)
    return;
  try {
    appendDurableBackgroundRecord(fs, scope.runId, { type: "served", id: scope.attemptId, timestampMs: Date.now() });
  } catch (e) {
  }
}
// Numbers the requests a server handles that name no test.
function nextUnscopedRequest() {
  state.unscopedRequests = (state.unscopedRequests || 0) + 1;
  return state.unscopedRequests;
}
function beginBufferedServerEvidence(scope) {
  if (isBrowser)
    return;
  switchWasmOwner(scope);
  const key = attemptKey(scope);
  state.bufferedAttempts.add(key);
  if (!state.serverBuffers.has(key))
    state.serverBuffers.set(key, {
      scope,
      directory: serverEvidenceDirectory(scope),
      path: serverEvidencePath(scope),
      records: /* @__PURE__ */ new Map()
    });
}
function flushBufferedServerEvidence(scope) {
  if (isBrowser)
    return void 0;
  switchWasmOwner(void 0);
  const key = attemptKey(scope);
  state.bufferedAttempts.delete(key);
  const buffered = state.serverBuffers.get(key);
  if (!buffered)
    return void 0;
  state.serverBuffers.delete(key);
  const fs = getFs();
  if (!fs || buffered.records.size === 0)
    return void 0;
  try {
    makeEvidenceDirectory(fs, buffered.directory);
    fs.appendFileSync(buffered.path, [...buffered.records.values()].map((record) => serverLine(record, buffered.path)).join("\n") + "\n");
    return buffered.path;
  } catch (e) {
    return void 0;
  }
}
function enableRuntimeSnapshotEvidence() {
  state.runtimeSnapshots = true;
}
function flushAllBufferedServerEvidence() {
  for (const buffered of [...state.serverBuffers.values()])
    flushBufferedServerEvidence(buffered.scope);
  for (const runId of [...state.backgroundBuffers.keys()])
    flushBufferedBackgroundEvidence(runId);
}
function flushBufferedBackgroundEvidence(runId) {
  if (isBrowser)
    return void 0;
  const records = state.backgroundBuffers.get(runId);
  if (!records || records.size === 0)
    return void 0;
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
function backgroundWriterToken() {
  try {
    const getBuiltinModule = process.getBuiltinModule;
    const crypto = getBuiltinModule == null ? void 0 : getBuiltinModule("node:crypto");
    if (crypto)
      return crypto.randomBytes(4).toString("hex");
  } catch (e) {
  }
  return Math.floor(Math.random() * 4294967295).toString(16);
}
// Background records -- every first hit under tap, AVA or Mocha, and code run
// outside any test -- are written once per event-loop turn, as a test's own
// records are, and on exit and the terminating signals. Written one by one
// they cost lru-cache's 10 ms TTL test a write and a stat for each of the 132
// first hits in its window, and the test missed its deadline under load. A
// process killed in the middle of a turn loses that turn's records.
function appendDurableBackgroundRecord(fs, runId, record) {
  const records = state.backgroundBuffers.get(runId) != null ? state.backgroundBuffers.get(runId) : /* @__PURE__ */ new Map();
  const key = serverRecordKey(record);
  if (records.has(key))
    return state.backgroundWriters.get(runId);
  if (state.serverTransportFailure)
    throw state.serverTransportFailure;
  records.set(key, record);
  state.backgroundBuffers.set(runId, records);
  let pending = state.pendingBackgroundAppends.get(runId);
  if (!pending) {
    pending = [];
    state.pendingBackgroundAppends.set(runId, pending);
  }
  pending.push(JSON.stringify(record) + "\n");
  if (pending.length >= 2048)
    flushServerAppends();
  else
    scheduleServerFlush();
  return state.backgroundWriters.get(runId);
}
function flushBackgroundAppends(fs) {
  for (const [runId, lines] of state.pendingBackgroundAppends) {
    state.pendingBackgroundAppends.delete(runId);
    try {
      if (!fs)
        throw new Error("node:fs is unavailable");
      writeBackgroundLines(fs, runId, lines.join(""));
    } catch (cause) {
      const failure = cause instanceof Error && cause.code === "SUPERCOV_EVIDENCE_TRANSPORT_FAILED" ? cause : serverTransportError(runId, cause);
      state.serverTransportFailure = failure;
      throw failure;
    }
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
    }
  }
  if (!path) {
    const shard = (_a8 = process.env["SUPERCOV_EXECUTION_LOG_SHARD"]) != null ? _a8 : "process";
    const writer = `${shard}-${process.pid}-${backgroundWriterToken()}`;
    // A writer's records are read together, by its name: its first says it
    // records values.
    payload = JSON.stringify(valuesRecord) + "\n" + payload;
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
  for (let written = 0; written < bytes.length; )
    written += fs.writeSync(descriptor, bytes, written, bytes.length - written);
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
// Evidence buffered for the current turn is lost when a signal ends the
// process, because "exit" does not run for one -- and killing a child in
// teardown is exactly how a suite stops a gateway it started. Flush on the
// terminating signals as well as on exit.
//
// Exactly one listener per signal serves every flusher: two of our own would
// each see a sibling listener, neither would judge itself alone, and a
// signalled process would stay alive. Having flushed, restore what the signal
// would have done -- if nothing else is listening the program expected to die,
// so re-raise with our listener gone; if the program installed its own handler
// it deliberately suppressed that default and we must not exit on its behalf.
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
  const drain = () => {
    var _a10;
    for (const value of (_a10 = runtimeGlobal.__SUPERCOV_TERMINATION_FLUSHERS__) != null ? _a10 : []) {
      try {
        value();
      } catch (e) {
      }
    }
  };
  try {
    process.on("exit", drain);
  } catch (e) {
  }
  // `process.execve` replaces the process with another program: no "exit"
  // runs, and what this one buffered would go with it. A cache front end
  // that hands itself over to the runner's Node lost every line it ran.
  try {
    const execve = process.execve;
    if (typeof execve === "function") {
      process.execve = function supercovExecve() {
        drain();
        return execve.apply(this, arguments);
      };
    }
  } catch (e) {
  }
  const signals = ["SIGTERM", "SIGINT", "SIGHUP", "SIGBREAK"];
  for (const signal of signals) {
    try {
      process.on(signal, () => {
        drain();
        if (process.listenerCount(signal) <= 1) {
          process.removeAllListeners(signal);
          process.kill(process.pid, signal);
        }
      });
    } catch (e) {
    }
  }
  // A listener keeps nothing alive, and a signal a process sends itself is
  // handled on a later turn of its event loop: `process.kill(process.pid,
  // "SIGTERM")` as a script's last line exited 0, once nothing else held the
  // loop open, where alone it ended by the signal. A signal to itself that
  // only this listener would take is drained and left to act at once.
  try {
    const kill = process.kill;
    const numbered = { 1: "SIGHUP", 2: "SIGINT", 15: "SIGTERM", 21: "SIGBREAK" };
    process.kill = function supercovKill(pid, signal) {
      const name = signal === void 0 ? "SIGTERM" : typeof signal === "number" ? numbered[signal] : signal;
      if (Number(pid) === process.pid && signals.indexOf(name) >= 0 && process.listenerCount(name) <= 1) {
        drain();
        process.removeAllListeners(name);
      }
      return kill.apply(this, arguments);
    };
  } catch (e) {
  }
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
      state.wasmFile = directory + "/" + process.pid + "-" + Math.random().toString(36).slice(2) + ".jsonl";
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
function flushServerAppends() {
  const pending = state.pendingServerAppends;
  if (pending.size === 0 && state.pendingBackgroundAppends.size === 0)
    return;
  const fs = getFs();
  flushBackgroundAppends(fs);
  for (const [path, entry] of pending) {
    pending.delete(path);
    try {
      if (!fs)
        throw new Error("node:fs is unavailable");
      if (!state.createdEvidenceDirectories.has(entry.directory)) {
        makeEvidenceDirectory(fs, entry.directory);
        state.createdEvidenceDirectories.add(entry.directory);
      }
      appendAttemptLines(fs, path, entry.lines.join(""));
    } catch (cause) {
      const failure = serverTransportError(entry.runId, cause);
      state.serverTransportFailure = failure;
      throw failure;
    }
  }
}
// An attempt's file, appended to through a descriptor kept open: opening
// and closing it for every turn's lines was most of what a server's first
// hits cost (a Next server renders a page over hundreds of turns). The bytes
// and their order are the same. A file removed since it was opened -- a
// test's fixture clears its attempt's file before the test starts -- is
// opened again, so nothing is written where no one reads it; a descriptor
// that fails is opened again once. Windows cannot remove a file a process
// holds open, so there each turn's lines are appended as before.
var ATTEMPT_DESCRIPTORS_KEPT = 32;
function appendAttemptLines(fs, path, text) {
  if (process.platform === "win32" || typeof fs.openSync !== "function") {
    fs.appendFileSync(path, text);
    return;
  }
  const descriptors = state.attemptDescriptors || (state.attemptDescriptors = /* @__PURE__ */ new Map());
  let descriptor = descriptors.get(path);
  if (descriptor !== void 0 && !descriptorLinked(fs, descriptor)) {
    closeAttemptDescriptor(fs, path);
    descriptor = void 0;
  }
  const bytes = capturedBuffer.from(text);
  if (descriptor !== void 0) {
    try {
      writeAllSync(fs, descriptor, bytes);
      return;
    } catch (e) {
      closeAttemptDescriptor(fs, path);
    }
  }
  descriptor = fs.openSync(path, "a");
  // The oldest attempt's file is closed once a server holds more than a few:
  // its test has ended, and what comes later for it opens it again.
  if (descriptors.size >= ATTEMPT_DESCRIPTORS_KEPT)
    closeAttemptDescriptor(fs, descriptors.keys().next().value);
  descriptors.set(path, descriptor);
  writeAllSync(fs, descriptor, bytes);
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
function enqueueServerAppend(directory, path, line, runId) {
  // Fail closed with the original context: after one transport failure the
  // very next probe re-raises it synchronously.
  if (state.serverTransportFailure)
    throw state.serverTransportFailure;
  const entry = state.pendingServerAppends.get(path);
  if (entry) {
    entry.lines.push(line);
    if (entry.lines.length >= 2048)
      flushServerAppends();
  } else {
    state.pendingServerAppends.set(path, { directory, runId, lines: [line] });
  }
  scheduleServerFlush();
}
function scheduleServerFlush() {
  if (!state.serverExitHookInstalled && typeof process !== "undefined") {
    state.serverExitHookInstalled = true;
    try {
      flushOnTermination(flushServerAppends);
    } catch (e) {
    }
  }
  // One synchronous write per event-loop turn instead of one per probe: a
  // request handler's burst of first-touch records becomes a single append
  // that is still on disk before the process yields past this turn.
  if (!state.serverFlushScheduled) {
    state.serverFlushScheduled = true;
    queueMicrotask(() => {
      state.serverFlushScheduled = false;
      flushServerAppends();
    });
  }
}
// An attempt's key, made once per scope object: a request's scope is one
// object for all of the request's records.
var attemptKeys = /* @__PURE__ */ new WeakMap();
function cachedAttemptKey(scope) {
  let key = attemptKeys.get(scope);
  if (key === void 0) {
    key = attemptKey(scope);
    attemptKeys.set(scope, key);
  }
  return key;
}
// What an attempt's records are kept apart by (state.persistedServerRecords).
function persistedOf(scope) {
  const key = cachedAttemptKey(scope);
  let persisted = builtinMapGet.call(state.persistedServerRecords, key);
  if (persisted === void 0) {
    persisted = { hits: /* @__PURE__ */ new Map(), other: /* @__PURE__ */ new Set() };
    builtinMapSet.call(state.persistedServerRecords, key, persisted);
  }
  return persisted;
}
function persistedHitsOf(persisted, phaseId) {
  let ids = builtinMapGet.call(persisted.hits, phaseId);
  if (ids === void 0) {
    ids = /* @__PURE__ */ new Set();
    builtinMapSet.call(persisted.hits, phaseId, ids);
  }
  return ids;
}
// The set a record of a scope with a phase is kept in, and its key there
// (persistedKey): what serverRecordKey tells apart, told apart.
function persistedRecordsOf(scope, record) {
  const persisted = persistedOf(scope);
  return plainHit(record) ? persistedHitsOf(persisted, record.phaseId) : persisted.other;
}
function plainHit(record) {
  return record.type === "hit" && record.outcome === void 0 && !record.request;
}
function persistedKey(record) {
  return plainHit(record) ? record.id : serverRecordKey(record);
}
// Where a record of the current request goes, when it names its test and
// phase and its attempt's file already has its first line: what appendServer
// works out with an object or two per record, a server's first hits and
// decision vectors in every phase of every test, a Next server's page
// thousands. Anything else -- no test, no phase, a buffered attempt, a
// snapshot-kept run, an attempt file's first line -- goes through
// appendServer.
function scopedRecordTarget(phaseId) {
  if (!phaseId || state.runtimeSnapshots)
    return void 0;
  const scope = currentRequestContext().scope;
  if (scope === void 0 || !scope.runId || !getFs())
    return void 0;
  if (state.bufferedAttempts.size !== 0 && state.bufferedAttempts.has(cachedAttemptKey(scope)))
    return void 0;
  const location = scopedEvidenceLocation(scope);
  return scopedPathsWritten.has(location.path) ? { scope, location } : void 0;
}
function enqueueScopedLine(target, line) {
  try {
    enqueueServerAppend(target.location.directory, target.location.path, line, target.scope.runId);
  } catch (cause) {
    if (cause instanceof Error && cause.code === "SUPERCOV_EVIDENCE_TRANSPORT_FAILED")
      throw cause;
    throw serverTransportError(target.scope.runId, cause);
  }
}
// A first hit, written as appendServer writes `{ type: "hit", id, timestampMs,
// phaseId }`: the same line, byte for byte.
function appendServerHit(id, timestampMs, phaseId) {
  const target = scopedRecordTarget(phaseId);
  if (target === void 0) {
    appendServer(phaseId ? { type: "hit", id, timestampMs, phaseId } : { type: "hit", id, timestampMs });
    return;
  }
  const ids = persistedHitsOf(persistedOf(target.scope), phaseId);
  if (builtinSetHas.call(ids, id))
    return;
  enqueueScopedLine(target, `{"type":"hit","id":${JSON.stringify(id)},"timestampMs":${JSON.stringify(timestampMs)},"phaseId":${JSON.stringify(phaseId)}}\n`);
  builtinSetAdd.call(ids, id);
}
// A decision's vector, as appendServer writes it: the record's own keys, in
// their order.
function appendServerDecision(record) {
  const target = scopedRecordTarget(record.phaseId);
  if (target === void 0) {
    appendServer(record);
    return;
  }
  const other = persistedOf(target.scope).other;
  const key = serverRecordKey(record);
  if (builtinSetHas.call(other, key))
    return;
  enqueueScopedLine(target, `${JSON.stringify(record)}\n`);
  builtinSetAdd.call(other, key);
}
function appendServer(record) {
  var _a8, _b, _c, _d;
  if (state.runtimeSnapshots) {
    // A snapshot holds its values itself.
    if (record.type !== "hit" && record.type !== "decision")
      return;
    const timestampMs = (_a8 = record.timestampMs) != null ? _a8 : Date.now();
    if (record.type === "decision")
      recordBrowserEvent("decision", record.id, record.vector, timestampMs, record.phaseId, "server");
    else
      recordBrowserEvent("hit", record.id, void 0, timestampMs, record.phaseId, "server");
    return;
  }
  const fs = getFs();
  if (!fs)
    return;
  const context = currentRequestContext();
  const scope = context.scope;
  const runId = (_b = scope == null ? void 0 : scope.runId) != null ? _b : typeof process !== "undefined" ? process.env["SUPERCOV_RUN_ID"] : void 0;
  if (!runId)
    return;
  try {
    const location = scope ? scopedEvidenceLocation(scope) : void 0;
    const directory = location == null ? void 0 : location.directory;
    const path = location == null ? void 0 : location.path;
    // Work done while handling a request that named no test -- a webhook a
    // mock server sends -- says so, with the request's number.
    const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
    const unscopedRequest = !scope && stored && stored.request && !answered(stored) ? { request: stored.request } : {};
    const serialized = __spreadValues(__spreadValues(__spreadValues({}, record), scope ? { scope } : {}), unscopedRequest);
    if (scope && state.bufferedAttempts.has(attemptKey(scope))) {
      const key = attemptKey(scope);
      const buffered = (_c = state.serverBuffers.get(key)) != null ? _c : {
        scope,
        directory,
        path,
        records: /* @__PURE__ */ new Map()
      };
      buffered.records.set(serverRecordKey(serialized), serialized);
      state.serverBuffers.set(key, buffered);
      return;
    }
    const persisted = scope && serialized.phaseId ? persistedRecordsOf(scope, serialized) : void 0;
    const recordKey = persisted !== void 0 ? persistedKey(serialized) : void 0;
    if (persisted !== void 0 && builtinSetHas.call(persisted, recordKey))
      return;
    if (!path) {
      appendDurableBackgroundRecord(fs, runId, serialized);
      return;
    }
    enqueueServerAppend(directory, path, serverLine(serialized, path) + "\n", runId);
    if (persisted !== void 0)
      builtinSetAdd.call(persisted, recordKey);
  } catch (cause) {
    if (cause instanceof Error && cause.code === "SUPERCOV_EVIDENCE_TRANSPORT_FAILED")
      throw cause;
    throw serverTransportError(runId, cause);
  }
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
  const context = carrier ? __spreadValues(__spreadValues({}, carrier.scope ? { scope: carrier.scope } : {}), carrier.phaseId ? { phaseId: carrier.phaseId } : {}) : void 0;
  decodedEnvironmentCarrier = { env, context };
  return context;
}
function currentRequestContext() {
  const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
  if (stored !== void 0) {
    if ((stored.scope || stored.phaseId) && !answered(stored))
      return stored;
    return runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ ? { scope: runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ } : {};
  }
  const environment = environmentRequestContext();
  if ((environment == null ? void 0 : environment.scope) || (environment == null ? void 0 : environment.phaseId))
    return environment;
  return runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ ? { scope: runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ } : {};
}
function activateCoverageScope(scope) {
  switchWasmOwner(scope);
  if (scope)
    runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ = scope;
  else
    runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ = void 0;
  activateProbeV2Context(scope ? { scope } : {});
}
function coverageCarrier() {
  const context = currentRequestContext();
  return __spreadValues(__spreadValues(__spreadValues({
    version: 1
  }, context.scope ? { scope: context.scope } : {}), context.phaseId ? { phaseId: context.phaseId } : {}), context[REQUEST_LIFETIME] ? { [REQUEST_LIFETIME]: context[REQUEST_LIFETIME] } : {});
}
function withCoverageCarrier(carrier, callback) {
  const decoded = typeof carrier === "string" ? decodeCoverageCarrier(carrier) : carrier;
  if (!serverPhaseStorage || !decoded)
    return callback();
  const context = __spreadValues(__spreadValues(__spreadValues({}, decoded.scope ? { scope: decoded.scope } : {}), decoded.phaseId ? { phaseId: decoded.phaseId } : {}), decoded[REQUEST_LIFETIME] ? { [REQUEST_LIFETIME]: decoded[REQUEST_LIFETIME] } : {});
  return serverPhaseStorage.run(context, () => withProbeV2Context(context, callback));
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
function finishAssertionPhase(phase, error) {
  phase.endedAtMs = Date.now();
  phase.status = error === void 0 ? "passed" : "failed";
  if (error !== void 0)
    phase.error = error instanceof Error ? error.message : String(error);
}

const INSTRUMENTATION_FRAME = /[\\/]\.supercov[\\/](?:node_modules[\\/])?(?:playwright|nodeTest|vitest|runtime|launchSupervisor|nodeAssert|nodeAssertStrict|nodeAssertAdapter|register|resolve-loader)\.(?:js|mjs)(?::|\))/u;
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
  if (typeof limit !== "number" || !Number.isFinite(limit) || limit <= 0)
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
  const nested = context.phaseId && assertionPhaseState(scope).phaseIds.has(context.phaseId);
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
  const phase = __spreadProps(__spreadValues({
    id: `${scope.attemptId}:assertion:${++attempt.counter}`,
    kind: "assertion",
    operation
  }, source ? { source } : {}), {
    startedAtMs: Date.now()
  });
  attempt.phases.push(phase);
  attempt.phaseIds.add(phase.id);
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
  const previousStore = serverPhaseStorage.getStore();
  const previousEpoch = state.probeV2Clock.e;
  const fast = state.probeV2Clock.fast;
  const context = __spreadValues(__spreadValues({}, carrier.scope ? { scope: carrier.scope } : {}), carrier.phaseId ? { phaseId: carrier.phaseId } : {});
  serverPhaseStorage.enterWith(context);
  if (fast)
    activateProbeV2Context(context);
  return () => {
    serverPhaseStorage.enterWith(previousStore);
    if (fast)
      state.probeV2Clock.e = previousEpoch;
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
    const phase = __spreadProps(__spreadValues({
      id: `${scope.attemptId}:assertion:${++attempt.counter}`,
      kind: "assertion",
      operation
    }, source ? { source } : {}), {
      startedAtMs: Date.now()
    });
    attempt.phases.push(phase);
    attempt.phaseIds.add(phase.id);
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
  return __spreadValues({
    [COVERAGE_SCOPE_HEADER]: encodeCoverageScope(context.scope)
  }, context.phaseId ? { [COVERAGE_PHASE_HEADER]: context.phaseId } : {});
}
function coverageContextEnvironment() {
  return { [COVERAGE_CARRIER_ENV]: encodeCoverageCarrier(coverageCarrier()) };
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
    return originalFetch(input, __spreadProps(__spreadValues({}, init), { headers }));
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
  var _a8;
  if (isBrowser || runtimeGlobal.__SUPERCOV_CHILD_PATCHED__ || typeof process === "undefined")
    return;
  const getBuiltinModule = process.getBuiltinModule;
  const child = getBuiltinModule == null ? void 0 : getBuiltinModule("node:child_process");
  if (!child)
    return;
  const mutableChild = child;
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
    const original = mutableChild[method];
    if (typeof original !== "function")
      continue;
    mutableChild[method] = keepPromisifiedShape(original, function(...args) {
      var _a9;
      const index = optionIndex(method, args);
      const existing = args[index] && typeof args[index] === "object" ? args[index] : {};
      // An env the caller passed is the child's whole environment -- execa's
      // extendEnv: false keeps the parent's CI out of chalk's fixtures -- so
      // only the carrier joins it. Without one, the child inherits ours.
      const options = __spreadProps(__spreadValues({}, existing), {
        env: __spreadValues(__spreadValues({}, (_a9 = existing.env) != null ? _a9 : process.env), coverageContextEnvironment())
      });
      const scoped = [...args];
      if (typeof scoped[index] === "function")
        scoped.splice(index, 0, options);
      else
        scoped[index] = options;
      return Reflect.apply(original, child, scoped);
    });
  }
  const moduleBuiltin = getBuiltinModule == null ? void 0 : getBuiltinModule("node:module");
  (_a8 = moduleBuiltin == null ? void 0 : moduleBuiltin.syncBuiltinESMExports) == null ? void 0 : _a8.call(moduleBuiltin);
  runtimeGlobal.__SUPERCOV_CHILD_PATCHED__ = true;
}
installServerChildPropagation();
/**
 * Phase ids are minted as `<attemptId>:phase:<n>`, so a phase can be checked
 * against the attempt it claims to belong to without a lookup.
 */
function phaseBelongsToAttempt(phaseId, attemptId) {
  return typeof phaseId === "string" && typeof attemptId === "string" && attemptId.length > 0 && phaseId.startsWith(`${attemptId}:`);
}
function currentPhaseId() {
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
    const context = currentRequestContext();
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
  return __spreadValues(__spreadValues({}, scope ? { scope } : {}), phaseId ? { phaseId } : {});
}
// Keep connection ownership on the emitter, without changing listener
// identity (removeListener/off and once still see the original callbacks).
if (runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__ == null)
  runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__ = new Map();
const emitterContextMaps = runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__;
const emitterCoverageContexts = emitterContextMaps.get(runtimeInstance) || new WeakMap();
emitterContextMaps.set(runtimeInstance, emitterCoverageContexts);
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
    const now = Date.now();
    if (now - supportNoted.lastUnscoped >= 5) {
      supportNoted.lastUnscoped = now;
      lines.push({ unscoped: now });
    }
  }
  try {
    const moduleBuiltin = typeof process.getBuiltinModule === "function" ? process.getBuiltinModule("node:module") : void 0;
    const cache = moduleBuiltin && moduleBuiltin._cache;
    const root = process.env.SUPERCOV_PROJECT_ROOT;
    // The in-thread module hooks count every load (resolve-loader.mjs): a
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
  const builtin = (name) => typeof process.getBuiltinModule === "function" ? process.getBuiltinModule(name) : void 0;
  const events = builtin("node:events");
  const http = builtin("node:http");
  const https = builtin("node:https");
  const EventEmitter = events && events.EventEmitter;
  const Server = http && http.Server;
  const SecureServer = https && https.Server;
  if (!EventEmitter) return;
  const original = EventEmitter.prototype.emit;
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
      context = __spreadValues(__spreadValues({}, context), { [REQUEST_LIFETIME]: requestLifetime(request, response) });
    // Node emits a request's body and its response's events outside the
    // handler's context, so a handler that reads the body -- `req.on('end')`
    // -- ran as no test's. The request and response carry it with them.
    if (incoming && context) {
      for (const emitter of [request, response]) {
        if (emitter && typeof emitter === "object" && typeof emitter.emit === "function")
          emitterCoverageContexts.set(emitter, context);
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
    const channels = builtin("node:diagnostics_channel");
    if (channels && typeof channels.subscribe === "function")
      channels.subscribe("http.server.request.start", (message) => {
        if (message && message.request)
          owningRequest(message.server, message.request, message.response);
      });
  } catch {}
  EventEmitter.prototype.emit = function(event, ...args) {
    let context = emitterCoverageContexts.get(this);
    if ((event === "request" || event === "upgrade") &&
        ((Server && this instanceof Server) || (SecureServer && this instanceof SecureServer))) {
      const owner = owningRequest(this, args[0], args[1]);
      if (owner) context = owner;
    }
    const invoke = () => Reflect.apply(original, this, [event, ...args]);
    try {
      if (context && context.request && !context.scope)
        return serverPhaseStorage.run(context, () => withProbeV2Context(context, invoke));
      return context ? withCoverageCarrier({ version: 1, ...context }, invoke) : invoke();
    } finally {
      if (event === "close") emitterCoverageContexts.delete(this);
    }
  };
  patchedEmitterInstances.add(runtimeInstance);
}
installNodeRequestPropagation();

// The context of a request this process is serving, made as it came in
// (`owningRequest`): it carries the request's lifetime.
function servedRequestContext(context) {
  return context !== void 0 && context[REQUEST_LIFETIME] !== void 0 ? context : void 0;
}
function withRequestPhase(handler, event) {
  if (!serverPhaseStorage)
    return handler;
  // A handler wrapped while a request was being served -- a route module a
  // framework loads on its first request, as Next.js does -- belongs to no
  // test: that request was one attempt's, and every later request naming no
  // test (a webhook from a mock) ran as that attempt's, in a strong pass with
  // its mutant rather than the one of the test that set the request off.
  const registeredContext = servedRequestContext(serverPhaseStorage.getStore()) ? {} : currentRequestContext();
  return function coverageRequestPhase(...args) {
    var _a8, _b, _c, _d;
    const requestContext = args.map((argument) => requestCoverageContext(argument)).find((context2) => context2 !== void 0);
    // An untagged request to a test-owned server must not erase that server's
    // owner. Shared servers have no captured test scope and stay unattributed.
    const inheritedContext = requestContext && requestContext.scope ? {} : registeredContext.scope ? registeredContext : requestContext === void 0 ? currentRequestContext() : {};
    const context = __spreadValues(__spreadValues({}, ((_a8 = requestContext == null ? void 0 : requestContext.scope) != null ? _a8 : inheritedContext.scope) ? { scope: (_b = requestContext == null ? void 0 : requestContext.scope) != null ? _b : inheritedContext.scope } : {}), ((_c = requestContext == null ? void 0 : requestContext.phaseId) != null ? _c : inheritedContext.phaseId) ? { phaseId: (_d = requestContext == null ? void 0 : requestContext.phaseId) != null ? _d : inheritedContext.phaseId } : {});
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
        emitterCoverageContexts.set(args[0], context);
      return Reflect.apply(handler, this, args);
    };
    return requestContext !== void 0 || context.scope || context.phaseId ? serverPhaseStorage.run(context, () => withProbeV2Context(context, invoke)) : invoke();
  };
}
// Whether `event` was already recorded, recording it if not. Kept per phase,
// so a first hit looks up its id alone: one key joining the phase, the type
// and the id was built and hashed for every first hit of every test.
function eventSeen(seen, type, id, vector, phaseId) {
  const phase = phaseId != null ? phaseId : "unscoped";
  let keys = builtinMapGet.call(seen, phase);
  if (keys === void 0) {
    keys = /* @__PURE__ */ new Set();
    builtinMapSet.call(seen, phase, keys);
  }
  const key = type === "hit" ? id : `${type}\0${type === "decision" ? `${id}:${vectorKey(vector)}` : id}`;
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
function recordEvent(into, type, id, vector, timestampMs, phaseId, environment) {
  if (eventSeen(into.eventKeys, type, id, vector, phaseEventKey(phaseId)))
    return false;
  const log = into.eventLog;
  log.type[log.type.length] = type;
  log.id[log.id.length] = id;
  log.vector[log.vector.length] = vector;
  log.timestampMs[log.timestampMs.length] = timestampMs;
  log.phaseId[log.phaseId.length] = phaseId;
  log.environment[log.environment.length] = environment;
  return true;
}
function recordBrowserEvent(type, id, vector, timestampMs, phaseId, environment) {
  if (!recordEvent(state, type, id, vector, timestampMs, phaseId, environment))
    return false;
  workerEvidenceChanged();
  return true;
}
// A hit is recorded once per context, as a statement probe's is: selections,
// optional chains, defaults and loops reach here on every evaluation, and
// each built and serialized its record before the transport dropped it as a
// repeat.
function coverageHit(id) {
  const clock = state.probeV2Clock;
  if (clock.fast && state.hitEpochs !== void 0 && builtinMapGet.call(state.hitEpochs, id) === clock.e)
    return;
  recordCoverageHit(id);
}
// resetCoverage forces a fresh epoch, so a hit skipped above was recorded in
// this epoch after the last reset and is in state.hits already.
function recordCoverageHit(id) {
  builtinSetAdd.call(state.hits, id);
  const clock = state.probeV2Clock;
  let epoch = clock.e;
  if (!clock.fast) {
    const previousEpoch = clock.e;
    activateProbeV2Context(currentRequestContext());
    epoch = clock.e;
    clock.e = previousEpoch;
  } else if (epoch !== epoch) {
    epoch = resolveProbeV2Epoch();
  }
  if (!state.hitEpochs)
    state.hitEpochs = /* @__PURE__ */ new Map();
  if (builtinMapGet.call(state.hitEpochs, id) === epoch)
    return;
  builtinMapSet.call(state.hitEpochs, id, epoch);
  const timestampMs = Date.now();
  const phaseId = currentPhaseId();
  if (isBrowser) {
    if (recordBrowserEvent("hit", id, void 0, timestampMs, phaseId, "browser"))
      persistBrowser();
  } else if (state.runtimeSnapshots) {
    // What appendServer does with a snapshot-kept run's record, without the
    // record: an object built per first hit only to be read once.
    recordBrowserEvent("hit", id, void 0, timestampMs, phaseId, "server");
  } else {
    appendServerHit(id, timestampMs, phaseId);
  }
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
// as it was one id: a selection's two short outcomes are one point.
function probeAliases(flat) {
  const aliases = /* @__PURE__ */ new Map();
  for (let index = 0; flat && index + 1 < flat.length; index += 2)
    aliases.set(flat[index], flat[index + 1]);
  return aliases;
}
function probePlaceName(names, aliases, count, kind, key, place) {
  if (!(place >= 0 && place < count))
    return void 0;
  let name = names[place];
  if (name === void 0) {
    const first = builtinMapGet.call(aliases, place);
    name = names[place] = first === void 0 ? `~${kind}${key}.${place}` : probePlaceName(names, aliases, count, kind, key, first);
  }
  return name;
}
function probePointName(file, place) {
  return probePlaceName(file.pointNames, file.pointAliases, file.pointCount, "p", file.key, place);
}
function probeDecisionName(file, place) {
  return probePlaceName(file.decisionNames, file.decisionAliases, file.decisionWidths.length, "d", file.key, place);
}
function registerProbeV2(definition) {
  var _a8, _b;
  const pointCount = definition.points;
  const file = {
    key: definition.key,
    pointCount,
    pointNames: [],
    pointAliases: probeAliases(definition.pointAliases),
    decisionNames: [],
    decisionAliases: probeAliases(definition.decisionAliases),
    decisionWidths: definition.decisionWidths,
    clock: state.probeV2Clock,
    hitEpochs: new Uint32Array(pointCount),
    // A narrow decision's vectors in an array, a wide one's in a Map, told
    // apart by `size`, which only the Map has: `instanceof Uint32Array` read
    // the global on every evaluation, and under Vitest's jsdom environment
    // each read is a getter call, most of a canvas app's measured unit time.
    decisionEpochs: definition.decisionWidths.map((width) => width <= 6 ? new Uint32Array(2 * 3 ** width) : /* @__PURE__ */ new Map()),
    pendingDefaults: new Uint32Array(definition.defaultCount || 0),
    // A selection's outcomes -- short falsy, short truthy, right falsy, right
    // truthy -- are four consecutive points per site from the first index.
    selectionPoints: definition.selectionPoints,
    // What selectEndV2 and selectNextV2 read, for each tree of more than two
    // leaves.
    selectionSteps: (definition.selectionTrees || []).map((tree) => tree[0]),
    selectionChoices: (definition.selectionTrees || []).map((tree) => tree[1]),
    none: optionalCallEmptySpread
  };
  rememberProbeV2File(file);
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
  // What a probe calls: this file's hit, by place alone. Outside a loop the
  // probe is the call alone and this makes its check, so it stays small
  // enough for V8 to inline where the code is hot. The epoch is NaN wherever
  // the clock is not fast, which no recorded epoch equals, so the check needs
  // no `fast` of its own (coverageHitV2's).
  const hitEpochs = file.hitEpochs;
  const clock = file.clock;
  file.hit = (index) => {
    if (hitEpochs[index] !== clock.e)
      recordCoverageHitV2Apart(file, index);
  };
  // What a decision's outcome calls: this file's end, by decision alone, with
  // its vector and the outcome, which a false one leaves out (`end(3, 1)`,
  // `end(3, 2, 1)`). It records what mcdcEndV2(file, ...) does, and makes the
  // same check first, so the call stays as small as the probe.
  const decisionEpochs = file.decisionEpochs;
  file.end = (decisionIndex, encoded, outcome) => {
    if (encoded === 0)
      return;
    if (clock.fast) {
      const seen = decisionEpochs[decisionIndex];
      if (seen !== void 0 && seen.size === void 0 && seen[encoded * 2 + (outcome ? 1 : 0)] === clock.e)
        return;
    }
    recordMcdcEndV2(file, decisionIndex, encoded, outcome);
  };
  if (isBrowser) {
    state.probeV2Clock.fast = true;
    activateProbeV2Key(`browser\0${(_a8 = runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _a8 : testId}\0${(_b = runtimeGlobal.__SUPERCOV_PHASE_ID__) != null ? _b : "unscoped"}`);
  } else {
    installProbeV2AsyncHook();
    // The hook sets the epoch when an async callback begins. Code that runs
    // before any did -- a script's own top level -- found it NaN, which no
    // epoch equals, so every probe there took the slow path every time: a
    // million-iteration loop ran 1,700 times slower than without Supercov.
    if (state.probeV2Clock.fast && Number.isNaN(state.probeV2Clock.e))
      activateProbeV2Context(currentRequestContext());
  }
  return file;
}
// Vitest evaluates a module again for every test file, and each evaluation
// registers its file anew: held strongly, every evaluation's arrays stayed
// alive for the worker's life, and the collector walked them all. A file no
// module holds runs no probe, so the wrap has nothing of it to clear, and the
// set is swept of them as it doubles.
function rememberProbeV2File(file) {
  const files = state.probeV2Files;
  if (typeof WeakRef !== "function") {
    files.add(file);
    return;
  }
  files.add(new WeakRef(file));
  if (files.size < state.probeV2FilesSweepAt)
    return;
  for (const held of files) {
    if (held.deref() === void 0)
      files.delete(held);
  }
  state.probeV2FilesSweepAt = Math.max(1024, 2 * files.size);
}
// Every repeat of a probe in the same context ends at the first check, so it
// stays small enough for V8 to inline into the instrumented function; the
// rest runs once per context. minimatch's backtracking guard test needs a
// pathological match inside a second, and the full body in every call put it
// at ten times the uninstrumented time.
function coverageHitV2(file, index) {
  const clock = file.clock;
  if (clock.fast && file.hitEpochs[index] === clock.e)
    return;
  recordCoverageHitV2(file, index);
}
// The record a file's hit makes, called through a Proxy, which V8's
// optimizing compiler never inlines. Hot itself, the hit was compiled with the
// record inlined into it, and V8 then weighed inlining the hit at that
// compiled size (42 bytes of bytecode, 803 inlined): over its limit, so no
// hot caller inlined it. In Excalidraw's woff2 glue that left 600 million
// hits as calls, 2 s of one worker's time.
var recordCoverageHitV2Apart = typeof Proxy === "function" ? new Proxy(recordCoverageHitV2, {}) : recordCoverageHitV2;
function recordCoverageHitV2(file, index) {
  const id = probePointName(file, index);
  if (!id)
    return;
  const fallbackEpoch = !file.clock.fast;
  const previousEpoch = file.clock.e;
  if (fallbackEpoch)
    activateProbeV2Context(currentRequestContext());
  else if (previousEpoch !== previousEpoch)
    resolveProbeV2Epoch();
  try {
    const epoch = file.clock.e;
    if (file.hitEpochs[index] === epoch)
      return;
    file.hitEpochs[index] = epoch;
    // New in this context for this file: recordCoverageHit makes the check
    // coverageHit would, across files and aliases, without a second lookup.
    recordCoverageHit(id);
    const selections = file.selectionPoints;
    if (selections !== void 0 && index >= selections[0] && index < selections[0] + 4 * selections[1])
      recordLogicalOutcome(id, index - selections[0] & 3);
  } finally {
    if (fallbackEpoch)
      file.clock.e = previousEpoch;
  }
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
function mcdcEndV2(file, decisionIndex, encoded, value) {
  // Nothing evaluated: a decision used as a value in a tree whose evaluation
  // never reached it. Every evaluation evaluates its first condition.
  if (encoded === 0)
    return value;
  const clock = file.clock;
  if (clock.fast) {
    const seen = file.decisionEpochs[decisionIndex];
    if (seen !== void 0 && seen.size === void 0 && seen[encoded * 2 + (value ? 1 : 0)] === clock.e)
      return value;
  }
  return recordMcdcEndV2(file, decisionIndex, encoded, value);
}
function recordMcdcEndV2(file, decisionIndex, encoded, value) {
  const id = probeDecisionName(file, decisionIndex);
  if (!id || !Number.isSafeInteger(encoded) || encoded < 0)
    return value;
  const outcome = Boolean(value);
  const vectorIndex = encoded * 2 + (outcome ? 1 : 0);
  if (!Number.isSafeInteger(vectorIndex))
    return value;
  const fallbackEpoch = !file.clock.fast;
  const previousEpoch = file.clock.e;
  if (fallbackEpoch)
    activateProbeV2Context(currentRequestContext());
  else if (previousEpoch !== previousEpoch)
    resolveProbeV2Epoch();
  try {
    const epoch = file.clock.e;
    const seen = file.decisionEpochs[decisionIndex];
    if (!seen)
      return value;
    if (seen.size === void 0) {
      if (seen[vectorIndex] === epoch)
        return value;
      seen[vectorIndex] = epoch;
    } else {
      if (builtinMapGet.call(seen, vectorIndex) === epoch)
        return value;
      builtinMapSet.call(seen, vectorIndex, epoch);
    }
    if (!builtinMapHas.call(state.decisions, id))
      builtinMapSet.call(state.decisions, id, { id, vectors: /* @__PURE__ */ new Map() });
    const vector = decodeProbeV2Vector(file.decisionWidths[decisionIndex], encoded, outcome);
    return vector ? mcdcEnd({ id, values: vector.values }, value) : value;
  } finally {
    if (fallbackEpoch)
      file.clock.e = previousEpoch;
  }
}
function selectionBegin(shortId, rightId) {
  return { shortId, rightId, rightEvaluated: false };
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
function selectionRight(frame, value, inferredName) {
  frame.rightEvaluated = true;
  return applyInferredName(value, inferredName);
}
var selectionOutcomeKeys = ["SF", "ST", "RF", "RT"];
var selectionBranchIds = /* @__PURE__ */ new Map();
function selectionEnd(frame, value) {
  const right = frame.rightEvaluated;
  coverageHit(right ? frame.rightId : frame.shortId);
  recordSelectionOutcome(frame.shortId, (right ? 2 : 0) + (value ? 1 : 0));
  return value;
}
// Per-operand outcomes for the verifier: which side was selected and whether
// the result is truthy. With the operator (known from the manifest) this gives
// each operand's outcome. The branch id is cut from the outcome's id -- its
// short or right id, which share it -- once, not on every evaluation.
function recordSelectionOutcome(id, outcome) {
  let branchId = selectionBranchIds.get(id);
  if (branchId === void 0) {
    const separator = id.lastIndexOf(":");
    branchId = separator > 0 ? id.slice(0, separator) : null;
    selectionBranchIds.set(id, branchId);
  }
  if (branchId !== null)
    recordLogicalOutcome(branchId, outcome);
}
// The outcomes of a selection by its branch id, or by the name of its point
// that was hit, whose branch the report reads from the point's id.
function recordLogicalOutcome(branchId, outcome) {
  let vectors = builtinMapGet.call(state.logicals, branchId);
  if (!vectors) {
    vectors = /* @__PURE__ */ new Map();
    builtinMapSet.call(state.logicals, branchId, vectors);
  }
  const key = selectionOutcomeKeys[outcome];
  if (!builtinMapHas.call(vectors, key)) {
    builtinMapSet.call(vectors, key, { right: outcome >= 2, truthy: (outcome & 1) === 1 });
    workerEvidenceChanged();
  }
  if (isBrowser || state.runtimeSnapshots)
    return;
  let epochs = state.logicalEpochs.get(branchId);
  if (epochs === void 0) {
    epochs = /* @__PURE__ */ new Map();
    state.logicalEpochs.set(branchId, epochs);
  }
  const clock = state.probeV2Clock;
  if (!clock.fast || epochs.get(key) !== clock.e)
    noteValue(epochs, "logical", branchId, key);
}
// A JSX expression container has nowhere to put a statement and cannot hold a
// bare comma operator, so a rendered expression carries its probe as a call
// that returns the value through. Like optionalSelect, it records after the
// value evaluates: an expression that throws is reported unevaluated rather
// than covered.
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
// once per context.
function recordProbeOutcome(site, outcome) {
  let outcomes = state.comparisons.get(site);
  if (outcomes === void 0) {
    outcomes = /* @__PURE__ */ new Map();
    state.comparisons.set(site, outcomes);
  }
  const seen = outcomes.get(outcome);
  const clock = state.probeV2Clock;
  if (seen !== void 0 && (clock.fast && seen === clock.e || isBrowser || state.runtimeSnapshots))
    return;
  noteValue(outcomes, "comparison", site, outcome);
}
// An outcome new to this test's snapshot, or to this context's records. A
// process that writes records rather than snapshots -- a server, or a
// node:test, AVA or tap test process -- writes each outcome a site sees once
// per context, as recordCoverageHit writes a point's hit: the report reads
// those records as it reads a snapshot's values. `epochs` maps each outcome
// to the epoch it was last written in.
function noteValue(epochs, type, id, outcome) {
  const known = epochs.has(outcome);
  if (isBrowser || state.runtimeSnapshots) {
    if (!known) {
      epochs.set(outcome, 0);
      workerEvidenceChanged();
    }
    return;
  }
  const clock = state.probeV2Clock;
  let epoch = clock.e;
  if (!clock.fast) {
    const previousEpoch = clock.e;
    activateProbeV2Context(currentRequestContext());
    epoch = clock.e;
    clock.e = previousEpoch;
  } else if (epoch !== epoch) {
    epoch = resolveProbeV2Epoch();
  }
  if (epochs.get(outcome) === epoch)
    return;
  epochs.set(outcome, epoch);
  if (!known)
    workerEvidenceChanged();
  const phaseId = currentPhaseId();
  appendServer(__spreadValues({
    type,
    id,
    outcome,
    timestampMs: Date.now()
  }, phaseId ? { phaseId } : {}));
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
// it loads, `strongSlot(file)`, with `file` its path from the project root
// as mutants.json keys it. Each switch reads the record's `a`, the index of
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
const probeBuiltins = {
  array: new Map(["some", "every", "filter", "reverse", "slice", "sort", "find", "findIndex", "findLast", "findLastIndex"].filter((name) => typeof probeArray[name] === "function").map((name) => [name, probeArray[name]])),
  string: new Map(["charAt", "endsWith", "startsWith", "substr", "substring", "slice", "toLocaleLowerCase", "toLocaleUpperCase", "toLowerCase", "toUpperCase", "trim", "trimEnd", "trimStart"].filter((name) => typeof probeString[name] === "function").map((name) => [name, probeString[name]])),
  date: new Map(["setDate", "setTime", "setFullYear", "setMonth", "setHours", "setMinutes", "setSeconds", "setMilliseconds", "setUTCDate", "setUTCFullYear", "setUTCMonth", "setUTCHours", "setUTCMinutes", "setUTCSeconds", "setUTCMilliseconds"].map((name) => [name, probeDate[name]])),
  min: Math.min,
  max: Math.max,
  getTime: probeDate.getTime
};
// Stryker's swaps (StrykerJS 10.1.1); a name it removes has none.
const probeSwaps = {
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
  const builtin = probeBuiltins.array.get(name);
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
      if (name === "filter") recordProbeOutcome(site, result.length !== length ? "differs" : "same");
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
            const other = Reflect.apply(probeBuiltins.array.get(name === "some" ? "every" : "some"), receiver, [pure]);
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
    const before = probeBuiltins.array.get("slice").call(receiver);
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
    recordProbeOutcome(site, result.length !== length ? "differs" : "same");
  } catch {
  }
  return result;
}
function probeStringCall(site, receiver, name, args) {
  const builtin = probeBuiltins.string.get(name);
  const result = Reflect.apply(builtin, receiver, args);
  try {
    if (probeRemoved.has(name)) recordProbeOutcome(site, Object.is(result, receiver) ? "same" : "differs");
    else if (probeSwaps[name] !== void 0) {
      if (!probeAllPrimitive(args)) recordProbeOutcome(site, "unknown");
      else {
        let other, threw = false;
        try {
          other = Reflect.apply(probeBuiltins.string.get(probeSwaps[name]), receiver, args);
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
  const builtin = probeBuiltins.date.get(name);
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
        other = Reflect.apply(probeBuiltins.date.get(probeSwaps[name]), copy, args);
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
      if (Object.getPrototypeOf(receiver) === probeArray && probeBuiltins.array.has(name) && receiver[name] === probeBuiltins.array.get(name))
        call = (args) => probeArrayCall(site, receiver, name, arrow, args, pure);
    } else if (typeof receiver === "string") {
      if (probeBuiltins.string.has(name) && probeString[name] === probeBuiltins.string.get(name))
        call = (args) => probeStringCall(site, receiver, name, args);
    } else if (receiver instanceof Date) {
      if (Object.getPrototypeOf(receiver) === probeDate && probeBuiltins.date.has(name) && receiver[name] === probeBuiltins.date.get(name))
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
function optionalSelect(shortId, continuedId, value) {
  coverageHit(value === null || value === void 0 ? shortId : continuedId);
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
  const steps = file.selectionSteps[tree][leaf];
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
  const points = file.selectionChoices[tree][to][from];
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
function optionalCallBegin(shortId, continuedId) {
  return { shortId, continuedId, reached: false, continued: false };
}
function optionalCallReached(frame, value) {
  frame.reached = true;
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
function optionalCallContinued(frame) {
  frame.continued = true;
  return optionalCallEmptySpread;
}
function optionalCallEnd(frame, value) {
  if (frame.reached)
    coverageHit(frame.continued ? frame.continuedId : frame.shortId);
  return value;
}
// The site's state, read after the chain: 0 not reached, 1 reached and
// short-circuited, 2 called. Short and continued are two V2 points.
function optionalCallEndV2(file, first, value, state) {
  if (state)
    coverageHitV2(file, state === 2 ? first + 1 : first);
  return value;
}
function defaultSelected(defaultId, value, inferredName) {
  var _a8;
  pendingDefaults.set(defaultId, ((_a8 = pendingDefaults.get(defaultId)) != null ? _a8 : 0) + 1);
  return applyInferredName(value, inferredName);
}
function defaultEntered(defaultId, providedId) {
  var _a8;
  const pending = (_a8 = pendingDefaults.get(defaultId)) != null ? _a8 : 0;
  if (pending > 0) {
    pendingDefaults.set(defaultId, pending - 1);
    coverageHit(defaultId);
  } else {
    coverageHit(providedId);
  }
}
// The same count per default, in a slot of the file's typed array instead of
// a Map keyed by the default's id, and the outcome recorded through the V2
// point check, which ends at one comparison once it fired in this context.
// lru-cache's set and get destructure options with defaults: the Map and the
// two calls behind each were a third of a hot loop.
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
function tryBegin(successId, catchId) {
  return { successId, catchId, caught: false };
}
function tryCatch(frame, value) {
  // Record the outcome the moment it is known, not when the construct is left.
  // The commit used to sit in the generated `finally`, and `process.exit()` in
  // a catch body skips `finally` -- so a catch that ran and whose statements
  // were credited was still reported as never entered. Statement probes fire
  // in place and survived, which is what made the report contradict itself.
  if (!frame.caught) {
    frame.caught = true;
    coverageHit(frame.catchId);
  }
  return value;
}
function tryEnd(frame) {
  // Completing without catching is only knowable here.
  if (!frame.caught) coverageHit(frame.successId);
}
function loopBegin(zeroId, enteredId) {
  return { zeroId, enteredId, entered: false };
}
function loopEntered(frame) {
  // Same reason as tryCatch: a loop body that exits the process would
  // otherwise report zero iterations. Guarded so a loop still counts once,
  // however many times it iterates.
  if (!frame.entered) {
    frame.entered = true;
    coverageHit(frame.enteredId);
  }
}
function loopEnd(frame) {
  if (!frame.entered) coverageHit(frame.zeroId);
}
function mcdcBegin(id, width) {
  if (!state.decisions.has(id)) {
    state.decisions.set(id, { id, vectors: /* @__PURE__ */ new Map() });
  }
  return {
    id,
    values: Array.from({ length: width }, () => null)
  };
}
function mcdcCondition(frame, index, value) {
  frame.values[index] = Boolean(value);
  return value;
}
function mcdcEnd(frame, value) {
  const decision = builtinMapGet.call(state.decisions, frame.id);
  if (!decision)
    return value;
  const vector = { values: frame.values, outcome: Boolean(value) };
  const key = vectorKey(vector);
  builtinMapSet.call(decision.vectors, key, vector);
  const timestampMs = Date.now();
  const phaseId = currentPhaseId();
  if (isBrowser) {
    if (recordBrowserEvent("decision", decision.id, vector, timestampMs, phaseId, "browser"))
      persistBrowser();
  } else if (state.runtimeSnapshots) {
    recordBrowserEvent("decision", decision.id, vector, timestampMs, phaseId, "server");
  } else {
    appendServerDecision(phaseId ? { type: "decision", id: decision.id, vector, timestampMs, phaseId } : { type: "decision", id: decision.id, vector, timestampMs });
  }
  return value;
}
// Value capture (`supercov --capture-values`): for each call of a measured
// first-party function, the arguments and `this` at entry, the result (or the
// thrown value) at exit -- an async function's once it settles -- and the
// calls it made to code outside the measured sources, in order. Only files
// instrumented with capture on call these helpers. Nothing here runs user
// code: values are read through property descriptors, never through getters,
// `toJSON`, iterators a program can replace, or proxies (which are marked,
// not read). A record is one JSON line in the run's server evidence,
// `values/<writer>.values`, which publication archives with the rest.
var captureBuiltins = {
  apply: Reflect.apply,
  construct: Reflect.construct,
  ownKeys: Reflect.ownKeys,
  descriptor: Object.getOwnPropertyDescriptor,
  prototypeOf: Object.getPrototypeOf,
  isArray: Array.isArray,
  stringify: JSON.stringify,
  objectIs: Object.is,
  isFinite: Number.isFinite,
  mapEntries: Map.prototype.entries,
  setValues: Set.prototype.values,
  dateTime: Date.prototype.getTime,
  errorIsPrototypeOf: Object.prototype.isPrototypeOf,
  errorPrototype: Error.prototype,
  objectPrototype: Object.prototype,
  promiseThen: Promise.prototype.then,
  regexpSource: Object.getOwnPropertyDescriptor(RegExp.prototype, "source").get,
  regexpFlags: Object.getOwnPropertyDescriptor(RegExp.prototype, "flags").get,
  weakMapGet: WeakMap.prototype.get,
  weakMapSet: WeakMap.prototype.set,
  mapGet: Map.prototype.get,
  mapSet: Map.prototype.set,
  setHas: Set.prototype.has,
  setAdd: Set.prototype.add,
  stringIndexOf: String.prototype.indexOf,
  regexpTest: RegExp.prototype.test,
  functionToString: Function.prototype.toString,
  decodeURIComponent,
  // Taken before any test can fake them: a suite's fake timers must not
  // see, or run, the writer's flush.
  setTimeout: typeof setTimeout === "function" ? setTimeout : void 0,
  now: Date.now
};
var captureTypes;
function captureUtilTypes() {
  if (captureTypes !== void 0)
    return captureTypes;
  captureTypes = null;
  try {
    const getBuiltinModule = typeof process !== "undefined" ? process.getBuiltinModule : void 0;
    const util = getBuiltinModule == null ? void 0 : getBuiltinModule("node:util");
    if (util && util.types)
      captureTypes = util.types;
  } catch (e) {
  }
  return captureTypes;
}
// Strings in these shapes are credentials wherever they appear: provider API
// keys (a digit among them, so a long snake_case name is not one), bearer and
// basic authorization values, GitHub, Slack, AWS, Google and npm tokens,
// JWTs, private keys, credentials in a URL or its query.
var CAPTURE_CREDENTIAL = /(?:\b(?:sk|rk|pk)[-_](?:(?:live|test|proj|ant|svcacct|admin|api)[-_])?(?=[A-Za-z0-9_-]*[0-9])[A-Za-z0-9_-]{16,}|\b[Bb]earer\s+[A-Za-z0-9._~+/=-]{8,}|\b[Bb]asic\s+[A-Za-z0-9+/=]{12,}|\bgh[pousr]_[A-Za-z0-9]{30,}|\bgithub_pat_[A-Za-z0-9_]{20,}|\bxox[abposr]-[A-Za-z0-9-]{10,}|\bAKIA[0-9A-Z]{16}\b|\bAIza[0-9A-Za-z_-]{35}|\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.|-----BEGIN [A-Z ]*PRIVATE KEY-----|\bnpm_[A-Za-z0-9]{36}\b|[?&](?:[Aa]pi[_-]?[Kk]ey|[Aa]ccess[_-]?[Tt]oken|[Aa]uth[_-]?[Tt]oken|[Tt]oken|[Ss]ecret|[Pp]assword|[Kk]ey)=[^&\s#]{6,}|:\/\/[^/\s:@]+:[^/\s@]+@)/;
// An environment variable whose name says it holds a secret: its value is
// never written, wherever it turns up.
var CAPTURE_SECRET_NAME = /KEY|TOKEN|SECRET|PASSWORD|PASSWD|PASSPHRASE|CREDENTIAL|AUTH|PRIVATE|SESSION|COOKIE|SIGNATURE|SALT/i;
function captureNumber(env, name, fallback) {
  const value = Number(env[name]);
  return Number.isSafeInteger(value) && value > 0 ? value : fallback;
}
function captureConfiguration() {
  const env = typeof process !== "undefined" && process.env ? process.env : {};
  const secrets = [];
  const named = {};
  try {
    for (const name of String(env.SUPERCOV_CAPTURE_SECRETS || "").split(",")) {
      if (name.trim())
        named[name.trim()] = true;
    }
    for (const name of Object.keys(env)) {
      if (name === "PWD" || name === "OLDPWD" || name.indexOf("SUPERCOV_") === 0)
        continue;
      const value = env[name];
      if (typeof value === "string" && value.length >= 8 && (named[name] || CAPTURE_SECRET_NAME.test(name)))
        secrets.push(value);
    }
  } catch (e) {
  }
  return {
    // The first distinct calls kept per function per test, and the calls
    // looked at before a function that repeats itself is left alone.
    calls: captureNumber(env, "SUPERCOV_CAPTURE_CALLS", 20),
    attempts: captureNumber(env, "SUPERCOV_CAPTURE_ATTEMPTS", 1e3),
    depth: captureNumber(env, "SUPERCOV_CAPTURE_DEPTH", 8),
    nodes: captureNumber(env, "SUPERCOV_CAPTURE_NODES", 2e3),
    string: captureNumber(env, "SUPERCOV_CAPTURE_STRING", 8192),
    bytes: captureNumber(env, "SUPERCOV_CAPTURE_BYTES", 65536),
    effects: captureNumber(env, "SUPERCOV_CAPTURE_EFFECTS", 256),
    total: captureNumber(env, "SUPERCOV_CAPTURE_TOTAL", 256 * 1024 * 1024),
    secrets,
    secretNames: named
  };
}
function captureShared() {
  let shared = runtimeGlobal.__SUPERCOV_CAPTURE__;
  if (shared)
    return shared;
  shared = {
    current: null,
    config: captureConfiguration(),
    functionIds: /* @__PURE__ */ new WeakMap(),
    // Functions an import or a global gave, by the name their calls are
    // recorded under: so named wherever they are passed or called.
    callees: /* @__PURE__ */ new WeakMap(),
    nextFunctionId: 1,
    // Each function by what it is: the measured code's own (1), the
    // engine's (2), or anything else (3), whose calls are effects.
    functionKinds: /* @__PURE__ */ new WeakMap(),
    // Each prototype by what its instances are: hosts, or the measured
    // code's own class (its name, file and line), or values written whole.
    classes: /* @__PURE__ */ new WeakMap(),
    hostIds: /* @__PURE__ */ new WeakMap(),
    nextHostId: 1,
    effectPromises: /* @__PURE__ */ new WeakMap(),
    files: /* @__PURE__ */ new Map(),
    lines: [],
    pendingBytes: 0,
    writtenBytes: 0,
    writer: void 0,
    sequence: 0,
    stopped: false,
    flushScheduled: false,
    environment: null
  };
  runtimeGlobal.__SUPERCOV_CAPTURE__ = shared;
  flushOnTermination(() => captureFlush(shared));
  shared.environment = captureEnvironment(shared);
  return shared;
}
// What the process ran with, as the code reads it without a call: written
// once per process, first, as `{"v":1,"kind":"environment","env":"<id>",
// "values":{...}}`; each record names it by `"env":"<id>"`, which the query
// numbers. An environment variable's value is redacted as any value is.
function captureEnvironment(shared) {
  const values = [];
  const add = (name, read) => {
    try {
      const value = read();
      if (value !== void 0)
        values.push(captureBuiltins.stringify(name) + ":" + captureBuiltins.stringify(value));
    } catch (e) {
    }
  };
  const proc = typeof process !== "undefined" ? process : void 0;
  const builtin = (name) => {
    const getBuiltinModule = proc ? proc.getBuiltinModule : void 0;
    return getBuiltinModule == null ? void 0 : getBuiltinModule(name);
  };
  if (proc) {
    add("process.platform", () => proc.platform);
    add("process.arch", () => proc.arch);
    add("process.version", () => proc.version);
    add("process.versions.node", () => proc.versions && proc.versions.node);
    add("process.cwd()", () => proc.cwd());
    add("process.execPath", () => proc.execPath);
  }
  add("os.EOL", () => builtin("node:os").EOL);
  add("os.homedir()", () => builtin("node:os").homedir());
  add("os.tmpdir()", () => builtin("node:os").tmpdir());
  add("path.sep", () => builtin("node:path").sep);
  try {
    const env = proc && proc.env ? proc.env : {};
    const names = Object.keys(env).sort();
    const entries = [];
    for (const name of names) {
      if (name.indexOf("SUPERCOV_") === 0)
        continue;
      const value = env[name];
      if (typeof value !== "string")
        continue;
      const secret = shared.config.secretNames[name] || CAPTURE_SECRET_NAME.test(name) || captureSecret(shared, value);
      entries.push(captureBuiltins.stringify(name) + ":" + (secret ? '{"$":"redacted"}' : captureBuiltins.stringify(value)));
    }
    values.push('"process.env":{' + entries.join(",") + "}");
  } catch (e) {
  }
  const text = "{" + values.join(",") + "}";
  const id = captureHash(text);
  captureAppend(shared, '{"v":1,"kind":"environment","env":' + captureBuiltins.stringify(id) + ',"values":' + text + "}\n");
  return id;
}
function captureSecret(shared, text) {
  if (text.length < 8)
    return false;
  const secrets = shared.config.secrets;
  for (let index = 0; index < secrets.length; index += 1) {
    if (captureBuiltins.apply(captureBuiltins.stringIndexOf, text, [secrets[index]]) !== -1)
      return true;
  }
  return captureBuiltins.apply(captureBuiltins.regexpTest, CAPTURE_CREDENTIAL, [text]);
}
// One snapshot: a moment's values written as JSON fragments. An object met
// twice is given an id where it was first written (its placeholder filled
// in), and is a reference after.
function captureContext(shared, ids) {
  return { shared, ids, out: [], seen: /* @__PURE__ */ new Map(), nodes: 0 };
}
function captureOwnName(value) {
  try {
    const name = captureBuiltins.descriptor(value, "name");
    if (name && "value" in name && typeof name.value === "string")
      return name.value;
  } catch (e) {
  }
  return "";
}
// Whether an object can be read through its descriptors without running
// code of the program's: never a proxy, and nothing at all where Node cannot
// tell one.
function captureReadable(object) {
  const types = captureUtilTypes();
  return types !== null && !types.isProxy(object);
}
function captureConstructorName(prototype) {
  let current = prototype;
  for (let depth = 0; current && depth < 32; depth += 1) {
    if (!captureReadable(current))
      return "";
    try {
      const constructor = captureBuiltins.descriptor(current, "constructor");
      if (constructor && "value" in constructor && typeof constructor.value === "function")
        return captureOwnName(constructor.value);
      current = captureBuiltins.prototypeOf(current);
    } catch (e) {
      return "";
    }
  }
  return "";
}
function captureDataValue(object, key) {
  const descriptor = captureBuiltins.descriptor(object, key);
  if (descriptor === void 0)
    return { absent: true };
  if (!("value" in descriptor))
    return { accessor: true };
  return { value: descriptor.value };
}
function capturePlainPrototype(prototype) {
  if (prototype === null || prototype === captureBuiltins.objectPrototype)
    return true;
  // Another realm's Object.prototype (a vm context, a Jest environment).
  try {
    return captureBuiltins.prototypeOf(prototype) === null && captureConstructorName(prototype) === "Object";
  } catch (e) {
    return false;
  }
}
function captureFunctionId(shared, value) {
  let id = captureBuiltins.apply(captureBuiltins.weakMapGet, shared.functionIds, [value]);
  if (id === void 0) {
    id = shared.nextFunctionId++;
    captureBuiltins.apply(captureBuiltins.weakMapSet, shared.functionIds, [value, id]);
  }
  return id;
}
// The instrumenter puts the directive "__scvfp" in each function of the
// measured code, and "__scvfp:class:<line>:<file>" in each class: the
// function's own source text says whose it is.
function captureSource(value) {
  try {
    return captureBuiltins.apply(captureBuiltins.functionToString, value, []);
  } catch (e) {
    return "";
  }
}
// 1: the measured code's own; 2: the engine's (`Array.prototype.push`); 3:
// anything else -- a test's fake, a package's function, a bound function.
function captureFunctionKind(shared, value) {
  let kind = captureBuiltins.apply(captureBuiltins.weakMapGet, shared.functionKinds, [value]);
  if (kind !== void 0)
    return kind;
  const types = captureUtilTypes();
  if (types === null || types.isProxy(value)) {
    kind = 3;
  } else {
    const text = captureSource(value);
    if (captureBuiltins.apply(captureBuiltins.stringIndexOf, text, ["__scvfp"]) !== -1)
      kind = 1;
    else if (captureBuiltins.apply(captureBuiltins.stringIndexOf, text, ["{ [native code] }"]) !== -1 && captureBuiltins.apply(captureBuiltins.stringIndexOf, captureOwnName(value), ["bound "]) !== 0)
      kind = 2;
    else
      kind = 3;
  }
  captureBuiltins.apply(captureBuiltins.weakMapSet, shared.functionKinds, [value, kind]);
  return kind;
}
function captureConstructorOf(prototype) {
  let current = prototype;
  for (let depth = 0; current && depth < 32; depth += 1) {
    if (!captureReadable(current))
      return void 0;
    try {
      const constructor = captureBuiltins.descriptor(current, "constructor");
      if (constructor && "value" in constructor && typeof constructor.value === "function")
        return constructor.value;
      current = captureBuiltins.prototypeOf(current);
    } catch (e) {
      return void 0;
    }
  }
  return void 0;
}
// What an object of a prototype (not a plain object's) is, judged once per
// prototype from its constructor: the measured code's class (with where it
// is defined), a value the engine defines and the record writes whole (a
// Map, an Error, a typed array), or a host.
function captureClass(shared, value, prototype) {
  let known = captureBuiltins.apply(captureBuiltins.weakMapGet, shared.classes, [prototype]);
  if (known !== void 0)
    return known;
  const types = captureUtilTypes();
  const constructor = captureConstructorOf(prototype);
  const name = constructor === void 0 ? "" : captureOwnName(constructor);
  if (constructor === void 0 || types === null || types.isTypedArray(value) || types.isArrayBuffer(value) || types.isSharedArrayBuffer(value) || types.isDataView(value) || types.isMap(value) || types.isSet(value) || types.isDate(value) || types.isRegExp(value) || types.isPromise(value) || types.isWeakMap(value) || types.isWeakSet(value) || types.isBoxedPrimitive(value) || types.isGeneratorObject(value) || types.isMapIterator(value) || types.isSetIterator(value) || types.isNativeError(value) || captureBuiltins.apply(captureBuiltins.errorIsPrototypeOf, captureBuiltins.errorPrototype, [value])) {
    known = { host: false, name, file: void 0, line: 0 };
  } else {
    // Anything else not of the measured code's own classes is a host, an
    // object of the engine's own (`process`, an `Intl` formatter) among them.
    const kind = captureFunctionKind(shared, constructor);
    known = { host: kind !== 1, name, file: void 0, line: 0 };
    if (kind === 1) {
      const text = captureSource(constructor);
      const at = captureBuiltins.apply(captureBuiltins.stringIndexOf, text, ["__scvfp:class:"]);
      if (at !== -1) {
        const match = /^(\d+):([A-Za-z0-9%._~\/-]*)/.exec(text.slice(at + 14));
        if (match) {
          try {
            known.file = captureBuiltins.decodeURIComponent(match[2]);
            known.line = Number(match[1]);
          } catch (e) {
          }
        }
      }
    }
  }
  captureBuiltins.apply(captureBuiltins.weakMapSet, shared.classes, [prototype, known]);
  return known;
}
// A host's id, or 0 for a value that is no host.
function captureHostId(shared, value) {
  if (value === null || typeof value !== "object")
    return 0;
  const id = captureBuiltins.apply(captureBuiltins.weakMapGet, shared.hostIds, [value]);
  if (id !== void 0)
    return id;
  const types = captureUtilTypes();
  if (types === null || captureBuiltins.isArray(value) || types.isProxy(value))
    return 0;
  const prototype = captureBuiltins.prototypeOf(value);
  if (capturePlainPrototype(prototype) || !captureClass(shared, value, prototype).host)
    return 0;
  const fresh = shared.nextHostId++;
  captureBuiltins.apply(captureBuiltins.weakMapSet, shared.hostIds, [value, fresh]);
  return fresh;
}
function captureBase64(bytes) {
  try {
    if (capturedBuffer)
      return capturedBuffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
  } catch (e) {
  }
  return "";
}
function captureWriteProps(context, object, depth, skip) {
  const out = context.out;
  out.push('"props":[');
  let first = true;
  const keys = captureBuiltins.ownKeys(object);
  for (let index = 0; index < keys.length; index += 1) {
    const key = keys[index];
    if (typeof key !== "string" || skip && skip[key])
      continue;
    let descriptor;
    try {
      descriptor = captureBuiltins.descriptor(object, key);
    } catch (e) {
      descriptor = { get: true, enumerable: true };
    }
    if (!descriptor || !descriptor.enumerable)
      continue;
    if (!first)
      out.push(",");
    first = false;
    out.push("[", captureBuiltins.stringify(key), ",");
    if ("value" in descriptor)
      captureWrite(context, descriptor.value, depth + 1);
    else
      out.push('{"$":"accessor"}');
    out.push("]");
  }
  out.push("]");
}
function captureWrite(context, value, depth) {
  const out = context.out;
  const config = context.shared.config;
  context.nodes += 1;
  switch (typeof value) {
    case "undefined":
      out.push('{"$":"undefined"}');
      return;
    case "boolean":
      out.push(value ? "true" : "false");
      return;
    case "number":
      if (captureBuiltins.isFinite(value))
        out.push(captureBuiltins.objectIs(value, -0) ? '{"$":"num","v":"-0"}' : String(value));
      else
        out.push(value !== value ? '{"$":"num","v":"NaN"}' : value > 0 ? '{"$":"num","v":"Infinity"}' : '{"$":"num","v":"-Infinity"}');
      return;
    case "bigint":
      out.push('{"$":"bigint","v":"', String(value), '"}');
      return;
    case "string":
      if (value.length > config.string)
        out.push('{"$":"cut"}');
      else if (captureSecret(context.shared, value))
        out.push('{"$":"redacted"}');
      else
        out.push(captureBuiltins.stringify(value));
      return;
    case "symbol":
      out.push('{"$":"symbol"}');
      return;
    default:
      break;
  }
  if (value === null) {
    out.push("null");
    return;
  }
  if (depth > config.depth || context.nodes > config.nodes) {
    out.push('{"$":"cut"}');
    return;
  }
  const types = captureUtilTypes();
  if (types === null) {
    out.push('{"$":"cut"}');
    return;
  }
  if (types.isProxy(value)) {
    out.push('{"$":"proxy"}');
    return;
  }
  if (typeof value === "function") {
    const shared = context.shared;
    const id = captureFunctionId(shared, value);
    // Named where an import or a global gave it, `fn#<id>` where it is
    // neither the measured code's nor the engine's: its calls are effects.
    let callee = captureBuiltins.apply(captureBuiltins.weakMapGet, shared.callees, [value]);
    if (callee === void 0 && captureFunctionKind(shared, value) === 3)
      callee = "fn#" + id;
    out.push('{"$":"fn","name":', captureBuiltins.stringify(captureOwnName(value)), ',"id":', String(id), callee === void 0 ? "}" : ',"callee":' + captureBuiltins.stringify(callee) + "}");
    return;
  }
  if (value === runtimeGlobal) {
    out.push('{"$":"ext","name":"globalThis"}');
    return;
  }
  const seen = captureBuiltins.apply(captureBuiltins.mapGet, context.seen, [value]);
  if (seen !== void 0) {
    if (seen.id === void 0) {
      seen.id = context.ids.next++;
      out[seen.slot] = seen.array ? '{"$":"array","id":' + seen.id + ',"items":' : ',"id":' + seen.id;
      if (seen.array)
        out[seen.close] = "}";
    }
    out.push('{"$":"ref","id":', String(seen.id), "}");
    return;
  }
  if (captureBuiltins.isArray(value)) {
    const entry = { slot: out.length, close: 0, array: true, id: void 0 };
    out.push("");
    captureBuiltins.apply(captureBuiltins.mapSet, context.seen, [value, entry]);
    out.push("[");
    const length = captureDataValue(value, "length").value >>> 0;
    for (let index = 0; index < length; index += 1) {
      if (index > 0)
        out.push(",");
      if (context.nodes > config.nodes) {
        out.push('{"$":"cut"}');
        break;
      }
      let element;
      try {
        element = captureDataValue(value, String(index));
      } catch (e) {
        element = { accessor: true };
      }
      if (element.absent) {
        context.nodes += 1;
        out.push('{"$":"hole"}');
      } else if (element.accessor) {
        context.nodes += 1;
        out.push('{"$":"accessor"}');
      } else {
        captureWrite(context, element.value, depth + 1);
      }
    }
    out.push("]");
    entry.close = out.length;
    out.push("");
    return;
  }
  if (types && (types.isTypedArray(value) || types.isDataView(value) || types.isArrayBuffer(value) || types.isSharedArrayBuffer(value))) {
    const bytes = types.isArrayBuffer(value) || types.isSharedArrayBuffer(value) ? new Uint8Array(value) : value;
    if (bytes.byteLength > config.bytes)
      out.push('{"$":"cut"}');
    else
      out.push('{"$":"bytes","b64":"', captureBase64(bytes), '"}');
    return;
  }
  if (types && types.isDate(value)) {
    const time = captureBuiltins.apply(captureBuiltins.dateTime, value, []);
    out.push('{"$":"date","v":', time === time ? String(time) : "null", "}");
    return;
  }
  if (types && types.isRegExp(value)) {
    out.push('{"$":"regexp","source":', captureBuiltins.stringify(captureBuiltins.apply(captureBuiltins.regexpSource, value, [])), ',"flags":', captureBuiltins.stringify(captureRegExpFlags(value)), "}");
    return;
  }
  if (types && (types.isPromise(value) || types.isWeakMap(value) || types.isWeakSet(value) || types.isModuleNamespaceObject(value) || types.isBoxedPrimitive(value) || types.isGeneratorObject(value) || types.isMapIterator(value) || types.isSetIterator(value))) {
    if (types.isPromise(value))
      out.push('{"$":"promise"}');
    else
      out.push('{"$":"class","name":', captureBuiltins.stringify(types.isModuleNamespaceObject(value) ? "Module" : captureConstructorName(captureBuiltins.prototypeOf(value))), ',"props":[]}');
    return;
  }
  const entry = { slot: 0, close: 0, array: false, id: void 0 };
  if (types && types.isMap(value)) {
    out.push('{"$":"map"');
    entry.slot = out.length;
    out.push("", ',"entries":[');
    captureBuiltins.apply(captureBuiltins.mapSet, context.seen, [value, entry]);
    const iterator = captureBuiltins.apply(captureBuiltins.mapEntries, value, []);
    let first = true;
    for (let step = iterator.next(); !step.done; step = iterator.next()) {
      if (!first)
        out.push(",");
      first = false;
      if (context.nodes > config.nodes) {
        out.push('{"$":"cut"}');
        break;
      }
      out.push("[");
      captureWrite(context, step.value[0], depth + 1);
      out.push(",");
      captureWrite(context, step.value[1], depth + 1);
      out.push("]");
    }
    out.push("]}");
    return;
  }
  if (types && types.isSet(value)) {
    out.push('{"$":"set"');
    entry.slot = out.length;
    out.push("", ',"items":[');
    captureBuiltins.apply(captureBuiltins.mapSet, context.seen, [value, entry]);
    const iterator = captureBuiltins.apply(captureBuiltins.setValues, value, []);
    let first = true;
    for (let step = iterator.next(); !step.done; step = iterator.next()) {
      if (!first)
        out.push(",");
      first = false;
      if (context.nodes > config.nodes) {
        out.push('{"$":"cut"}');
        break;
      }
      captureWrite(context, step.value, depth + 1);
    }
    out.push("]}");
    return;
  }
  const prototype = captureBuiltins.prototypeOf(value);
  const isError = types ? types.isNativeError(value) || captureBuiltins.apply(captureBuiltins.errorIsPrototypeOf, captureBuiltins.errorPrototype, [value]) : captureBuiltins.apply(captureBuiltins.errorIsPrototypeOf, captureBuiltins.errorPrototype, [value]);
  if (isError) {
    let name = "Error";
    let current = value;
    for (let level = 0; current && level < 32 && captureReadable(current); level += 1) {
      const found = captureBuiltins.descriptor(current, "name");
      if (found) {
        if ("value" in found && typeof found.value === "string")
          name = found.value;
        break;
      }
      current = captureBuiltins.prototypeOf(current);
    }
    const message = captureDataValue(value, "message");
    out.push('{"$":"error"');
    entry.slot = out.length;
    out.push("", ',"name":');
    captureBuiltins.apply(captureBuiltins.mapSet, context.seen, [value, entry]);
    captureWrite(context, name, depth + 1);
    out.push(',"message":');
    captureWrite(context, message.absent || message.accessor ? "" : message.value, depth + 1);
    out.push(",");
    captureWriteProps(context, value, depth, { message: true, stack: true, name: true });
    out.push("}");
    return;
  }
  const plain = capturePlainPrototype(prototype);
  if (plain) {
    out.push('{"$":"object"');
  } else {
    const known = captureClass(context.shared, value, prototype);
    if (known.host) {
      // An instance of a class the measured code does not define (a socket,
      // a server, a package's client): a handle, not its internals; what
      // the code does with it is recorded as effects of `host#<id>`.
      const id = captureHostId(context.shared, value);
      out.push('{"$":"host","class":', captureBuiltins.stringify(known.name), ',"id":', String(id), ',"callee":"host#', String(id), '"}');
      return;
    }
    out.push('{"$":"class","name":', captureBuiltins.stringify(known.name));
    if (known.file !== void 0)
      out.push(',"file":', captureBuiltins.stringify(known.file), ',"line":', String(known.line));
  }
  entry.slot = out.length;
  out.push("", ",");
  captureBuiltins.apply(captureBuiltins.mapSet, context.seen, [value, entry]);
  captureWriteProps(context, value, depth, null);
  out.push("}");
}
var captureFlagGetters = (function() {
  const getters = [];
  for (const [name, flag] of [["hasIndices", "d"], ["global", "g"], ["ignoreCase", "i"], ["multiline", "m"], ["dotAll", "s"], ["unicode", "u"], ["unicodeSets", "v"], ["sticky", "y"]]) {
    const descriptor = Object.getOwnPropertyDescriptor(RegExp.prototype, name);
    if (descriptor && descriptor.get)
      getters.push([descriptor.get, flag]);
  }
  return getters;
})();
function captureRegExpFlags(value) {
  let flags = "";
  for (let index = 0; index < captureFlagGetters.length; index += 1) {
    if (captureBuiltins.apply(captureFlagGetters[index][0], value, []))
      flags += captureFlagGetters[index][1];
  }
  return flags;
}
// One value, written whole, or a mark that it could not be.
function captureValue(shared, ids, value) {
  const context = captureContext(shared, ids);
  try {
    captureWrite(context, value, 0);
    return context.out.join("");
  } catch (e) {
    return '{"$":"cut"}';
  }
}
// `this` and the arguments, as one snapshot: an object they share is one.
function captureHead(shared, ids, thisValue, args) {
  const context = captureContext(shared, ids);
  try {
    context.out.push('"this":');
    captureWrite(context, thisValue, 0);
    context.out.push(',"args":[');
    const length = args.length;
    for (let index = 0; index < length; index += 1) {
      if (index > 0)
        context.out.push(",");
      captureWrite(context, args[index], 1);
    }
    context.out.push("]");
    return context.out.join("");
  } catch (e) {
    return '"this":{"$":"cut"},"args":[{"$":"cut"}]';
  }
}
function captureTest() {
  try {
    const scope = currentRequestContext().scope;
    return scope && typeof scope.testId === "string" ? scope.testId : null;
  } catch (e) {
    return null;
  }
}
// A file's functions, as the instrumenter numbered them: each its name, the
// line it starts on, the name it is exported as, and whether it is async.
function captureFile(file, sites) {
  const shared = captureShared();
  const known = captureBuiltins.apply(captureBuiltins.mapGet, shared.files, [file]);
  const registered = { file, sites: [] };
  for (let index = 0; index < sites.length; index += 1) {
    const site = sites[index];
    const prefix = '{"v":1,"env":' + captureBuiltins.stringify(shared.environment) + ',"file":' + captureBuiltins.stringify(file) + ',"fn":' + captureBuiltins.stringify(site[0]) + ',"line":' + site[1] + ',"export":' + captureBuiltins.stringify(site[2]) + ',"test":';
    const previous = known && known.sites[index];
    registered.sites.push({ prefix, async: site[3] === 1, tests: previous && previous.prefix === prefix ? previous.tests : /* @__PURE__ */ new Map() });
  }
  captureBuiltins.apply(captureBuiltins.mapSet, shared.files, [file, registered]);
  return registered;
}
var captureInert = {
  r(value) {
    return value;
  },
  t() {
  },
  x() {
  },
  su(value) {
    return value;
  },
  re(value) {
    return value;
  },
  rj() {
  }
};
function CaptureFrame(shared, site, test, bucket, head) {
  this.shared = shared;
  this.site = site;
  this.test = test;
  this.bucket = bucket;
  this.head = head;
  this.ids = { next: 1 };
  this.effects = [];
  this.effectsCut = false;
  this.inEffect = 0;
  this.ended = false;
  this.outcome = 0;
  this.value = void 0;
  this.pending = false;
  this.awaiting = void 0;
  this.saved = shared.current;
  this.parent = shared.current;
  this.at = test === null ? captureBuiltins.now() : 0;
}
CaptureFrame.prototype.r = function(value) {
  this.outcome = 1;
  this.value = value;
  return value;
};
CaptureFrame.prototype.t = function(error) {
  this.outcome = 2;
  this.value = error;
  // Thrown by an awaited call outside the code: that call rejected with it.
  const awaited = this.awaiting;
  this.awaiting = void 0;
  if (awaited !== void 0 && awaited !== null && (typeof awaited === "object" || typeof awaited === "function")) {
    const effect = captureBuiltins.apply(captureBuiltins.weakMapGet, this.shared.effectPromises, [awaited]);
    if (effect !== void 0 && effect.settled === void 0)
      effect.settled = '"throw":' + captureValue(this.shared, effect.ids, error);
  }
};
CaptureFrame.prototype.su = function(value) {
  if (this.shared.current === this)
    this.shared.current = this.saved;
  this.awaiting = value;
  return value;
};
CaptureFrame.prototype.re = function(value) {
  if (this.shared.current !== this) {
    this.saved = this.shared.current;
    this.shared.current = this;
  }
  const awaited = this.awaiting;
  this.awaiting = void 0;
  if (awaited !== null && (typeof awaited === "object" || typeof awaited === "function")) {
    const effect = captureBuiltins.apply(captureBuiltins.weakMapGet, this.shared.effectPromises, [awaited]);
    if (effect !== void 0 && effect.settled === void 0)
      effect.settled = '"result":' + captureValue(this.shared, effect.ids, value);
  }
  return value;
};
CaptureFrame.prototype.rj = function(error) {
  const awaited = this.awaiting;
  this.awaiting = void 0;
  this.re(void 0);
  if (awaited !== null && (typeof awaited === "object" || typeof awaited === "function")) {
    const effect = captureBuiltins.apply(captureBuiltins.weakMapGet, this.shared.effectPromises, [awaited]);
    if (effect !== void 0 && effect.settled === void 0)
      effect.settled = '"throw":' + captureValue(this.shared, effect.ids, error);
  }
};
CaptureFrame.prototype.x = function(fallback) {
  const shared = this.shared;
  if (shared.current === this)
    shared.current = this.saved;
  this.ended = true;
  if (this.outcome === 0) {
    this.outcome = 1;
    this.value = fallback;
  }
  const value = this.value;
  const types = this.site.async && this.outcome === 1 ? captureUtilTypes() : null;
  if (types && types.isPromise(value)) {
    // The async function's promise adopts this one, which handles it: a
    // reaction of ours changes nothing the program can see.
    const frame = this;
    try {
      captureBuiltins.apply(captureBuiltins.promiseThen, value, [function(settled) {
        frame.value = settled;
        captureCommit(frame);
      }, function(reason) {
        frame.outcome = 2;
        frame.value = reason;
        captureCommit(frame);
      }]);
      return;
    } catch (e) {
    }
  }
  captureCommit(this);
};
function captureHash(text) {
  let first = 2166136261;
  let second = 5381;
  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    first = Math.imul(first ^ code, 16777619);
    second = Math.imul(second, 33) ^ code;
  }
  return (first >>> 0).toString(36) + ":" + (second >>> 0).toString(36) + ":" + text.length;
}
function captureEffectText(effect) {
  return "{" + effect.head + "," + (effect.settled || effect.out || '"result":{"$":"cut"}') + (effect.read ? ',"read":true' : "") + "}";
}
function captureCommit(frame) {
  const shared = frame.shared;
  // A closure the function made holds its frame, and the frame must not
  // hold the program's values once they are written: a value kept alive
  // here would change what the program's garbage collection frees.
  const value = frame.value;
  frame.value = void 0;
  frame.awaiting = void 0;
  frame.saved = null;
  if (shared.stopped)
    return;
  try {
    const outcome = (frame.outcome === 2 ? '"throw":' : '"result":') + captureValue(shared, frame.ids, value);
    const effects = [];
    for (let index = 0; index < frame.effects.length; index += 1)
      effects.push(captureEffectText(frame.effects[index]));
    if (frame.effectsCut)
      effects.push('{"callee":"$cut"}');
    const body = frame.head + "," + outcome + ',"effects":[' + effects.join(",") + "]";
    const bucket = frame.bucket;
    const hash = captureHash(body);
    if (captureBuiltins.apply(captureBuiltins.setHas, bucket.seen, [hash]) || bucket.seen.size >= shared.config.calls)
      return;
    captureBuiltins.apply(captureBuiltins.setAdd, bucket.seen, [hash]);
    const line = frame.site.prefix + captureBuiltins.stringify(frame.test) + (frame.test === null ? ',"at":' + frame.at : "") + "," + body + "}\n";
    captureAppend(shared, line);
  } catch (e) {
  }
}
function captureBucket(site, test) {
  const key = test === null ? "\0" : test;
  let bucket = captureBuiltins.apply(captureBuiltins.mapGet, site.tests, [key]);
  if (bucket === void 0) {
    bucket = { seen: /* @__PURE__ */ new Set(), attempts: 0 };
    captureBuiltins.apply(captureBuiltins.mapSet, site.tests, [key, bucket]);
  }
  return bucket;
}
// A call of a measured function begins: its frame, or an inert one where the
// function has had its calls in this test, or capture has stopped.
function captureEnter(file, index, thisValue, args) {
  const shared = runtimeGlobal.__SUPERCOV_CAPTURE__ || captureShared();
  if (shared.stopped)
    return captureInert;
  try {
    const site = file.sites[index];
    const test = captureTest();
    const bucket = captureBucket(site, test);
    if (bucket.seen.size >= shared.config.calls || bucket.attempts >= shared.config.attempts)
      return captureInert;
    bucket.attempts += 1;
    const ids = { next: 1 };
    const frame = new CaptureFrame(shared, site, test, bucket, captureHead(shared, ids, thisValue, args));
    frame.ids = ids;
    shared.current = frame;
    return frame;
  } catch (e) {
    return captureInert;
  }
}
// The frames a call outside the measured code is part of: the running one
// and each it was called from, until one waiting on a call outside itself
// (what that call does is its answer, not more of its calls).
function captureActive(shared) {
  const frames = [];
  let frame = shared.current;
  for (let depth = 0; frame && depth < 64; depth += 1) {
    if (frame.inEffect > 0)
      break;
    if (!frame.ended)
      frames.push(frame);
    frame = frame.parent;
  }
  return frames;
}
function captureNameCallee(shared, name, callee) {
  if (typeof callee === "function" && captureBuiltins.apply(captureBuiltins.weakMapGet, shared.callees, [callee]) === void 0)
    captureBuiltins.apply(captureBuiltins.weakMapSet, shared.callees, [callee, name]);
}
// Whether a call outside the measured code now is part of a captured call.
function captureLive(shared) {
  let frame = shared.current;
  for (let depth = 0; frame && depth < 64; depth += 1) {
    if (frame.inEffect > 0)
      return false;
    if (!frame.ended)
      return true;
    frame = frame.parent;
  }
  return false;
}
// How an effect is made and recorded: a call whose `this` is named for the
// import or global it is on, a construction, a read of `process.env`, a call
// whose `this` is written as a value, a read of a host's property.
var CAPTURE_NAMED = 0;
var CAPTURE_CONSTRUCT = 1;
var CAPTURE_ENV = 2;
var CAPTURE_CALL = 3;
var CAPTURE_HOST_READ = 4;
function captureEffect(name, receiver, callee, args, kind) {
  const shared = runtimeGlobal.__SUPERCOV_CAPTURE__;
  const read = kind === CAPTURE_ENV || kind === CAPTURE_HOST_READ;
  // Only an import's or a global's name follows the function elsewhere.
  if (shared && (kind === CAPTURE_NAMED || kind === CAPTURE_CONSTRUCT))
    captureNameCallee(shared, name, callee);
  const frames = shared && !shared.stopped && shared.current ? captureActive(shared) : [];
  if (frames.length === 0) {
    if (read)
      return receiver[args[0]];
    return kind === CAPTURE_CONSTRUCT ? captureBuiltins.construct(callee, args) : captureBuiltins.apply(callee, receiver, args);
  }
  const ids = { next: 1 };
  const effect = { head: "", out: "", settled: void 0, ids, read };
  try {
    let head;
    if (kind === CAPTURE_CALL) {
      head = captureHead(shared, ids, receiver, args);
    } else if (kind === CAPTURE_HOST_READ) {
      head = captureHead(shared, ids, receiver, []);
    } else {
      const hash = name.indexOf("#");
      const dot = name.lastIndexOf(".");
      const thisText = kind !== CAPTURE_NAMED || receiver === void 0 ? '{"$":"undefined"}' : '{"$":"ext","name":' + captureBuiltins.stringify(dot > hash ? name.slice(0, dot) : name) + "}";
      head = captureHead(shared, ids, void 0, args).replace('"this":{"$":"undefined"}', '"this":' + thisText);
    }
    effect.head = '"callee":' + captureBuiltins.stringify(name) + "," + head;
  } catch (e) {
    effect.head = '"callee":' + captureBuiltins.stringify(name) + ',"this":{"$":"cut"},"args":[]';
  }
  for (let index = 0; index < frames.length; index += 1) {
    const frame = frames[index];
    if (frame.effects.length < shared.config.effects)
      frame.effects.push(effect);
    else
      frame.effectsCut = true;
    frame.inEffect += 1;
  }
  let result;
  try {
    if (read)
      result = receiver[args[0]];
    else
      result = kind === CAPTURE_CONSTRUCT ? captureBuiltins.construct(callee, args) : captureBuiltins.apply(callee, receiver, args);
  } catch (error) {
    effect.out = '"throw":' + captureValue(shared, ids, error);
    for (let index = 0; index < frames.length; index += 1)
      frames[index].inEffect -= 1;
    throw error;
  }
  for (let index = 0; index < frames.length; index += 1)
    frames[index].inEffect -= 1;
  const types = captureUtilTypes();
  if (!read && types && types.isPromise(result)) {
    // Settled where a measured function awaits it (`re`), or left a promise.
    effect.out = '"result":{"$":"promise"}';
    captureBuiltins.apply(captureBuiltins.weakMapSet, shared.effectPromises, [result, effect]);
  } else if (kind === CAPTURE_ENV && typeof args[0] === "string" && typeof result === "string" && (shared.config.secretNames[args[0]] || CAPTURE_SECRET_NAME.test(args[0]))) {
    effect.out = '"result":{"$":"redacted"}';
  } else {
    effect.out = '"result":' + captureValue(shared, ids, result);
  }
  return result;
}
// `f(...)` where `f` is imported or a global: the call, recorded.
function captureCall(name, callee, ...args) {
  return captureEffect(name, void 0, callee, args, CAPTURE_NAMED);
}
// `a.b(...)`: the method is read off its receiver before the arguments are
// evaluated, as the call itself would; the call is made with them.
function captureMethod(name, receiver, key) {
  const callee = receiver[key];
  return function(...args) {
    return captureEffect(name, receiver, callee, args, CAPTURE_NAMED);
  };
}
function captureNew(name, callee, ...args) {
  return captureEffect(name, void 0, callee, args, CAPTURE_CONSTRUCT);
}
// An import or global read as a value: the value, a function among them
// named for what it is, so a call of it through a variable is recorded under
// that name and a record of it as a value carries it.
function captureValueOf(name, value) {
  if (typeof value === "function")
    captureNameCallee(runtimeGlobal.__SUPERCOV_CAPTURE__ || captureShared(), name, value);
  return value;
}
// The name a call of a function outside the measured code is recorded
// under: the import or global it came from, or `fn#<id>`, the id its value
// is written with.
function captureCalleeName(shared, callee) {
  const name = captureBuiltins.apply(captureBuiltins.weakMapGet, shared.callees, [callee]);
  return name === void 0 ? "fn#" + captureFunctionId(shared, callee) : name;
}
// `f(...)` with `f` a parameter or variable of the code's own: recorded
// unless `f` is the measured code's own function or the engine's.
function captureDynamic(callee, ...args) {
  const shared = runtimeGlobal.__SUPERCOV_CAPTURE__;
  if (shared === void 0 || typeof callee !== "function" || shared.current === null || shared.stopped)
    return callee(...args);
  const name = captureBuiltins.apply(captureBuiltins.weakMapGet, shared.callees, [callee]);
  if (name !== void 0)
    return captureEffect(name, void 0, callee, args, CAPTURE_NAMED);
  if (!captureLive(shared) || captureFunctionKind(shared, callee) !== 3)
    return captureBuiltins.apply(callee, void 0, args);
  return captureEffect(captureCalleeName(shared, callee), void 0, callee, args, CAPTURE_CALL);
}
// `receiver.key(...)`, the method read before the arguments, as the call
// itself reads it: recorded as `host#<id>.key` where the receiver is a host,
// as `fn#<id>` (or its import's name) where the method is neither the
// measured code's own nor the engine's.
function captureInvoke(receiver, key, callee, label, ...args) {
  if (typeof callee !== "function")
    throw new TypeError(label + " is not a function");
  const shared = runtimeGlobal.__SUPERCOV_CAPTURE__;
  if (shared === void 0 || shared.current === null || shared.stopped)
    return captureBuiltins.apply(callee, receiver, args);
  const kind = captureFunctionKind(shared, callee);
  if (kind === 1 || !captureLive(shared))
    return captureBuiltins.apply(callee, receiver, args);
  const host = captureHostId(shared, receiver);
  if (host !== 0)
    return captureEffect("host#" + host + "." + String(key), receiver, callee, args, CAPTURE_CALL);
  if (kind === 2)
    return captureBuiltins.apply(callee, receiver, args);
  return captureEffect(captureCalleeName(shared, callee), receiver, callee, args, CAPTURE_CALL);
}
// `receiver.key` read: recorded as `host#<id>.get key` where the receiver
// is a host.
function captureGet(receiver, key) {
  const shared = runtimeGlobal.__SUPERCOV_CAPTURE__;
  if (shared === void 0 || shared.current === null || shared.stopped || receiver === null || typeof receiver !== "object")
    return receiver[key];
  const host = captureHostId(shared, receiver);
  if (host === 0 || typeof key === "symbol" || !captureLive(shared))
    return receiver[key];
  return captureEffect("host#" + host + ".get " + String(key), receiver, void 0, [key], CAPTURE_HOST_READ);
}
// `process.env.X` and `process.env[x]`: the value read, recorded.
function captureRead(name, receiver, key) {
  return captureEffect(name, receiver, void 0, [key], CAPTURE_ENV);
}
function captureAppend(shared, line) {
  if (shared.writtenBytes + shared.pendingBytes > shared.config.total) {
    shared.stopped = true;
    return;
  }
  shared.lines.push(line);
  shared.pendingBytes += line.length;
  if (shared.pendingBytes >= 4 * 1024 * 1024) {
    captureFlush(shared);
  } else if (!shared.flushScheduled) {
    shared.flushScheduled = true;
    try {
      captureBuiltins.setTimeout(() => {
        shared.flushScheduled = false;
        captureFlush(shared);
      }, 1e3).unref();
    } catch (e) {
      shared.flushScheduled = false;
    }
  }
}
function captureFlush(shared) {
  if (shared.lines.length === 0)
    return;
  const text = shared.lines.join("");
  shared.lines = [];
  shared.writtenBytes += shared.pendingBytes;
  shared.pendingBytes = 0;
  const fs = getFs();
  const runId = typeof process !== "undefined" && process.env ? process.env.SUPERCOV_RUN_ID : void 0;
  if (!fs || !runId)
    return;
  try {
    const directory = serverRunEvidenceDirectory(runId) + "/values";
    if (shared.writer === void 0) {
      makeEvidenceDirectory(fs, directory);
      shared.writer = `${backgroundWriterToken()}${backgroundWriterToken()}`;
    }
    fs.appendFileSync(`${directory}/${shared.writer}.values`, text);
  } catch (e) {
  }
}
const directRuntimeApi = {
  captureFile,
  captureEnter,
  captureCall,
  captureMethod,
  captureNew,
  captureRead,
  captureValueOf,
  captureDynamic,
  captureInvoke,
  captureGet,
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
  defaultEntered,
  defaultEnteredV2,
  defaultSelected,
  defaultSelectedV2,
  enableRuntimeSnapshotEvidence,
  flushBufferedBackgroundEvidence,
  flushBufferedServerEvidence,
  loopBegin,
  loopEnd,
  loopEntered,
  mcdcBegin,
  mcdcCondition,
  mcdcEnd,
  mcdcEndV2,
  optionalCallBegin,
  optionalCallContinued,
  optionalCallEnd,
  optionalCallReached,
  optionalCallEndV2,
  optionalSelect,
  optionalSelectV2,
  renderedValueV2,
  parenthesizedAssignmentValue,
  phaseBelongsToAttempt,
  registerProbeV2,
  resetCoverage,
  selectionBegin,
  selectionEnd,
  selectionRight,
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
  tryBegin,
  tryCatch,
  tryEnd,
  withCoverageCarrier,
  withNodeAssertionPhase,
  bindNodeAssertionPhase,
  openNodeAssertionPhase,
  withRequestPhase,
  writeExclusiveBackgroundRecord
};
if (globalThis.__SUPERCOV_DIRECT_RUNTIME__ == null)
  globalThis.__SUPERCOV_DIRECT_RUNTIME__ = directRuntimeApi;
if (typeof process !== "undefined" && process.__SUPERCOV_DIRECT_RUNTIME__ == null)
  process.__SUPERCOV_DIRECT_RUNTIME__ = directRuntimeApi;
export {
  captureFile,
  captureEnter,
  captureCall,
  captureMethod,
  captureNew,
  captureRead,
  captureValueOf,
  captureDynamic,
  captureInvoke,
  captureGet,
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
  defaultEntered,
  defaultEnteredV2,
  defaultSelected,
  defaultSelectedV2,
  enableRuntimeSnapshotEvidence,
  flushBufferedBackgroundEvidence,
  flushBufferedServerEvidence,
  flushOnTermination,
  loopBegin,
  loopEnd,
  loopEntered,
  mcdcBegin,
  mcdcCondition,
  mcdcEnd,
  mcdcEndV2,
  optionalCallBegin,
  optionalCallContinued,
  optionalCallEnd,
  optionalCallReached,
  optionalCallEndV2,
  optionalSelect,
  optionalSelectV2,
  renderedValueV2,
  parenthesizedAssignmentValue,
  phaseBelongsToAttempt,
  registerProbeV2,
  resetCoverage,
  selectionBegin,
  selectionEnd,
  selectionRight,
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
  tryBegin,
  tryCatch,
  tryEnd,
  withCoverageCarrier,
  withNodeAssertionPhase,
  bindNodeAssertionPhase,
  openNodeAssertionPhase,
  withRequestPhase,
  writeExclusiveBackgroundRecord
};
