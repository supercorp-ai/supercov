import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import Module from "node:module";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";

import {
  decodeCoverageScope,
  encodeCoverageScope,
} from "../../runtime/javascript/transport.cjs";
import { inferTestProvenance, specFile, testTags } from "../../runtime/javascript/provenance.cjs";
import { measuredFiles } from "../../runtime/javascript/processStart.cjs";
import { registrationLocation } from "../../runtime/javascript/runnerEvidence.cjs";
import {
  discoverWorkspaceMapping,
  guestCoverageEnvironment,
  scopeCapabilityCache,
  wrapCapabilityObject,
  wrapImportedCapability,
} from "../../runtime/javascript/launchSupervisor.cjs";
import { journalEvents } from "./fixtures/attempt-events.mjs";
import { inPage, testSnapshot, TEST_SNAPSHOT } from "./fixtures/snapshots.mjs";

test("a test is in the file that led to it, past a library, a helper and the module loader", () => {
  const original = Error.prepareStackTrace;
  const limit = Error.stackTraceLimit;
  const context = process.env.NODE_TEST_CONTEXT;
  const at = (...frames) => {
    Error.prepareStackTrace = () => ["Error", ...frames.map(frame => `    at ${frame}`)].join("\n");
    try { return registrationLocation(); }
    finally { Error.prepareStackTrace = original; }
  };
  const library = "prop (/app/node_modules/proplib/index.js:2:3)";
  const caller = { file: "/app/node_modules/proplib/index.js", line: 2, column: 3 };
  try {
    // The test file itself: the first of its frames, whoever loaded it.
    const direct = at("/app/test/a.js:4:1", "/app/test/a.js:9:1", "Module._compile (node:internal/modules/cjs/loader:1:2)", "/app/test/index.js:1:1");
    assert.deepEqual(direct.test, { file: "/app/test/a.js", line: 4, column: 1 });
    assert.deepEqual(direct.caller, direct.test);
    const url = pathToFileURL("/app/test/a.js").href;
    assert.deepEqual(at(library, `${url}:4:1`, "ModuleJob.run (node:internal/modules/esm/module_job:1:2)"),
      { caller, test: { file: url, line: 4, column: 1 } });
    assert.deepEqual(at("define (/app/support/define.js:3:5)", "/app/test/a.js:4:1").test, { file: "/app/test/a.js", line: 4, column: 1 });
    // Supercov's own frames are no one's, and a URL that names no file none.
    const own = `wrapped (${resolve(import.meta.dirname, "../../runtime/javascript/nodeTest.cjs")}:3:5)`;
    assert.deepEqual(at(own, "/app/test/a.js:4:1").test.file, "/app/test/a.js");
    assert.deepEqual(at("file:///app%2Ftest/a.js:4:1", "/app/test/b.js:5:1").test.file, "/app/test/b.js");
    // Nothing of the project's on the stack: the file the process runs, where
    // node --test started it for one, and else what called.
    process.env.NODE_TEST_CONTEXT = "child-v8";
    assert.deepEqual(at(library), { caller, test: { file: process.argv[1] } });
    assert.deepEqual(at(), { caller: {}, test: { file: process.argv[1] } });
    process.env.NODE_TEST_CONTEXT = "";
    assert.deepEqual(at(library), { caller, test: caller });
    // The author's limit is as it was, one that keeps no frame included.
    Error.stackTraceLimit = 0;
    assert.deepEqual(registrationLocation(), { caller: {}, test: {} });
    assert.equal(Error.stackTraceLimit, 0);
    Error.prepareStackTrace = () => { throw new Error("formatter"); };
    Error.stackTraceLimit = 5;
    assert.deepEqual(registrationLocation(), { caller: {}, test: {} });
    assert.equal(Error.stackTraceLimit, 5);
  } finally {
    Error.prepareStackTrace = original;
    Error.stackTraceLimit = limit;
    if (context === undefined) delete process.env.NODE_TEST_CONTEXT;
    else process.env.NODE_TEST_CONTEXT = context;
  }
});

test("a mapped callback keeps its worker file without guessing a line", () => {
  const format = Error.prepareStackTrace;
  const entry = process.argv[1];
  const root = resolve("sample");
  const copy = resolve(root, "copy");
  const file = resolve(copy, "test", "one.js");
  const saved = new Map(["SUPERCOV_PROJECT_ROOT", "SUPERCOV_SOURCE_PROJECT_ROOT", "NODE_TEST_CONTEXT"]
    .map(key => [key, process.env[key]]));
  const sources = measuredFiles();
  const name = "lib/callback.js";
  const present = sources.has(name);
  const at = (...frames) => {
    Error.prepareStackTrace = () => ["Error", ...frames.map(frame => `    at ${frame}`)].join("\n");
    return registrationLocation();
  };
  try {
    process.env.NODE_TEST_CONTEXT = "child-v8";
    process.env.SUPERCOV_PROJECT_ROOT = copy;
    process.env.SUPERCOV_SOURCE_PROJECT_ROOT = root;
    process.argv[1] = file;
    const helper = `${resolve(copy, "test", "helper.js")}:3:2`;
    const outer = resolve(root, name);
    const callback = `${outer}:84:11`;
    sources.delete(name);
    assert.equal(at(helper, callback).test.file, outer);
    sources.add(name);
    assert.deepEqual(at(helper, callback).test, { file });
    assert.deepEqual(at(helper, `${file}:2:7`, callback).test, { file, line: 2, column: 7 });
    assert.equal(at(helper, callback, "Module._compile (node:internal/modules/cjs/loader:1:2)").test.file, outer);
    process.env.NODE_TEST_CONTEXT = "";
    assert.equal(at(helper, callback).test.file, outer);
  } finally {
    if (!present) sources.delete(name);
    else sources.add(name);
    process.argv[1] = entry;
    Error.prepareStackTrace = format;
    for (const [key, value] of saved) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
});

test("a Playwright test is in the spec the runner loaded, not where test() was called", () => {
  assert.equal(specFile({ _requireFile: "/app/a.spec.ts", location: { file: "/app/node_modules/lib/index.js" } }), "/app/a.spec.ts");
  assert.equal(specFile({ _requireFile: "", file: "/app/b.spec.ts" }), "/app/b.spec.ts");
  assert.equal(specFile({ location: { file: "/app/c.spec.ts" } }), "/app/c.spec.ts");
});

test("test registration parses whole paths and never substitutes a deeper stack frame", () => {
  const original = Error.prepareStackTrace;
  try {
    for (const [frame, file] of [
      ["at file:///project%20(ü)/tests/nodeTest.mjs:12:3", "file:///project%20(ü)/tests/nodeTest.mjs"],
      ["at register (/project (ü)/tests/runnerEvidence.mjs:12:3)", "/project (ü)/tests/runnerEvidence.mjs"],
      ["at async /project (ü)/tests/runtime.mjs:12:3", "/project (ü)/tests/runtime.mjs"],
      ["at register (C:\\project (ü)\\tests\\nodeTest.cjs:12:3)", "C:\\project (ü)\\tests\\nodeTest.cjs"],
      ["at register (\\\\server\\share (ü)\\tests\\nodeTest.cjs:12:3)", "\\\\server\\share (ü)\\tests\\nodeTest.cjs"],
      ["at file://server/share%20(ü)/tests/nodeTest.mjs:12:3", "file://server/share%20(ü)/tests/nodeTest.mjs"],
    ]) {
      Error.prepareStackTrace = () => `Error\n    ${frame}\n    at /wrong/deeper.mjs:99:1`;
      assert.deepEqual(registrationLocation().caller, { file, line: 12, column: 3 });
    }
    for (const formatter of [
      () => [],
      () => "Error\n    at opaque\n    at /wrong/deeper.mjs:99:1",
      () => { throw new Error("formatter"); },
    ]) {
      Error.prepareStackTrace = formatter;
      assert.deepEqual(registrationLocation().caller, {});
      assert.equal(Error.prepareStackTrace, formatter);
    }
  } finally {
    Error.prepareStackTrace = original;
  }
});

test("native assertion fallback tolerates opaque or throwing stack formatters", () => {
  const adapter = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/nodeAssertAdapter.cjs")).href;
  const runtime = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href;
  const child = spawnSync(process.execPath, ["--input-type=module", "--eval", `
    import native from 'node:assert/strict';
    import { createNodeAssertAdapter } from ${JSON.stringify(adapter)};
    import { withCoverageCarrier, takeNodeAssertionPhases } from ${JSON.stringify(runtime)};
    const assert = createNodeAssertAdapter(native, 'node:assert/strict');
    const scope = { version: 1, runId: 'r', workerId: 'w', testId: 't', testKey: 'k', retry: 0, attemptId: 'a' };
    const original = Error.prepareStackTrace;
    const formatters = [() => [], () => 'opaque stack', () => { throw new Error('formatter'); }];
    for (const formatter of formatters) {
      Error.prepareStackTrace = formatter;
      await withCoverageCarrier({ version: 1, scope }, async () => { assert.equal(await Promise.resolve(4), 4); });
      if (Error.prepareStackTrace !== formatter) throw new Error('formatter was replaced');
    }
    Error.prepareStackTrace = original;
    process.stdout.write(JSON.stringify(takeNodeAssertionPhases(scope)));
  `], { encoding: "utf8", timeout: 10000 });
  assert.equal(child.status, 0, child.stderr);
  const phases = JSON.parse(child.stdout);
  assert.equal(phases.length, 3);
  assert.ok(phases.every(p => p.status === "passed" && p.source === undefined));
});

test("an assertion inside a validator callback records its own passing phase", () => {
  // B22. assert.throws(fn, validator) is the standard way to assert *what* an
  // error says rather than merely that one was thrown, so the inner assertions
  // are the interesting ones. Every nested phase used to be skipped, leaving
  // them with no passing occurrence -- and an assertion with no passing
  // occurrence can never earn credit, however carefully it is mapped.
  //
  // What must still be skipped is the same call seen twice: the module proxy
  // firing inside the lexical wrapper the instrumenter emits.
  const adapter = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/nodeAssertAdapter.cjs")).href;
  const runtime = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href;
  const child = spawnSync(process.execPath, ["--input-type=module", "--eval", `
    import native from 'node:assert/strict';
    import { createNodeAssertAdapter } from ${JSON.stringify(adapter)};
    import { withCoverageCarrier, takeNodeAssertionPhases, withNodeAssertionPhase } from ${JSON.stringify(runtime)};
    const assert = createNodeAssertAdapter(native, 'node:assert/strict');
    const scope = { version: 1, runId: 'r', workerId: 'w', testId: 't', testKey: 'k', retry: 0, attemptId: 'a' };
    await withCoverageCarrier({ version: 1, scope }, async () => {
      // What the instrumenter emits: a lexical wrapper per authored site.
      withNodeAssertionPhase('node:assert/strict.throws', 'tests/t.test.js:3:3', () =>
        assert.throws(
          () => { throw new Error('Invalid access count 0 for session-b'); },
          (error) => {
            withNodeAssertionPhase('node:assert/strict.match', 'tests/t.test.js:5:5', () =>
              assert.match(error.message, /Invalid access count 0/));
            withNodeAssertionPhase('node:assert/strict.match', 'tests/t.test.js:6:5', () =>
              assert.match(error.message, /session-b/));
            return true;
          },
        ));
    });
    process.stdout.write(JSON.stringify(takeNodeAssertionPhases(scope)));
  `], { encoding: "utf8", timeout: 10000 });
  assert.equal(child.status, 0, child.stderr);
  const phases = JSON.parse(child.stdout);
  const sources = phases.map(phase => phase.source);
  assert.deepEqual(
    sources,
    ["tests/t.test.js:3:3", "tests/t.test.js:5:5", "tests/t.test.js:6:5"],
    "each authored site records once, in the order the phases open",
  );
  assert.ok(phases.every(phase => phase.status === "passed"), JSON.stringify(phases));
  // The module proxy fires for each of these calls too. If its nested phase
  // were recorded, every site would appear twice.
  assert.equal(phases.length, 3, "the same call must not be recorded twice");
});

test("a phase is only honoured for the attempt that minted it", async () => {
  // A browser context shared by a whole worker keeps the previous test's last
  // phase in storage and in its cookie; tagging the next test's evidence with
  // it produced archives the engine rejected as referencing an unknown phase.
  const runtime = await import(pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href);
  assert.equal(runtime.phaseBelongsToAttempt("attempt-a:phase:2", "attempt-a"), true);
  assert.equal(runtime.phaseBelongsToAttempt("attempt-a:phase:2", "attempt-b"), false);
  assert.equal(runtime.phaseBelongsToAttempt("attempt-a:phase:2", "attempt"), false);
  assert.equal(runtime.phaseBelongsToAttempt(undefined, "attempt-a"), false);
  assert.equal(runtime.phaseBelongsToAttempt("attempt-a:phase:2", ""), false);
});

test("lexical native phases do not format an unused fallback stack or duplicate witnesses", () => {
  const adapter = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/nodeAssertAdapter.cjs")).href;
  const runtime = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href;
  const child = spawnSync(process.execPath, ["--input-type=module", "--eval", `
    import native from 'node:assert/strict';
    import { createNodeAssertAdapter } from ${JSON.stringify(adapter)};
    import { bindNodeAssertionPhase, withCoverageCarrier, takeNodeAssertionPhases } from ${JSON.stringify(runtime)};
    const assert = createNodeAssertAdapter(native, 'node:assert/strict');
    const scope = { version: 1, runId: 'r', workerId: 'w', testId: 't', testKey: 'k', retry: 0, attemptId: 'a' };
    let formatted = 0;
    const original = Error.prepareStackTrace;
    Error.prepareStackTrace = () => { formatted++; return 'opaque'; };
    await withCoverageCarrier({ version: 1, scope }, async () => {
      for (let n = 0; n < 100; n++)
        bindNodeAssertionPhase('node:assert/strict.equal', 'tests/a.mjs:1:1', assert, 'equal')(await Promise.resolve(4), 4);
    });
    Error.prepareStackTrace = original;
    process.stdout.write(JSON.stringify({ formatted, phases: takeNodeAssertionPhases(scope) }));
  `], { encoding: "utf8", timeout: 10000 });
  assert.equal(child.status, 0, child.stderr);
  const result = JSON.parse(child.stdout);
  assert.equal(result.formatted, 0);
  assert.equal(result.phases.length, 100);
  assert.ok(result.phases.every(p => p.source === "tests/a.mjs:1:1" && p.status === "passed"));
});

test("awaited assertion binding preserves call-reference evaluation and attempt identity", () => {
  const runtime = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href;
  const child = spawnSync(process.execPath, ["--input-type=module", "--eval", `
    import { bindNodeAssertionPhase, withCoverageCarrier, coverageCarrier, takeNodeAssertionPhases } from ${JSON.stringify(runtime)};
    const scope = id => ({ version: 1, runId: 'r', workerId: 'w', testId: id, testKey: id, retry: 0, attemptId: id });
    const a = scope('a'), b = scope('b');
    const events = [];
    const sentinel = new Error('target failure');
    let gets = 0;
    const receiver = { get equal() {
      gets++;
      events.push('get');
      return function (value) {
        if (this !== receiver || value !== 4) throw new Error('changed call reference');
        events.push('invoke:' + coverageCarrier().scope.attemptId);
        return undefined;
      };
    } };
    let release;
    const gate = new Promise(resolve => { release = resolve; });
    const pending = withCoverageCarrier({ version: 1, scope: a }, async () => {
      const result = bindNodeAssertionPhase('node:assert.equal', 'a:1:1', receiver, 'equal')(await gate);
      if (result !== undefined) throw new Error('changed return value');
    });
    await withCoverageCarrier({ version: 1, scope: b }, async () => {
      const value = await Promise.resolve(4);
      if (coverageCarrier().phaseId) throw new Error('borrowed phase');
      bindNodeAssertionPhase('node:assert.equal', 'b:1:1', receiver, 'equal')(value);
      try { bindNodeAssertionPhase('node:assert.equal', 'b:2:1', () => { throw sentinel; })(value); }
      catch (error) { if (error !== sentinel) throw error; }
      try { bindNodeAssertionPhase('node:assert.equal', 'b:3:1', receiver, 'equal')(await Promise.reject(sentinel)); }
      catch (error) { if (error !== sentinel) throw error; }
      // Calling a non-function evaluates its arguments before throwing TypeError.
      try { bindNodeAssertionPhase('node:assert.equal', 'b:4:1', { equal: 42 }, 'equal')(events.push('noncallable argument')); }
      catch (error) { if (!(error instanceof TypeError)) throw error; }
      // A throwing property access, in contrast, happens before the arguments.
      try { bindNodeAssertionPhase('node:assert.equal', 'b:5:1', { get equal() { throw sentinel; } }, 'equal')(events.push('forbidden argument')); }
      catch (error) { if (error !== sentinel) throw error; }
    });
    Object.defineProperty(receiver, 'equal', { value: () => { throw new Error('target was re-read'); } });
    release(4);
    await pending;
    if (gets !== 3) throw new Error('getter was not read exactly once per reference');
    process.stdout.write(JSON.stringify({ events, a: takeNodeAssertionPhases(a), b: takeNodeAssertionPhases(b) }));
  `], { encoding: "utf8", timeout: 10000 });
  assert.equal(child.status, 0, child.stderr);
  const result = JSON.parse(child.stdout);
  assert.deepEqual(result.events, ["get", "get", "invoke:b", "get", "noncallable argument", "invoke:a"]);
  assert.deepEqual(result.a.map(p => [p.source, p.status]), [["a:1:1", "passed"]]);
  assert.deepEqual(result.b.map(p => [p.source, p.status]), [
    ["b:1:1", "passed"], ["b:2:1", "failed"], ["b:4:1", "failed"],
  ]);
});

test("coverage scopes round-trip without losing worker, retry, or phase identity", () => {
  const scope = {
    version: 1,
    runId: "run",
    workerId: "worker-2",
    testId: "test",
    testKey: "key",
    retry: 3,
    attemptId: "attempt",
  };
  assert.deepEqual(decodeCoverageScope(encodeCoverageScope(scope)), scope);
});

test("test provenance prefers explicit, project, path, then runner defaults", () => {
  assert.equal(
    inferTestProvenance({ runner: "playwright", file: "tests/unit/a.ts" }).kind,
    "unit",
  );
  assert.equal(
    inferTestProvenance({
      runner: "playwright",
      file: "tests/unit/a.ts",
      project: "e2e-chromium",
    }).kind,
    "e2e",
  );
  assert.equal(
    inferTestProvenance({
      runner: "playwright",
      file: "tests/unit/a.ts",
      explicitKind: "integration",
    }).kind,
    "integration",
  );
});

test("a test's tags are the runner's and the @words of its titles, and a level tag is its kind", () => {
  assert.deepEqual(
    testTags(["@smoke", "api"], ["checkout @e2e", "pays @api", "mails x@y.com", undefined]),
    ["smoke", "api", "e2e"],
  );
  assert.deepEqual(testTags(undefined, ["no tags here"]), []);
  assert.deepEqual(testTags({ not: "a list" }, "not a list"), []);
  const tagged = inferTestProvenance({
    runner: "vitest",
    file: "tests/unit/cart.test.ts",
    tags: ["smoke", "E2E"],
  });
  assert.deepEqual(tagged, {
    runner: "vitest",
    kind: "e2e",
    source: "tag",
    tags: ["smoke", "E2E"],
  });
  // An explicit kind still wins, and the tags stay.
  assert.deepEqual(
    inferTestProvenance({
      runner: "vitest",
      file: "a.test.ts",
      explicitKind: "integration",
      tags: ["e2e"],
    }),
    { runner: "vitest", kind: "integration", source: "explicit", tags: ["e2e"] },
  );
  // A tag that names no level leaves the kind to the path.
  assert.equal(
    inferTestProvenance({ runner: "vitest", file: "tests/unit/a.test.ts", tags: ["api"] }).kind,
    "unit",
  );
});

test("a filename token never overrides a runner that can only drive the whole system", () => {
  // B14. `storefront-empire-integration.spec.ts` launched a real browser and
  // asserted rendered UI, and was labelled `integration` because its name held
  // that word. 102 lines were then reported as untouched by E2E while a browser
  // had demonstrably rendered them, and renaming the file changed the number
  // without changing the test.
  const kind = (runner, file) => inferTestProvenance({ runner, file }).kind;

  // A Playwright run is evidence; a word in a filename is a convention someone
  // may not have followed.
  assert.equal(
    kind("playwright", "tests/offline/features/storefront-empire-integration.spec.ts"),
    "e2e",
  );
  assert.equal(kind("playwright", "checkout-integration.spec.ts"), "e2e");

  // A directory is a deliberate choice about where a suite lives, so it still
  // outranks the runner.
  assert.equal(kind("playwright", "tests/integration/api.spec.ts"), "integration");
  assert.equal(kind("playwright", "tests/unit/a.ts"), "unit");

  // A spec inside an e2e directory used to come out as `integration`, because
  // the kind list is ordered `unit, component, integration, e2e` and the first
  // match won. Precedence is specificity now, not array position.
  assert.equal(kind("playwright", "tests/e2e/customer-integration.spec.ts"), "e2e");
  assert.equal(kind("vitest", "checkout-integration-e2e.test.ts"), "e2e");
  assert.equal(kind("vitest", "checkout-e2e-integration.test.ts"), "integration");

  // The nearest enclosing suite wins, and Windows separators are paths too.
  assert.equal(kind("playwright", "tests\\e2e\\win-integration.spec.ts"), "e2e");

  // Runners that run everything have no strong signal, so their filenames are
  // still read -- this is how camel-case conventions keep working.
  assert.equal(kind("vitest", "responseIntegration.test.ts"), "integration");
  assert.equal(kind("vitest", "gatewayE2e.test.ts"), "e2e");
  assert.equal(kind("vitest", "plain.test.ts"), "unit");
  assert.equal(
    inferTestProvenance({ runner: "vitest", file: "plain.test.ts" }).source,
    "runner-default",
  );

  // And what the author said still outranks all of it.
  assert.equal(
    inferTestProvenance({
      runner: "playwright",
      file: "tests/e2e/a.spec.ts",
      explicitKind: "integration",
    }).kind,
    "integration",
  );
  assert.equal(
    inferTestProvenance({
      runner: "playwright",
      file: "tests/e2e/a.spec.ts",
      project: "integration-suite",
    }).kind,
    "integration",
  );
});

test("remote launch mapping is provider-neutral and scopes reusable snapshots", () => {
  const mapping = discoverWorkspaceMapping(
    {
      arbitrary: {
        hostPath: resolve("/host/project"),
        guestPath: "/guest/workspace",
      },
    },
    resolve("/host/project"),
  );
  assert.deepEqual(mapping, {
    hostRoot: resolve("/host/project"),
    guestRoot: "/guest/workspace",
  });
  const scoped = scopeCapabilityCache(
    { snapshotTag: "base", unrelated: "unchanged" },
    "abcdef0123456789abcdef",
  );
  assert.match(scoped.value.snapshotTag, /^base-supercov-abcdef0123456789abcd$/);
  assert.equal(scoped.value.unrelated, "unchanged");
  const environment = guestCoverageEnvironment(mapping, {
    SUPERCOV_RUN_ID: "run",
    SUPERCOV_PROJECT_ROOT: resolve("/host/project"),
  });
  assert.equal(environment.SUPERCOV_PROJECT_ROOT, "/guest/workspace");
  assert.equal(environment.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST, "1");
  assert.ok(environment.NODE_OPTIONS.includes("--import=file:///guest/workspace/.supercov/node_modules/register.mjs"));
  const nested = discoverWorkspaceMapping(
    { hostPath: resolve("/host"), guestPath: "/guest mount" },
    resolve("/host/project/src"),
  );
  assert.equal(nested.guestRoot, "/guest mount/project/src");
  const guest = guestCoverageEnvironment(nested, {
    SUPERCOV_FILE: resolve(nested.hostRoot, "index.js"),
    SUPERCOV_URL: pathToFileURL(resolve(nested.hostRoot, "index.js")).href,
  });
  assert.equal(guest.SUPERCOV_FILE, "/guest mount/project/src/index.js");
  assert.equal(guest.SUPERCOV_URL, "file:///guest%20mount/project/src/index.js");
  assert.ok(guest.NODE_OPTIONS.includes("--import=file:///guest%20mount/project/src/.supercov/node_modules/register.mjs"));
  const samePlatform = discoverWorkspaceMapping(
    { hostPath: resolve("/host"), guestPath: resolve("/native") },
    resolve("/host/project"),
  );
  assert.equal(samePlatform.guestRoot, resolve("/native/project"));
});

test("capability proxies preserve frozen constructor and export properties", () => {
  class PrismaSessionStorage {}
  const wrappedConstructor = wrapImportedCapability(PrismaSessionStorage);
  assert.equal(wrappedConstructor, PrismaSessionStorage);
  assert.equal(wrappedConstructor.prototype, PrismaSessionStorage.prototype);
  assert.ok(new wrappedConstructor() instanceof PrismaSessionStorage);

  const registered = new Map([["session", wrappedConstructor]]);
  const instance = new PrismaSessionStorage();
  assert.equal(instance.constructor, registered.get("session"));

  class RestResource {}
  const exports = wrapImportedCapability({ RestResource });
  assert.equal(exports.RestResource, RestResource);
  assert.equal(exports.RestResource, exports.RestResource);
  class Product extends exports.RestResource {}
  assert.ok(new Product() instanceof RestResource);

  const capability = {};
  const fixed = () => "fixed";
  Object.defineProperty(capability, "fixed", {
    configurable: false,
    enumerable: true,
    writable: false,
    value: fixed,
  });
  const wrappedCapability = wrapCapabilityObject(capability, {
    hostRoot: "/host/project",
    guestRoot: "/guest/workspace",
  });
  assert.equal(wrappedCapability.fixed, fixed);
});

test("an execution-trace writer that meets a clone of itself rotates its log", {
  skip: process.platform === "win32",
}, () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-execution-clone-"));
  try {
    const child = spawnSync(
      process.execPath,
      [
        "--import",
        pathToFileURL(resolve("runtime/javascript/register.mjs")).href,
        "--input-type=module",
        "--eval",
        `import { readdirSync, appendFileSync } from "node:fs";
         import { spawnSync } from "node:child_process";
         spawnSync(process.execPath, ["-e", "0"]);
         const directory = ${JSON.stringify(root)};
         // This process's own log: the child's sits beside it, and which one a
         // directory lists first is the filesystem's choice.
         const [log] = readdirSync(directory).filter((name) => name.startsWith("execution.guest." + process.pid + "-"));
         appendFileSync(directory + "/" + log, JSON.stringify({ event: "from-a-clone" }) + String.fromCharCode(10));
         spawnSync(process.execPath, ["-e", "0"]);
         process.stdout.write(String(process.pid));`,
      ],
      {
        cwd: process.cwd(),
        env: { ...process.env, SUPERCOV_EXECUTION_LOG: resolve(root, "execution.jsonl"), SUPERCOV_EXECUTION_LOG_SHARD: "guest" },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    // Spawned children record their own logs; only the parent's must rotate.
    const parentPid = child.stdout.trim();
    const logs = readdirSync(root)
      .filter((name) => name.startsWith(`execution.guest.${parentPid}-`))
      .sort();
    assert.equal(logs.length, 2, `expected a rotated execution log after the clone, saw ${logs}`);
    for (const log of logs)
      for (const line of readFileSync(resolve(root, log), "utf8").trim().split("\n"))
        JSON.parse(line);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a child a crash signal ends or that fails is noted, and one a teardown stops is not", {
  skip: process.platform === "win32",
}, () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-execution-crash-"));
  try {
    const child = spawnSync(
      process.execPath,
      [
        "--import",
        pathToFileURL(resolve("runtime/javascript/register.mjs")).href,
        "--input-type=module",
        "--eval",
        `import { spawn, spawnSync, execFileSync } from "node:child_process";
         const crash = (signal) => ["-e", "process.kill(process.pid, '" + signal + "')"];
         spawnSync(process.execPath, crash("SIGSEGV"));
         // Through no shell: dash runs a command as its child and exits 134.
         try { execFileSync(process.execPath, crash("SIGABRT")); } catch {}
         spawnSync(process.execPath, crash("SIGTERM"));
         const ended = (launched) => new Promise((done) => launched.once("exit", done));
         await ended(spawn(process.execPath, crash("SIGBUS")));
         const stopped = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"]);
         stopped.kill("SIGKILL");
         await ended(stopped);
         spawnSync(process.execPath, ["-e", "process.exit(3)"]);
         try { execFileSync(process.execPath, ["-e", "process.exit(4)"]); } catch {}
         await ended(spawn(process.execPath, ["-e", "process.exit(5)"]));
         await ended(spawn(process.execPath, ["-e", "0"]));
         process.stdout.write(String(process.pid));`,
      ],
      {
        cwd: process.cwd(),
        env: { ...process.env, SUPERCOV_EXECUTION_LOG: resolve(root, "execution.jsonl") },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    const parentPid = Number(child.stdout);
    // The processes of a host share one log, each naming itself in its lines.
    assert.deepEqual(readdirSync(root), ["execution.host.jsonl"]);
    const events = readFileSync(resolve(root, "execution.host.jsonl"), "utf8").trimEnd().split("\n").map((line) => JSON.parse(line));
    const processes = events.filter((event) => event.event === "process");
    assert.equal(processes.length, new Set(processes.map((event) => event.pid)).size);
    const exits = events.filter((event) => event.event === "child-exit" && event.pid === parentPid);
    for (const exit of exits)
      assert.equal(processes.find((event) => event.pid === exit.child)?.ppid, parentPid);
    assert.deepEqual(
      exits.map((event) => event.signal ?? event.code),
      ["SIGSEGV", "SIGABRT", "SIGBUS", 3, 4, 5],
    );
    for (const exit of exits) {
      assert.equal(typeof exit.child, "number");
      assert.ok(exit.ranMs >= 0);
      assert.equal("signal" in exit && "code" in exit, false);
    }
    // The command with its arguments.
    assert.equal(exits[0].command, `${process.execPath} -e process.kill(process.pid, 'SIGSEGV')`);
    assert.equal(exits[3].command, `${process.execPath} -e process.exit(3)`);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a background writer that meets a clone of itself moves to a fresh shard", {
  skip: process.platform === "win32",
}, () => {
  // Pool VMs restored from one snapshot run clones of the same process with
  // the same pid and the same cached shard path; their appends tear each
  // other's lines. Simulate the clone by appending foreign bytes to the shard
  // between two records: the second record must land in a new shard, and the
  // first shard must keep only what this writer wrote before the clone.
  const root = mkdtempSync(resolve(tmpdir(), "supercov-background-clone-"));
  try {
    const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `import { readdirSync, appendFileSync } from "node:fs";
         const runtime = await import(${JSON.stringify(runtime)});
         runtime.coverageHit("before-clone");
         await new Promise((resolve) => setImmediate(resolve));
         const directory = ${JSON.stringify(resolve(root, "run-clone", "background"))};
         const [shard] = readdirSync(directory);
         appendFileSync(directory + "/" + shard, JSON.stringify({ type: "hit", id: "from-a-clone" }) + String.fromCharCode(10));
         runtime.coverageHit("after-clone");`,
      ],
      {
        cwd: process.cwd(),
        env: { ...process.env, SUPERCOV_RUN_ID: "run-clone", SUPERCOV_SERVER_EVIDENCE_ROOT: root },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    const directory = resolve(root, "run-clone", "background");
    const files = readdirSync(directory).sort();
    assert.equal(files.length, 2, `expected a second shard after the clone, saw ${files}`);
    const shards = files.map((file) => journalEvents(resolve(directory, file)));
    // Each shard is a writer of its own, and says first that it records
    // values; the clone's line is not that writer's first.
    assert.ok(shards.every((records) => records[0].type === "values"), JSON.stringify(shards));
    const ids = shards.map((records) => records.filter((record) => record.type !== "values").map((record) => record.id));
    assert.deepEqual(ids.flat().sort(), ["after-clone", "before-clone", "from-a-clone"]);
    assert.ok(ids.some((shard) => shard.length === 1 && shard[0] === "after-clone"));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("background evidence is on disk once its turn ends, before an uncatchable process death", {
  skip: process.platform === "win32",
}, () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-background-kill-"));
  try {
    const runtime = pathToFileURL(
      resolve("runtime/javascript/runtime.mjs"),
    ).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `const runtime = await import(${JSON.stringify(runtime)}); runtime.coverageHit("kill-safe-hit"); await new Promise((resolve) => setImmediate(resolve)); process.kill(process.pid, "SIGKILL");`,
      ],
      {
        cwd: process.cwd(),
        env: {
          ...process.env,
          SUPERCOV_RUN_ID: "run-kill-safe",
          SUPERCOV_SERVER_EVIDENCE_ROOT: root,
        },
        encoding: "utf8",
      },
    );
    assert.equal(child.signal, "SIGKILL");
    const directory = resolve(root, "run-kill-safe", "background");
    const files = readdirSync(directory);
    assert.equal(files.length, 1);
    const records = journalEvents(resolve(directory, files[0]));
    assert.deepEqual(records.map((record) => record.type), ["values", "hit"]);
    assert.equal(records[1].id, "kill-safe-hit");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("background records are written once per turn through one open shard", () => {
  // Under tap, AVA or Mocha every first hit is a background record, and each
  // one created the directory and opened and closed the shard around its
  // append: lru-cache's 10 ms TTL test spent over half its window there.
  const root = mkdtempSync(resolve(tmpdir(), "supercov-background-descriptor-"));
  try {
    const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `const fs = process.getBuiltinModule("node:fs");
         const calls = {};
         for (const name of ["mkdirSync", "openSync", "appendFileSync"]) {
           const original = fs[name];
           fs[name] = function (...args) {
             if (String(args[0]).startsWith(process.env.SUPERCOV_SERVER_EVIDENCE_ROOT)) {
               const key = name === "openSync" ? name + ":" + args[1] : name;
               calls[key] = (calls[key] || 0) + 1;
             }
             return original.apply(this, args);
           };
         }
         const runtime = await import(${JSON.stringify(runtime)});
         const opens = fs.openSync, writes = fs.writeSync;
         let appending, lineWrites = 0;
         fs.openSync = function (...args) { const fd = opens.apply(this, args); if (args[1] === "a") appending = fd; return fd; };
         fs.writeSync = function (...args) { if (args[0] === appending) lineWrites += 1; return writes.apply(this, args); };
         for (let turn = 0; turn < 10; turn += 1) {
           for (let index = 0; index < 10; index += 1) runtime.coverageHit("hit-" + (turn * 10 + index));
           await new Promise((resolve) => setImmediate(resolve));
         }
         calls.writeSync = lineWrites;
         process.stdout.write(JSON.stringify(calls));`,
      ],
      {
        cwd: process.cwd(),
        env: { ...process.env, SUPERCOV_RUN_ID: "run-descriptor", SUPERCOV_SERVER_EVIDENCE_ROOT: root },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    // The first turn creates the shard exclusively; each of the other nine is
    // one write through a descriptor opened once for appending.
    const calls = JSON.parse(child.stdout);
    assert.equal(calls.mkdirSync, 1, child.stdout);
    assert.equal(calls["openSync:a"], 1, child.stdout);
    assert.equal(calls.appendFileSync, undefined, child.stdout);
    assert.equal(calls.writeSync, 9, child.stdout);
    const directory = resolve(root, "run-descriptor", "background");
    const records = readdirSync(directory).flatMap((file) => journalEvents(resolve(directory, file)));
    // The writer's first record says it records values.
    assert.equal(records[0].type, "values");
    const ids = records.slice(1).map((record) => record.id);
    assert.deepEqual(ids.sort(), Array.from({ length: 100 }, (_, index) => `hit-${index}`).sort());
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("node:test keeps the sender of concurrent local Undici requests without changing the headers", () => {
  const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
  const child = spawnSync(process.execPath, ["--input-type=module", "--eval", `
    import http from "node:http";
    import assert from "node:assert/strict";
    // Like a direct import from Undici, this bypasses the global wrapper.
    const send = globalThis.fetch;
    const runtime = await import(${JSON.stringify(runtime)});
    const { followLocalRequests } = await import("./runtime/javascript/runnerEvidence.cjs");
    runtime.followNodeTests(followLocalRequests);
    const slot = runtime.strongSlot("src/a.js");
    const inTest = (id, body) => runtime.withCoverageCarrier({
      version: 1,
      scope: { version: 1, runId: "run", workerId: "node:test-1",
        testId: id, testKey: id, retry: 0, attemptId: id, mutant: "src/a.js#" + id },
    }, body);
    const reply = (req, res) => {
      res.end(JSON.stringify([runtime.coverageCarrier().scope?.attemptId ?? null, slot.a,
        Object.keys(req.headers).some(key => key.includes("supercov"))]));
    };
    const wrapped = runtime.withRequestPhase(reply);
    const server = http.createServer((req, res) => (req.url === "/" ? reply : wrapped)(req, res));
    await new Promise(done => server.listen(0, "127.0.0.1", done));
    try {
      const url = "http://127.0.0.1:" + server.address().port;
      const ask = (path, headers) => send(url + path, { headers }).then(r => r.json());
      for (const path of ["/", "/wrapped", "/"]) {
        const results = await Promise.all(["3", "5"].map(id => inTest(id, () => ask(path))));
        assert.deepEqual(results, [["3", 3, false], ["5", 5, false]]);
        assert.deepEqual(await ask(path), [null, 7, false]);
        const headers = inTest("9", () => runtime.coverageContextHeaders());
        assert.deepEqual(await inTest("2", () => ask(path, headers)), ["9", 9, true]);
      }
    } finally {
      server.closeAllConnections();
      await new Promise(done => server.close(done));
    }
  `], { encoding: "utf8", timeout: 15000, env: { ...process.env, SUPERCOV_ACTIVE_MUTANT: "src/a.js#7" } });
  assert.equal(child.status, 0, child.stderr);
});

test("a loopback request that loses its carrier is retained as background evidence", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-loopback-background-"));
  try {
    const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `
          import http from "node:http";
          const runtime = await import(${JSON.stringify(runtime)});
          const scope = {
            version: 1,
            runId: "run-loopback",
            workerId: "worker-1",
            testId: "test-loopback",
            testKey: "test-loopback",
            retry: 0,
            attemptId: "attempt-loopback",
          };
          let origin;
          const handler = runtime.withRequestPhase(async (request, response) => {
            if (request.url === "/outer") {
              await runtime.withCoverageCarrier({ version: 1, scope }, async () => {
                runtime.coverageHit("outer-scoped-hit");
                await new Promise((resolve, reject) => {
                  // Deliberately bypass fetch propagation. The nested inbound
                  // request has headers but no Supercov carrier, matching an
                  // interceptor or SDK that performs a raw loopback dispatch.
                  const nested = http.request(origin + "/inner", { method: "POST" }, (result) => {
                    result.resume();
                    result.on("end", resolve);
                  });
                  nested.on("error", reject);
                  nested.end();
                });
              });
              response.end("outer");
              return;
            }
            runtime.coverageHit("inner-background-hit");
            response.end("inner");
          });
          const server = http.createServer(handler);
          await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
          origin = "http://127.0.0.1:" + server.address().port;
          await fetch(origin + "/outer");
          await new Promise((resolve) => server.close(resolve));
        `,
      ],
      {
        cwd: process.cwd(),
        env: {
          ...process.env,
          SUPERCOV_RUN_ID: "run-loopback",
          SUPERCOV_SERVER_EVIDENCE_ROOT: root,
        },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    const runDirectory = resolve(root, "run-loopback");
    const backgroundDirectory = resolve(runDirectory, "background");
    const background = readdirSync(backgroundDirectory).flatMap((file) => journalEvents(resolve(backgroundDirectory, file)));
    assert.ok(background.some((record) => record.id === "inner-background-hit"));
    const attemptsDirectory = resolve(runDirectory, "attempts");
    const scoped = readdirSync(attemptsDirectory)
      .filter((file) => file.endsWith(".jsonl"))
      .flatMap((file) => journalEvents(resolve(attemptsDirectory, file)));
    assert.ok(scoped.some((record) => record.id === "outer-scoped-hit"));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// Node makes a request's `headers` as they are first read. Fastify leaves
// them unread where a route does, and its own test counts who reads them.
test("a request tells whose it is without its headers being read", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-unread-headers-"));
  try {
    const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `
          import http from "node:http";
          import net from "node:net";
          let runtime;
          const scope = (attempt) => ({
            version: 1,
            runId: "run-unread",
            workerId: "worker-1",
            testId: "test-" + attempt,
            testKey: "test-" + attempt,
            retry: 0,
            attemptId: "attempt-" + attempt,
          });
          const carried = (attempt) => runtime.withCoverageCarrier({ version: 1, scope: scope(attempt) }, () => runtime.coverageContextHeaders());
          let reads = 0;
          class Request extends http.IncomingMessage {
            get headers() { reads += 1; return super.headers; }
            set headers(value) { super.headers = value; }
          }
          const server = http.createServer({ IncomingMessage: Request }, (request, response) => {
            runtime?.coverageHit("served-" + request.url.slice(1));
            response.end("ok");
          });
          await new Promise((done) => server.listen(0, "127.0.0.1", done));
          const send = (path, lines) => new Promise((done, fail) => {
            const socket = net.connect(server.address().port, "127.0.0.1", () =>
              socket.write(["GET /" + path + " HTTP/1.1", "Host: a", ...lines, "Connection: close", "", ""].join("\\r\\n")));
            socket.on("error", fail).on("close", done).resume();
          });
          // Node itself reads two of every request's: the host, and what the
          // client expects.
          await send("plain", []);
          const own = reads;
          runtime = await import(${JSON.stringify(runtime)});
          reads = 0;
          await send("header", Object.entries(carried("header")).map(([name, value]) => name.toUpperCase() + ": " + value));
          // Two cookie headers, the test's in the second.
          const cookie = (attempt) => "__supercov_scope=" + encodeURIComponent(carried(attempt)["x-supercov-scope"]);
          await send("cookies", ["Cookie: theirs=1", "cookie: " + cookie("cookies")]);
          await send("nobodys", []);
          const read = reads - 3 * own;
          // One a test makes up itself has only what it was given.
          const made = new http.IncomingMessage(new net.Socket());
          made.url = "/made";
          made.headers = carried("made");
          server.emit("request", made, new http.ServerResponse(made));
          await new Promise((done) => server.close(done));
          console.log(read);
        `,
      ],
      {
        cwd: process.cwd(),
        env: { ...process.env, SUPERCOV_RUN_ID: "run-unread", SUPERCOV_SERVER_EVIDENCE_ROOT: root },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    assert.equal(child.stdout.trim(), "0");
    const attempts = resolve(root, "run-unread", "attempts");
    const served = readdirSync(attempts)
      .flatMap((file) => journalEvents(resolve(attempts, file)).map((record) => [record.scope?.testId, record.id]))
      .filter(([, id]) => id?.startsWith("served-"))
      .sort();
    assert.deepEqual(served, [
      ["test-cookies", "served-cookies"],
      ["test-header", "served-header"],
      ["test-made", "served-made"],
    ]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// What a request sets off and leaves running after its answer -- a promise
// no one awaits, a poller the first request started that later requests' work
// runs in -- keeps the request's async context. It is no test's: its hits are
// background evidence, and a strong pass's per-request switch gives it the
// process's mutant, not the one the answered request named
// (docs/design/strong-mutation.md, "Work a request leaves running").
test("work a request leaves running after its answer is no test's, and runs the process's mutant", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-after-answer-"));
  try {
    const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `
          import http from "node:http";
          const runtime = await import(${JSON.stringify(runtime)});
          const scope = (attempt) => ({
            version: 1,
            runId: "run-after-answer",
            workerId: "worker-1",
            testId: "test-" + attempt,
            testKey: "test-" + attempt,
            retry: 0,
            attemptId: "attempt-" + attempt,
            mutant: "src/a.js#3",
          });
          const slot = runtime.strongSlot("src/a.js");
          const seen = [];
          const later = [];
          let poller;
          const handler = runtime.withRequestPhase((request, response) => {
            runtime.coverageHit("in-request");
            seen.push(["in-request", slot.a]);
            // The first request starts a poller; the request's own work is
            // left running after the answer.
            poller ??= setInterval(() => later.push(slot.a), 5);
            setTimeout(() => {
              runtime.coverageHit("after-answer");
              seen.push(["after-answer", slot.a]);
            }, 30);
            response.end("ok");
          });
          const server = http.createServer(handler);
          await new Promise((done) => server.listen(0, "127.0.0.1", done));
          const port = server.address().port;
          const send = (attempt) => new Promise((done, fail) => {
            const headers = runtime.withCoverageCarrier({ version: 1, scope: scope(attempt) }, () => runtime.coverageContextHeaders());
            http.get({ host: "127.0.0.1", port, path: "/", headers }, (result) => {
              result.resume();
              result.on("end", done);
            }).on("error", fail);
          });
          await send("one");
          await new Promise((done) => setTimeout(done, 60));
          later.length = 0;
          await send("two");
          await new Promise((done) => setTimeout(done, 60));
          clearInterval(poller);
          await new Promise((done) => server.close(done));
          console.log(JSON.stringify({ seen, later: [...new Set(later)] }));
        `,
      ],
      {
        cwd: process.cwd(),
        env: {
          ...process.env,
          SUPERCOV_RUN_ID: "run-after-answer",
          SUPERCOV_SERVER_EVIDENCE_ROOT: root,
          // The server a strong pass starts with a mutant switched on.
          SUPERCOV_ACTIVE_MUTANT: "src/a.js#7",
        },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    const { seen, later } = JSON.parse(child.stdout.trim());
    // The request's own work runs its mutant; what it left running, and the
    // poller the first request started while the second's ran, the process's.
    assert.deepEqual(seen, [
      ["in-request", 3],
      ["after-answer", 7],
      ["in-request", 3],
      ["after-answer", 7],
    ]);
    assert.deepEqual(later, [7]);
    const records = (directory) =>
      readdirSync(directory)
        .filter((file) => file.endsWith(".jsonl"))
        .flatMap((file) => journalEvents(resolve(directory, file)));
    const runDirectory = resolve(root, "run-after-answer");
    const scoped = records(resolve(runDirectory, "attempts"));
    assert.ok(scoped.some((record) => record.id === "in-request"), JSON.stringify(scoped));
    assert.ok(!scoped.some((record) => record.id === "after-answer"), JSON.stringify(scoped));
    // Work no request named, and no request's number: the server's own.
    const background = records(resolve(runDirectory, "background"));
    const after = background.filter((record) => record.id === "after-answer");
    assert.ok(after.length > 0, JSON.stringify(background));
    assert.ok(after.every((record) => record.scope === undefined && record.request === undefined));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// A framework that loads a route's module while serving the first request to
// it, and calls the route's handler with a request object of its own (a web
// `Request`, as Next.js does): the handler wrapped then is no attempt's, and
// a later request naming no test (a webhook a mock sends) runs the process's
// mutant, not that first attempt's. The handler's work after its answer is no
// request's either. Each attempt's switch notes, once, that its mutant ran.
test("a route loaded while a request is served has no owner, and its work after the answer is the server's own", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-route-loaded-"));
  try {
    const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `
          import http from "node:http";
          const runtime = await import(${JSON.stringify(runtime)});
          const scope = (attempt) => ({
            version: 1,
            runId: "run-route-loaded",
            workerId: "worker-1",
            testId: "test-" + attempt,
            testKey: "test-" + attempt,
            retry: 0,
            attemptId: "attempt-" + attempt,
            mutant: "src/a.js#3",
          });
          const slot = runtime.strongSlot("src/a.js");
          const seen = [];
          const evaluate = (where, name) => {
            // The switch: its mutant's branch calls h().
            if (slot.a === 3) slot.h();
            seen.push([name, where, slot.a]);
          };
          let route;
          const server = http.createServer(async (request, response) => {
            // The route's module loads on its first request, and is wrapped there.
            route ??= runtime.withRequestPhase(async (web, name) => {
              evaluate("in-request", name);
              setTimeout(() => evaluate("after-answer", name), 30);
              return "ok";
            });
            const web = { headers: new Headers(Object.entries(request.headers).map(([key, value]) => [key, String(value)])) };
            response.end(await route(web, request.url.slice(1)));
          });
          await new Promise((done) => server.listen(0, "127.0.0.1", done));
          const port = server.address().port;
          const send = (name, attempt) => new Promise((done, fail) => {
            const headers = attempt ? runtime.withCoverageCarrier({ version: 1, scope: scope(attempt) }, () => runtime.coverageContextHeaders()) : {};
            http.get({ host: "127.0.0.1", port, path: "/" + name, headers }, (result) => {
              result.resume();
              result.on("end", done);
            }).on("error", fail);
          });
          await send("first", "one");
          await new Promise((done) => setTimeout(done, 60));
          await send("webhook");
          await new Promise((done) => setTimeout(done, 60));
          await send("again", "one");
          await send("other", "two");
          await new Promise((done) => setTimeout(done, 60));
          await new Promise((done) => server.close(done));
          console.log(JSON.stringify(seen));
        `,
      ],
      {
        cwd: process.cwd(),
        env: {
          ...process.env,
          SUPERCOV_RUN_ID: "run-route-loaded",
          SUPERCOV_SERVER_EVIDENCE_ROOT: root,
          SUPERCOV_STRONG_RESULTS: resolve(root, "results.jsonl"),
          // The server a strong pass starts with a mutant switched on.
          SUPERCOV_ACTIVE_MUTANT: "src/a.js#7",
        },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    const seen = JSON.parse(child.stdout.trim());
    const of = (name) => seen.filter(([named]) => named === name).map(([, where, mutant]) => [where, mutant]);
    // The first attempt's own request runs its mutant, and so does the
    // request of each later attempt; the webhook naming no test, and what
    // any request left running after its answer, the process's.
    assert.deepEqual(of("first"), [["in-request", 3], ["after-answer", 7]]);
    assert.deepEqual(of("webhook"), [["in-request", 7], ["after-answer", 7]]);
    assert.deepEqual(of("again"), [["in-request", 3], ["after-answer", 7]]);
    assert.deepEqual(of("other"), [["in-request", 3], ["after-answer", 7]]);
    const reached = readFileSync(resolve(root, "results.jsonl.reached.jsonl"), "utf8")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line));
    assert.deepEqual(reached, [
      { attemptId: "attempt-one", mutant: "src/a.js#3" },
      { attemptId: "attempt-two", mutant: "src/a.js#3" },
    ]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("instrumentation stack cleanup keeps the user's first frame", async () => {
  const runtime = await import("../../runtime/javascript/runtime.mjs");
  const error = new Error("assertion failed");
  error.stack = [
    "Error: assertion failed",
    "    at Proxy.toBe (/workspace/.supercov/playwright.js:660:44)",
    "    at Object.apply (/workspace/.supercov/nodeAssertAdapter.js:23:10)",
    "    at load (file:///workspace/.supercov/moduleHooks.cjs:42:7)",
    "    at withProbeV2Context (/workspace/.supercov/runtime.js:248:12)",
    // Where a run keeps the runtime. Vitest printed these between the
    // user's own lines for a failed node:assert call.
    "    at /workspace/.supercov/node_modules/nodeAssertAdapter.cjs:57:107",
    "    at withNodeAssertionPhase (/workspace/.supercov/node_modules/runtime.mjs:922:12)",
    "    at Object.assertionApply [as apply] (file:///workspace/.supercov/node_modules/nodeAssertAdapter.cjs:57:20)",
    "    at tests/offline/article.spec.ts:155:9",
    "    at userHelper (/workspace/tests/helper.ts:8:3)",
  ].join("\n");
  assert.equal(runtime.cleanInstrumentationStack(error), error);
  assert.equal(
    error.stack,
    [
      "Error: assertion failed",
      "    at tests/offline/article.spec.ts:155:9",
      "    at userHelper (/workspace/tests/helper.ts:8:3)",
    ].join("\n"),
  );
});

test("a lexical wrapper's two frames are the author's one frame again", async () => {
  const runtime = await import("../../runtime/javascript/runtime.mjs");
  // The wrapper runs the assertion in a function of its own. Vitest printed
  // `failing.test.js:12:35` and then `failing.test.js:12:1` for one line the
  // author wrote, where it prints the first alone without Supercov.
  const stack = (written) => [
    "AssertionError: expected 'a1' to be 'a2'",
    "    at Proxy.<anonymous> (/workspace/node_modules/chai/index.js:1706:17)",
    "    at /workspace/tests/failing.test.js:12:35",
    "    at withCoverageCarrier (/workspace/.supercov/node_modules/runtime.mjs:980:12)",
    "    at AsyncLocalStorage.run (node:internal/async_local_storage/async_context_frame:65:14)",
    "    at withNodeAssertionPhase (/workspace/.supercov/node_modules/runtime.mjs:940:20)",
    written,
    "    at async /workspace/tests/failing.test.js:9:3",
  ].join("\n");
  const cleaned = (written, lexical) => {
    const error = new Error("failed");
    error.stack = stack(written);
    return runtime.cleanInstrumentationStack(error, lexical).stack.split("\n").slice(1);
  };
  assert.deepEqual(cleaned("    at /workspace/tests/failing.test.js:12:7", true), [
    "    at Proxy.<anonymous> (/workspace/node_modules/chai/index.js:1706:17)",
    "    at /workspace/tests/failing.test.js:12:35",
    "    at async /workspace/tests/failing.test.js:9:3",
  ]);
  // The author's function keeps its name, at the assertion.
  assert.deepEqual(cleaned("    at async checkAll (/workspace/tests/failing.test.js:12:7)", true), [
    "    at Proxy.<anonymous> (/workspace/node_modules/chai/index.js:1706:17)",
    "    at async checkAll (/workspace/tests/failing.test.js:12:35)",
    "    at async /workspace/tests/failing.test.js:9:3",
  ]);
  // Jest names a frame by what is called at its position, from a source map:
  // the added frame is `toBe` and the author's `withNodeAssertionPhase`. The
  // first is what the author's line reads as without Supercov.
  const named = new Error("failed");
  named.stack = [
    "Error: failed",
    "    at toBe (/workspace/tests/failing.test.js:12:35)",
    "    at withNodeAssertionPhase (/workspace/.supercov/node_modules/runtime.mjs:940:20)",
    "    at withNodeAssertionPhase (/workspace/tests/failing.test.js:12:7)",
    "    at Object.<anonymous> (/workspace/tests/failing.test.js:9:3)",
  ].join("\n");
  assert.deepEqual(runtime.cleanInstrumentationStack(named, true).stack.split("\n").slice(1), [
    "    at toBe (/workspace/tests/failing.test.js:12:35)",
    "    at Object.<anonymous> (/workspace/tests/failing.test.js:9:3)",
  ]);
  // An error from somewhere else keeps every frame that is not the runtime's.
  const foreign = new Error("failed");
  foreign.stack = [
    "Error: failed",
    "    at ok (node:assert:1:1)",
    "    at withNodeAssertionPhase (/workspace/.supercov/node_modules/runtime.mjs:940:20)",
    "    at /workspace/tests/failing.test.js:12:7",
  ].join("\n");
  assert.deepEqual(runtime.cleanInstrumentationStack(foreign, true).stack.split("\n").slice(1), [
    "    at ok (node:assert:1:1)",
    "    at /workspace/tests/failing.test.js:12:7",
  ]);
  // `node:assert` reached through its module is wrapped a second time, so
  // the runtime's frames lie above the added function as well as below it.
  // Mocha printed the added function, Node's `AsyncLocalStorage.run` and the
  // author's function, where it prints `Context.<anonymous>` at the assertion.
  const proxied = new Error("failed");
  proxied.stack = [
    "AssertionError [ERR_ASSERTION]: Expected values to be strictly equal:",
    "",
    "'Y' !== 'Z'",
    "",
    "    at file:///workspace/.supercov/node_modules/nodeAssertAdapter.cjs:40:16",
    "    at withNodeAssertionPhase (file:///workspace/.supercov/node_modules/runtime.mjs:931:12)",
    "    at Object.assertionApply [as apply] (file:///workspace/.supercov/node_modules/nodeAssertAdapter.cjs:38:12)",
    "    at <anonymous> (/workspace/test/crypto.test.js:11:12)",
    "    at withProbeV2Context (file:///workspace/.supercov/node_modules/runtime.mjs:300:12)",
    "    at file:///workspace/.supercov/node_modules/runtime.mjs:868:52",
    "    at AsyncLocalStorage.run (node:internal/async_local_storage/async_context_frame:65:14)",
    "    at withCoverageCarrier (file:///workspace/.supercov/node_modules/runtime.mjs:868:29)",
    "    at Module.withNodeAssertionPhase (file:///workspace/.supercov/node_modules/runtime.mjs:980:20)",
    "    at Context.<anonymous> (/workspace/test/crypto.test.js:11:1)",
    "    at process.processImmediate (node:internal/timers:574:21)",
  ].join("\n");
  assert.deepEqual(runtime.cleanInstrumentationStack(proxied, true).stack.split("\n").slice(4), [
    "    at Context.<anonymous> (/workspace/test/crypto.test.js:11:12)",
    "    at process.processImmediate (node:internal/timers:574:21)",
  ]);
  // What the assertion's argument threw has the author's code above the
  // added function: that frame stays, and the two below it are still one.
  const thrown = new Error("failed");
  thrown.stack = [
    "Error: key too short",
    "    at seal (/workspace/src/crypto.js:3:11)",
    "    at <anonymous> (/workspace/test/crypto.test.js:6:20)",
    "    at withNodeAssertionPhase (file:///workspace/.supercov/node_modules/runtime.mjs:980:20)",
    "    at Context.<anonymous> (/workspace/test/crypto.test.js:6:5)",
  ].join("\n");
  assert.deepEqual(runtime.cleanInstrumentationStack(thrown, true).stack.split("\n").slice(1), [
    "    at seal (/workspace/src/crypto.js:3:11)",
    "    at Context.<anonymous> (/workspace/test/crypto.test.js:6:20)",
  ]);
  // A wrapper that calls the author's own function added none: both stay,
  // and only the runtime's own frames go, with Node's frame for running
  // code under Supercov, which lies among them.
  assert.deepEqual(cleaned("    at /workspace/tests/failing.test.js:12:7", false), [
    "    at Proxy.<anonymous> (/workspace/node_modules/chai/index.js:1706:17)",
    "    at /workspace/tests/failing.test.js:12:35",
    "    at /workspace/tests/failing.test.js:12:7",
    "    at async /workspace/tests/failing.test.js:9:3",
  ]);
  // An error with more frames than its author's limit keeps that many, once
  // the runtime's are out: there was room for them while they were there.
  const long = new Error("failed");
  long.stack = [
    "Error: failed",
    "    at check (/workspace/tests/failing.test.js:12:35)",
    "    at withNodeAssertionPhase (/workspace/.supercov/node_modules/runtime.mjs:940:20)",
    ...Array.from({ length: 14 }, (_, index) => `    at step${index} (/workspace/src/steps.js:${index + 1}:3)`),
  ].join("\n");
  const limit = Error.stackTraceLimit;
  Error.stackTraceLimit = 10;
  try {
    const kept = runtime.cleanInstrumentationStack(long, false).stack.split("\n").slice(1);
    assert.equal(kept.length, 10);
    assert.equal(kept[0], "    at check (/workspace/tests/failing.test.js:12:35)");
    assert.equal(kept[9], "    at step8 (/workspace/src/steps.js:9:3)");
    // And the limit is raised only while the callback runs.
    assert.equal(runtime.withStackRoom(() => Error.stackTraceLimit), 34);
    assert.equal(Error.stackTraceLimit, 10);
    // A limit the callback sets is its own to keep.
    runtime.withStackRoom(() => { Error.stackTraceLimit = 50; });
    assert.equal(Error.stackTraceLimit, 50);
  } finally {
    Error.stackTraceLimit = limit;
  }
});

test("an assertion that fails where no test is known keeps only its author's frames", async () => {
  const runtime = await import("../../runtime/javascript/runtime.mjs");
  // Jest started from another tool's process has no adapter of Supercov's,
  // so no test is known to be running: the wrapper called the assertion and
  // let its error through, with `at Module.withNodeAssertionPhase
  // (…/runtime.mjs:931:12)` and the wrapper's own frame in the stack.
  const failed = new Error("failed");
  failed.stack = [
    "Error: failed",
    "    at toBe (/workspace/tests/failing.test.js:12:35)",
    "    at Module.withNodeAssertionPhase (file:///workspace/.supercov/node_modules/runtime.mjs:931:12)",
    "    at withNodeAssertionPhase (/workspace/tests/failing.test.js:12:7)",
    "    at Object.<anonymous> (/workspace/tests/failing.test.js:9:3)",
  ].join("\n");
  assert.throws(
    () => runtime.withNodeAssertionPhase("expect.toBe", "tests/failing.test.js:12:7", () => { throw failed; }),
    (error) => error === failed,
  );
  assert.deepEqual(failed.stack.split("\n").slice(1), [
    "    at toBe (/workspace/tests/failing.test.js:12:35)",
    "    at Object.<anonymous> (/workspace/tests/failing.test.js:9:3)",
  ]);
  assert.equal(runtime.withNodeAssertionPhase("expect.toBe", "tests/a.test.js:1:1", () => 7), 7);
});

test("server evidence transport failure is explicit and fail-closed", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-transport-failure-"));
  try {
    const blocked = resolve(root, "not-a-directory");
    writeFileSync(blocked, "file blocks evidence directory creation");
    const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `const runtime = await import(${JSON.stringify(runtime)}); runtime.coverageHit("must-not-disappear");`,
      ],
      {
        cwd: process.cwd(),
        env: {
          ...process.env,
          SUPERCOV_RUN_ID: "run-transport-failure",
          SUPERCOV_SERVER_EVIDENCE_ROOT: blocked,
        },
        encoding: "utf8",
      },
    );
    assert.notEqual(child.status, 0);
    assert.match(child.stderr, /SUPERCOV_EVIDENCE_TRANSPORT_FAILED|could not persist coverage evidence/u);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("assertion callee binding preserves receivers, await order and synchronous failures", async () => {
  const runtime = await import('../../runtime/javascript/runtime.mjs');
  const scope = { version: 1, runId: 'bound-run', workerId: 'worker', testId: 'bound-test', testKey: 'key', retry: 0, attemptId: 'bound-attempt' };
  const events = [];
  const receiver = { marker: 42, get equal() { events.push('getter'); return function(value) { events.push('call'); assert.equal(this, receiver); assert.equal(value, this.marker); return 'sync-result'; }; } };
  await runtime.withCoverageCarrier({ version: 1, scope }, async () => {
    const bound = runtime.bindNodeAssertionPhase('assert.equal', 'test.js:1:1', receiver, 'equal');
    assert.deepEqual(events, ['getter']);
    const result = bound(await Promise.resolve().then(() => { events.push('argument'); return 42; }));
    assert.equal(result, 'sync-result', 'a synchronous assertion must not become a promise');
    assert.deepEqual(events, ['getter', 'argument', 'call']);
    assert.throws(() => runtime.bindNodeAssertionPhase('assert.fail', 'test.js:2:1', () => { throw new Error('sync'); }, null)(), /sync/);
    await assert.rejects(async () => {
      runtime.bindNodeAssertionPhase('assert.equal', 'test.js:3:1', receiver, 'equal')(await Promise.reject(new Error('operand failed')));
    }, /operand failed/);
  });
  const phases = runtime.takeNodeAssertionPhases(scope);
  assert.deepEqual(phases.map(p => [p.source, p.status]), [['test.js:1:1', 'passed'], ['test.js:2:1', 'failed']], 'rejected arguments do not create an assertion occurrence');
});

// The runtime of a process whose evidence is its snapshot, as a Vitest
// worker's is, with what reads one.
async function snapshotRuntime() {
  const runtime = await import("../../runtime/javascript/runtime.mjs");
  runtime.enableRuntimeSnapshotEvidence();
  return { ...runtime, testSnapshot: () => testSnapshot(runtime) };
}

// A module as the instrumenter registers it: the key of its table of ids, how
// many points it numbers, and the places that repeat an earlier id. The table
// stays here, as the manifest keeps it, and a snapshot's names are read back
// through it as the report reads them.
const probeTables = new Map();
function probeDefinition({ pointIds, decisions = [], ...rest }) {
  const text = JSON.stringify([pointIds, decisions]);
  let key = [...probeTables].find(([, table]) => table.text === text)?.[0];
  if (key === undefined) {
    key = `t${probeTables.size}`;
    probeTables.set(key, { text, pointIds, decisions });
  }
  const aliases = (ids) => {
    const first = new Map();
    const flat = [];
    ids.forEach((id, place) => {
      if (first.has(id)) flat.push(place, first.get(id));
      else first.set(id, place);
    });
    return flat;
  };
  return {
    ...rest,
    key,
    points: pointIds.length,
    decisionWidths: rest.decisionWidths ?? [],
    pointAliases: aliases(pointIds),
    decisionAliases: aliases(decisions),
  };
}
function resolvedName(name) {
  const match = /^~([pd])(.+)\.(\d+)$/.exec(name);
  if (!match) return name;
  const table = probeTables.get(match[2]);
  return (match[1] === "p" ? table.pointIds : table.decisions)[Number(match[3])];
}
function resolvedSnapshot(snapshot) {
  const logicals = new Map();
  for (const logical of snapshot.logicals) {
    let id = logical.id;
    const resolved = resolvedName(id);
    if (resolved !== id) {
      const separator = resolved.lastIndexOf(":");
      if (separator <= 0) continue;
      id = resolved.slice(0, separator);
    }
    const vectors = logicals.get(id) ?? [];
    for (const vector of logical.vectors) {
      if (!vectors.some((seen) => seen.right === vector.right && seen.truthy === vector.truthy)) vectors.push(vector);
    }
    logicals.set(id, vectors);
  }
  return { ...snapshot, hits: snapshot.hits.map(resolvedName), logicals: [...logicals].map(([id, vectors]) => ({ id, vectors })) };
}

test("a default records whether it was taken or a value was provided, per slot", async () => {
  const { registerProbeV2, defaultSelectedV2, defaultEnteredV2, resetCoverage, testSnapshot } = await snapshotRuntime();
  const file = registerProbeV2(probeDefinition({
    file: "src/cache.js",
    pointIds: ["statement", "ttl:default", "ttl:provided", "cb:default", "cb:provided"],
    decisions: [],
    decisionWidths: [],
    defaultCount: 2,
  }));
  resetCoverage("default-taken");
  // `ttl = 10` taken: the default counts itself when its value evaluates, and
  // the entry after the parameters are bound spends the count.
  assert.equal(defaultSelectedV2(file, 0, 10), 10);
  defaultEnteredV2(file, 0, 1, 2);
  assert.deepEqual(resolvedSnapshot(testSnapshot()).hits.filter((id) => id.startsWith("ttl")), ["ttl:default"]);
  resetCoverage("default-provided");
  // The count is spent, so the next entry without a taken default is a value
  // the caller provided.
  defaultEnteredV2(file, 0, 1, 2);
  assert.deepEqual(resolvedSnapshot(testSnapshot()).hits.filter((id) => id.startsWith("ttl")), ["ttl:provided"]);
  // A function default keeps the name the binding gives it, and each slot
  // counts on its own: a nested call taking the same default spends its own.
  resetCoverage("default-nested");
  const callback = defaultSelectedV2(file, 1, () => {}, "cb");
  assert.equal(callback.name, "cb");
  defaultSelectedV2(file, 1, 0);
  defaultEnteredV2(file, 1, 3, 4);
  defaultEnteredV2(file, 1, 3, 4);
  defaultEnteredV2(file, 1, 3, 4);
  assert.deepEqual(resolvedSnapshot(testSnapshot()).hits.filter((id) => id.startsWith("cb")).sort(), ["cb:default", "cb:provided"]);
  assert.equal(file.pendingDefaults[1], 0);
});

test("V2 selections and optional chains record what their frame-based forms recorded", async () => {
  const { registerProbeV2, selectShortV2, selectRightV2, optionalSelectV2, optionalCallEndV2, resetCoverage, testSnapshot } = await snapshotRuntime();
  // One selection (points 0-3: short falsy, short truthy, right falsy, right
  // truthy), one optional member (4-5) and one optional call (6-7).
  const file = registerProbeV2(probeDefinition({
    file: "src/pick.js",
    pointIds: ["pick:short", "pick:short", "pick:right", "pick:right", "member:short", "member:continued", "call:short", "call:continued"],
    decisions: [],
    decisionWidths: [],
    selectionPoints: [0, 1],
  }));
  resetCoverage("v2-selection");
  // `"a" || x`: the left operand decides, short and truthy. `"" || 0`: the
  // right operand decides, and comes out falsy.
  assert.equal(selectShortV2(file, 0, "a", 0), "a");
  assert.equal(selectShortV2(file, 0, "", 0) || selectRightV2(file, 0, 0), 0);
  const snapshot = resolvedSnapshot(testSnapshot());
  assert.deepEqual(snapshot.hits.filter((id) => id.startsWith("pick")).sort(), ["pick:right", "pick:short"]);
  const pick = snapshot.logicals.find((logical) => logical.id === "pick");
  assert.deepEqual(
    pick.vectors.map((vector) => [vector.right, vector.truthy]).sort(),
    [[false, true], [true, false]],
  );
  resetCoverage("v2-optional");
  assert.equal(optionalSelectV2(file, 4, null), null);
  assert.equal(optionalCallEndV2(file, 6, "called", 2), "called");
  // State 0: the chain stopped before the call site, which records nothing.
  assert.equal(optionalCallEndV2(file, 6, undefined, 0), undefined);
  assert.deepEqual(
    resolvedSnapshot(testSnapshot()).hits.filter((id) => /^(member|call):/.test(id)).sort(),
    ["call:continued", "member:short"],
  );
  assert.equal([...file.none].length, 0);
});

test("a nested selection's leaves record every selection their value decides", async () => {
  const { registerProbeV2, selectPathV2, selectRightV2, resetCoverage, testSnapshot } = await snapshotRuntime();
  // `(a && b) || c`: the `||` is points 0-3, the `&&` points 4-7. A step is
  // `first * 4 + code`: 3 on a right side, the operator's kind on a left one.
  const file = registerProbeV2(probeDefinition({
    file: "src/ok.js",
    pointIds: ["or:short", "or:short", "or:right", "or:right", "and:short", "and:short", "and:right", "and:right"],
    decisions: [],
    decisionWidths: [],
    selectionPoints: [0, 2],
  }));
  const ok = (a, b, c) =>
    (selectPathV2(file, a, 4 * 4 + 1, 0 * 4 + 0) && selectPathV2(file, b, 4 * 4 + 3, 0 * 4 + 0)) || selectRightV2(file, 0, c);
  resetCoverage("v2-path");
  // a falsy: the `&&` short-circuits, and the `||` goes on to c.
  assert.equal(ok(0, 1, "c"), "c");
  let snapshot = resolvedSnapshot(testSnapshot());
  assert.deepEqual(
    snapshot.logicals.map((logical) => [logical.id, logical.vectors.map((vector) => [vector.right, vector.truthy])]).sort(),
    [["and", [[false, false]]], ["or", [[true, true]]]],
  );
  resetCoverage("v2-path-truthy");
  // a and b truthy: b is the `&&`'s right side, and decides the `||` short.
  assert.equal(ok(1, "b", "c"), "b");
  snapshot = resolvedSnapshot(testSnapshot());
  assert.deepEqual(
    snapshot.logicals.map((logical) => [logical.id, logical.vectors.map((vector) => [vector.right, vector.truthy])]).sort(),
    [["and", [[true, true]]], ["or", [[false, true]]]],
  );
});

test("a tree recorded around itself records what a call around each leaf did", async () => {
  const { registerProbeV2, selectPathV2, selectRightV2, selectShortV2, selectEnd2V2, selectEndV2, selectNextV2, resetCoverage, testSnapshot } = await snapshotRuntime();
  // `(a && b) || c` again, and `a ?? b`, points 8-11. The leaves are the
  // program's own expressions in a comma that names them in a frame; the
  // call around the tree records for the leaf that produced its value, and
  // what `a` or `b` decided before `c` is recorded where `c` starts.
  const definition = probeDefinition({
    file: "src/ok.js",
    pointIds: ["or:short", "or:short", "or:right", "or:right", "and:short", "and:short", "and:right", "and:right", "nn:short", "nn:short", "nn:right", "nn:right"],
    decisions: [],
    decisionWidths: [],
    selectionPoints: [0, 3],
    // The steps of each leaf, and what `a` (leaf 0) or `b` (leaf 1) decided
    // by the time `c` (leaf 2) starts: the `&&` short and falsy, or right
    // and falsy.
    selectionTrees: [[[[4 * 4 + 1, 0 * 4 + 0], [4 * 4 + 3, 0 * 4 + 0], [0 * 4 + 3]], [[], [], [[4], [6]]]]],
  });
  const each = registerProbeV2(definition);
  const whole = registerProbeV2(definition);
  let frame;
  const forms = {
    each: {
      ok: (a, b, c) => (selectPathV2(each, a, 4 * 4 + 1, 0 * 4 + 0) && selectPathV2(each, b, 4 * 4 + 3, 0 * 4 + 0)) || selectRightV2(each, 0, c),
      either: (a, b) => selectShortV2(each, 8, a, 2) ?? selectRightV2(each, 8, b),
    },
    whole: {
      ok: (a, b, c) => selectEndV2(whole, 0,
        ((frame = 0, a) && (frame = 1, b)) || (selectNextV2(whole, 0, frame, 2), frame = 2, c), frame),
      either: (a, b) => selectEnd2V2(whole, 8, (frame = 0, a) ?? (frame = 1, b), frame),
    },
  };
  const values = [1, 0, null, undefined, "", "x"];
  const recorded = (form, name, args) => {
    resetCoverage(`tree-${name}-${JSON.stringify(args)}`);
    const value = forms[form][name](...args);
    return [value, resolvedSnapshot(testSnapshot()).logicals.map((logical) => [logical.id, logical.vectors.map((vector) => [vector.right, vector.truthy])]).sort()];
  };
  let compared = 0;
  for (const a of values) for (const b of values) {
    assert.deepEqual(recorded("whole", "either", [a, b]), recorded("each", "either", [a, b]), JSON.stringify([a, b]));
    for (const c of values) {
      assert.deepEqual(recorded("whole", "ok", [a, b, c]), recorded("each", "ok", [a, b, c]), JSON.stringify([a, b, c]));
      compared += 1;
    }
  }
  assert.equal(compared, 216);
  assert.deepEqual(recorded("whole", "ok", [0, 1, "c"])[1], [["and", [[false, false]]], ["or", [[true, true]]]]);
});

test("V2 logical assignments record the outcomes their frame-based form recorded", async () => {
  const { registerProbeV2, selectRightV2, selectNamedRightV2, selectAssignEndV2, resetCoverage, testSnapshot } = await snapshotRuntime();
  const file = registerProbeV2(probeDefinition({
    file: "src/fill.js",
    pointIds: ["fill:short", "fill:short", "fill:right", "fill:right"],
    decisions: [],
    decisionWidths: [],
    selectionPoints: [0, 1],
  }));
  resetCoverage("v2-assignment");
  // What the instrumenter emits for `options.name ||= "anon"`: the right side
  // marks the site temporary after it evaluates, the end reads it.
  const options = { name: "", kept: "set" };
  let right = 0;
  assert.equal((right = 0, selectAssignEndV2(file, 0, options.name ||= selectRightV2(file, 0, "anon", right = 1), right)), "anon");
  assert.equal((right = 0, selectAssignEndV2(file, 0, options.kept ||= selectRightV2(file, 0, "never", right = 1), right)), "set");
  assert.equal(options.name, "anon");
  const snapshot = resolvedSnapshot(testSnapshot());
  assert.deepEqual(snapshot.hits.filter((id) => id.startsWith("fill")).sort(), ["fill:right", "fill:short"]);
  const fill = snapshot.logicals.find((logical) => logical.id === "fill");
  assert.deepEqual(
    fill.vectors.map((vector) => [vector.right, vector.truthy]).sort(),
    [[false, true], [true, true]],
  );
  // `handler ||= function () {}` names the function after its target, and the
  // named form keeps that.
  const named = selectNamedRightV2(file, 0, function () {}, "handler");
  assert.equal(named.name, "handler");
});

test("a rendered JSX expression records its own evaluation and passes the value through", async () => {
  const { registerProbeV2, renderedValueV2, resetCoverage, testSnapshot } = await snapshotRuntime();
  const file = registerProbeV2(probeDefinition({
    file: "src/button.tsx",
    pointIds: ["attribute", "child"],
    decisions: [],
    decisionWidths: [],
    points: [],
  }));
  resetCoverage("rendered-value");
  // The probe has to carry the value through unchanged: it sits inside JSX,
  // where the expression's result is what gets rendered.
  assert.equal(renderedValueV2(file, 0, "Copied!"), "Copied!");
  const covered = new Set(resolvedSnapshot(testSnapshot()).hits);
  assert.ok(covered.has("attribute"), "the evaluated attribute is recorded");
  // A rendered expression that never evaluates is not recorded, which is the
  // whole point: the enclosing JSX statement alone used to imply both.
  assert.ok(!covered.has("child"), "the unevaluated child is not recorded");
});

// A statement probe is `hits[place] === clock.e || hit(file, place)`, and
// checks nothing else. Until a context is entered there is one, whose epoch
// stays. Where no async hook can keep the epoch from then on (no
// `createHook`), it is NaN wherever instrumented code can run -- inside a
// request's carrier and after it -- so every probe takes the slow path and
// works out its own context, and each request's scope gets its hit.
for (const kind of ["records", "a snapshot"]) {
  test(`without an async hook a probe's epoch is NaN, so each request works out its own context (${kind})`, () => {
    const root = mkdtempSync(resolve(tmpdir(), "supercov-no-hook-"));
    const runtimeUrl = new URL("../../runtime/javascript/runtime.mjs", import.meta.url).href;
    const script = `
      const real = process.getBuiltinModule;
      process.getBuiltinModule = (name) => name === "node:async_hooks"
        ? { AsyncLocalStorage: real("node:async_hooks").AsyncLocalStorage }
        : real(name);
      const runtime = await import(${JSON.stringify(runtimeUrl)});
      ${kind === "a snapshot" ? TEST_SNAPSHOT + "runtime.enableRuntimeSnapshotEvidence();" : "const testSnapshot = () => runtime.coverageSnapshot();"}
      const file = runtime.registerProbeV2({
        file: "src/served.js", key: "served", points: 1, decisionWidths: [], pointAliases: [], decisionAliases: [],
      });
      const seen = [];
      const look = (where) => seen.push([where, file.clock.fast, Number.isNaN(file.clock.e)]);
      look("registered");
      runtime.resetCoverage("no-hook");
      look("reset");
      const probe = () => file.hitEpochs[0] === file.clock.e || runtime.coverageHitV2(file, 0);
      const scope = (testId) => ({ version: 1, runId: "run", workerId: "w", testId, testKey: testId, retry: 0, attemptId: testId + "-0" });
      let slowPaths = 0;
      const counted = () => { slowPaths += 1; };
      for (const testId of ["first", "second"]) {
        runtime.withCoverageCarrier({ scope: scope(testId), phaseId: testId + "-phase" }, () => {
          look("carrier " + testId);
          if (!(file.hitEpochs[0] === file.clock.e)) counted();
          probe();
          if (!(file.hitEpochs[0] === file.clock.e)) counted();
          probe();
        });
      }
      look("after");
      console.log(JSON.stringify({ seen, slowPaths, hits: testSnapshot(runtime).hits.length }));
    `;
    try {
      const ran = spawnSync(process.execPath, ["--input-type=module", "-e", script], {
        encoding: "utf8", timeout: 15000, env: { ...process.env, SUPERCOV_SERVER_EVIDENCE_ROOT: root },
      });
      assert.equal(ran.status, 0, ran.stdout + ran.stderr);
      const { seen, slowPaths, hits } = JSON.parse(ran.stdout.trim().split("\n").at(-1));
      assert.deepEqual(seen, [
        ["registered", true, true], ["reset", true, false],
        ["carrier first", false, true], ["carrier second", false, true], ["after", false, true],
      ]);
      // Every probe went to the runtime, as with the `fast` check: none was
      // taken for already seen in another request's context.
      assert.equal(slowPaths, 4);
      const attempts = resolve(root, "run", "attempts");
      if (kind === "a snapshot") {
        assert.equal(hits, 1);
        assert.equal(existsSync(attempts), false);
      } else {
        assert.equal(hits, 0);
        for (const testId of ["first", "second"]) {
          assert.deepEqual(
            journalEvents(resolve(attempts, `${testId}-0.jsonl`)).map(({ type, id, phaseId }) => [type, id, phaseId]),
            [["values", undefined, undefined], ["hit", "~pserved.0", `${testId}-phase`]],
          );
        }
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
}

// A bundler gives a page a `process` of its own, some with a version of Node.
// Nothing there can write a file: what a page reaches is read from it.
test("a page whose `process` names a version of Node keeps what it reaches", () => {
  const runtimeUrl = new URL("../../runtime/javascript/runtime.mjs", import.meta.url).href;
  const script = `
    Object.defineProperty(globalThis, "process", { configurable: true, value: { versions: { node: "16.0.0" }, env: { SUPERCOV_RUN_ID: "run" } } });
    const runtime = await import(${JSON.stringify(runtimeUrl)});
    const file = runtime.registerProbeV2({ key: "page", points: 2, decisionWidths: [1] });
    file.hit(1);
    file.end(0, 2, true);
    runtime.compareV2("site", 1, 2, 0);
    const { hits, decisions, comparisons, events } = runtime.coverageSnapshot();
    console.log(JSON.stringify({ hits, decisions, comparisons, where: events.map(({ environment }) => environment) }));
  `;
  const ran = spawnSync(process.execPath, ["--input-type=module", "-e", script], { encoding: "utf8", timeout: 15000 });
  assert.equal(ran.status, 0, ran.stdout + ran.stderr);
  assert.deepEqual(JSON.parse(ran.stdout.trim().split("\n").at(-1)), {
    hits: ["~ppage.1"],
    decisions: [{ id: "~dpage.0", vectors: [{ values: [true], outcome: true }] }],
    comparisons: [{ id: "site", outcomes: ["lt"] }],
    where: ["browser", "browser"],
  });
});

// Bun makes async hooks it never calls: the epoch is worked out where it is
// read, from the context there, so a point several tests reach after an
// `await` is each one's.
for (const host of ["Bun", "a host whose hooks are never called"]) {
  test(`${host}: a probe after an await is its own test's`, () => {
    const runtimeUrl = new URL("../../runtime/javascript/runtime.mjs", import.meta.url).href;
    const script = `
      const real = process.getBuiltinModule;
      const { AsyncLocalStorage, AsyncResource } = real("node:async_hooks");
      let made = 0;
      process.getBuiltinModule = (name) => name === "node:async_hooks"
        ? { AsyncLocalStorage, AsyncResource, createHook: () => { made += 1; return { enable() {} }; } }
        : real(name);
      if (${host === "Bun"}) Object.defineProperty(process.versions, "bun", { value: "1.4.4" });
      const runtime = await import(${JSON.stringify(runtimeUrl)});
      const file = runtime.registerProbeV2({
        file: "src/late.js", key: "late", points: 1, decisionWidths: [], pointAliases: [], decisionAliases: [],
      });
      const scope = (testId) => ({ version: 1, runId: "run", workerId: "w", testId, testKey: testId, retry: 0, attemptId: testId + "-0" });
      const pause = (ms) => new Promise((done) => setTimeout(done, ms));
      const seen = {};
      const reach = (where) => {
        const before = file.hitEpochs[0] === file.clock.e;
        before || file.hit(0);
        (seen[where] ??= []).push(before, file.hitEpochs[0] === file.clock.e);
      };
      reach("outside");
      const one = (name, ms) => runtime.withCoverageCarrier({ scope: scope(name) }, async () => {
        await pause(ms);
        reach(name);
        await pause(ms);
        reach(name);
      });
      await one("alone", 1);
      await one("next", 1);
      await Promise.all([one("overlapping", 2), one("other", 3)]);
      // A new epoch for everything is one for the context at hand too.
      await runtime.withCoverageCarrier({ scope: scope("reset") }, async () => {
        await pause(1);
        reach("before");
        const state = globalThis.__SUPERCOV_MCDC_STATES__.values().next().value;
        state.probeV2NextEpoch = 4294967294;
        runtime.resetCoverage("past the wrap");
        await pause(1);
        reach("after");
      });
      console.log(JSON.stringify({ seen, made, fast: file.clock.fast }));
    `;
    const ran = spawnSync(process.execPath, ["--input-type=module", "-e", script], { encoding: "utf8", timeout: 15000 });
    assert.equal(ran.status, 0, ran.stdout + ran.stderr);
    const { seen, made, fast } = JSON.parse(ran.stdout.trim().split("\n").at(-1));
    assert.equal(fast, true);
    // Bun writes a warning for each hook made.
    assert.equal(made, host === "Bun" ? 0 : 1);
    assert.deepEqual(seen.outside, [false, true]);
    for (const name of ["alone", "next"])
      assert.deepEqual(seen[name], [false, true, true, true], name);
    // Two that take turns each record it again: the last epoch is all a point keeps.
    for (const name of ["overlapping", "other"])
      assert.deepEqual(seen[name].slice(0, 2), [false, true], name);
    assert.deepEqual(seen.before, [false, true]);
    assert.deepEqual(seen.after, [false, true]);
  });
}

// Vitest evaluates a module again for every test file, and each evaluation
// registers its file anew. The runtime keeps the module once, whatever its
// evaluations, and none of those alive once no module holds its file; and the
// epochs' wrap clears what it keeps.
test("a registered file no module holds is collected, and the epochs' wrap clears each module's", () => {
  const runtimeUrl = new URL("../../runtime/javascript/runtime.mjs", import.meta.url).href;
  const script = `
    const runtime = await import(${JSON.stringify(runtimeUrl)});
    const definition = (key) => ({ file: "src/" + key + ".js", key, points: 2, decisionWidths: [2], pointAliases: [], decisionAliases: [] });
    const collected = new Set();
    const registry = new FinalizationRegistry((key) => collected.add(key));
    const evaluations = 5000;
    for (let index = 0; index < evaluations; index += 1)
      registry.register(runtime.registerProbeV2(definition("dropped")), index);
    const live = runtime.registerProbeV2(definition("live"));
    runtime.resetCoverage("wrap");
    const reach = () => { live.hit(0); live.end(0, 2, true); };
    const epochs = () => [live.hitEpochs[0], live.module.pointEpochs[0], Math.max(...live.module.vectorEpochs)];
    reach();
    const before = epochs();
    for (let round = 0; round < 20 && collected.size < evaluations; round += 1) {
      globalThis.gc();
      await new Promise((done) => setTimeout(done, 10));
    }
    const state = globalThis.__SUPERCOV_MCDC_STATES__.values().next().value;
    state.probeV2NextEpoch = 4294967294;
    runtime.resetCoverage("past the wrap");
    const after = epochs();
    reach();
    console.log(JSON.stringify({ collected: collected.size, kept: [...state.modules.keys()], before, after, epoch: live.clock.e, again: epochs() }));
  `;
  const ran = spawnSync(process.execPath, ["--expose-gc", "--input-type=module", "-e", script], { encoding: "utf8", timeout: 30000 });
  assert.equal(ran.status, 0, ran.stdout + ran.stderr);
  const { collected, kept, before, after, epoch, again } = JSON.parse(ran.stdout.trim().split("\n").at(-1));
  assert.equal(collected, 5000);
  assert.deepEqual(kept.sort(), ["dropped", "live"]);
  assert.ok(before[0] > 0);
  assert.deepEqual(before, before.map(() => before[0]));
  // The wrap cleared the module's epochs, and the next context is the first
  // epoch again.
  assert.deepEqual(after, [0, 0, 0]);
  assert.equal(epoch, 1);
  assert.deepEqual(again, [1, 1, 1]);
});

test("Vitest strong workers reuse compiled code while evaluating each copy in isolation", () => {
  const cacheUrl = new URL("../../runtime/javascript/vitestCache.cjs", import.meta.url).href;
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-switch-cache-"));
  const script = `
    import vm from "node:vm";
    import { installCompileCache, saveCompileCache } from ${JSON.stringify(cacheUrl)};
    installCompileCache(${JSON.stringify(directory)}, true);
    const state = vm.runInThisContext[Symbol.for("supercov.compileCache")];
    const wrapper = "'use strict';async (__vite_ssr_exports__,slot)=>{{let calls=0;return [slot.a, ++calls, '" + String.fromCharCode(Number(process.argv[2])) + "']}}";
    const test = vm.runInThisContext(wrapper, { filename: "/project/test.ts", columnOffset: -51 });
    const answer = await test({}, { a: Number(process.argv[1]) });
    const compiled = state.unsaved.length;
    saveCompileCache();
    console.log(JSON.stringify({ answer, compiled }));
  `;
  try {
    for (const [index, unit, compiled] of [[-1, 0xd800, 1], [0, 0xd800, 0], [1, 0xd801, 1]]) {
      const ran = spawnSync(process.execPath, ["--input-type=module", "-e", script, "--", String(index), String(unit)], { encoding: "utf8", timeout: 15000 });
      assert.equal(ran.status, 0, ran.stdout + ran.stderr);
      assert.deepEqual(JSON.parse(ran.stdout), { answer: [index, 1, String.fromCharCode(unit)], compiled });
    }
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

// Vitest compiles every instrumented module again in each test file's
// worker. The first worker leaves what V8 compiled, the next starts from it
// and gets the same results; text that is not instrumented, and the
// filename-only form, go to vm as they came.
test("a worker compiles instrumented modules from the code the worker before it left", () => {
  const cacheUrl = new URL("../../runtime/javascript/vitestCache.cjs", import.meta.url).href;
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-compile-cache-"));
  const script = `
    const vm = (await import("node:vm")).default;
    const { readdirSync } = await import("node:fs");
    const { installCompileCache, saveCompileCache } = await import(${JSON.stringify(cacheUrl)});
    installCompileCache(${JSON.stringify(directory)});
    installCompileCache(${JSON.stringify(directory)});
    const state = vm.runInThisContext[Symbol.for("supercov.compileCache")];
    const module = "(function () { const __supercovHits = new Uint32Array(2); return function sum(n) { let t = 0; for (let i = 0; i < n; i += 1) t += i; __supercovHits[0] += 1; return [t, __supercovHits[0]]; }; })";
    const sum = vm.runInThisContext(module, { filename: "/project/src/sum.ts", lineOffset: 0, columnOffset: -12 })();
    const results = [sum(10), sum(100)];
    const compiled = state.unsaved.length;
    const plain = vm.runInThisContext("6 * 7", { filename: "plain.js" });
    const named = vm.runInThisContext("'__supercov' + 1", "named.js");
    const unsavedAfterPlain = state.unsaved.length;
    saveCompileCache();
    let thrown;
    try { vm.runInThisContext("__supercovMissing()", { filename: "/project/src/throws.ts" }); } catch (error) { thrown = error.constructor.name; }
    console.log(JSON.stringify({ results, compiled, plain, named, unsavedAfterPlain, files: readdirSync(${JSON.stringify(directory)}).length, thrown }));
  `;
  const run = () => {
    const ran = spawnSync(process.execPath, ["--input-type=module", "-e", script], { encoding: "utf8", timeout: 15000 });
    assert.equal(ran.status, 0, ran.stdout + ran.stderr);
    return JSON.parse(ran.stdout.trim().split("\n").at(-1));
  };
  try {
    const first = run();
    const second = run();
    for (const each of [first, second]) {
      assert.deepEqual(each.results, [[45, 1], [4950, 2]]);
      assert.equal(each.plain, 42);
      assert.equal(each.named, "__supercov1");
      // Only the instrumented module is kept: one file.
      assert.equal(each.files, 1);
      assert.equal(each.unsavedAfterPlain, each.compiled);
      assert.equal(each.thrown, "ReferenceError");
    }
    // The first compiled it; the second started from what the first left.
    assert.equal(first.compiled, 1);
    assert.equal(second.compiled, 0);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("every and some that stop at the first of several elements are decided by a pure callback's copy", async () => {
  const { methodV2, resetCoverage, testSnapshot } = await snapshotRuntime();
  resetCoverage("pure-callbacks");
  const outcomes = () =>
    Object.fromEntries((testSnapshot().comparisons ?? []).map(({ id, outcomes }) => [id, [...outcomes].sort()]));
  // A real bug: useState(items.every((item) => item.enabled)), with
  // lists of two that agree, and a mixed one.
  let calls = 0;
  const program = (c) => (calls++, c.enabled);
  const copy = (c) => c.enabled;
  const list = (...flags) => flags.map((enabled) => ({ enabled }));
  assert.equal(methodV2("agree", list(true, true), "every", "agree-arrow", copy).every(program), true);
  assert.equal(methodV2("agree", list(false, false), "every", "agree-arrow", copy).every(program), false);
  // The program's callback ran as the built-in ran it: three times, not five.
  assert.equal(calls, 3);
  assert.equal(methodV2("mixed", list(false, true), "every", "mixed-arrow", copy).every(program), false);
  assert.equal(methodV2("some-mixed", list(true, false), "some", "some-mixed-arrow", copy).some(program), true);
  // A copy that throws on a later element decides nothing.
  assert.equal(methodV2("throws", [{ enabled: false }, null], "every", "throws-arrow", copy).every(program), false);
  // Without a copy (an impure callback), as before.
  assert.equal(methodV2("impure", list(false, true), "every", "impure-arrow").every(program), false);
  const seen = outcomes();
  assert.deepEqual(
    { agree: seen.agree, mixed: seen.mixed, "some-mixed": seen["some-mixed"], throws: seen.throws, impure: seen.impure },
    { agree: ["same"], mixed: ["differs"], "some-mixed": ["differs"], throws: ["unknown"], impure: ["unknown"] },
  );
});

test("the mutants' probes record whether Stryker's replacement would differ, running the program's code once", async () => {
  const { arithV2, assignV2, methodV2, valueV2, resetCoverage, testSnapshot } = await snapshotRuntime();
  resetCoverage("infection-probes");
  const outcomes = () =>
    Object.fromEntries((testSnapshot().comparisons ?? []).map(({ id, outcomes }) => [id, [...outcomes].sort()]));
  // Arithmetic: 3 + 0 is 3 - 0; 6 * 2 is not 6 / 2; 2n / 0n throws, so it
  // differs; an object operand is unknown, and its valueOf runs once.
  assert.equal(arithV2("a", 3, 0, 0), 3);
  assert.equal(arithV2("b", 6, 2, 2), 12);
  assert.equal(arithV2("c", 2n, 0n, 2), 0n);
  let valueOfCalls = 0;
  assert.equal(arithV2("d", { valueOf: () => (valueOfCalls++, 4) }, 1, 1), 3);
  assert.equal(valueOfCalls, 1);
  // `x += 0` is `x -= 0`; the assigned value comes back.
  assert.equal(assignV2("e", 5, 0, 0), 0);
  // some/every: the callback runs as the built-in runs it.
  let calls = 0;
  const above1 = (x) => (calls++, x > 1);
  assert.equal(methodV2("f", [0, 2, 3], "some", "f-arrow").some(above1), true);
  assert.equal(calls, 2);
  assert.equal(methodV2("g", [2, 0], "some").some(above1), true);
  assert.equal(calls, 3);
  assert.equal(methodV2("h", [2], "every").every(above1), true);
  assert.equal(methodV2("i", [], "every").every(above1), true);
  // Removing filter loses the copy even when the predicate keeps every item.
  assert.deepEqual(methodV2("j", [1, 2, 3], "filter", "j-arrow").filter((x) => (x > 1 ? x : undefined)), [2, 3]);
  assert.deepEqual(methodV2("k", [1, 2, 3], "filter").filter(Boolean), [1, 2, 3]);
  const empty = [];
  assert.notEqual(methodV2("copy", empty, "slice").slice(), empty);
  const reused = [1];
  reused.constructor = { [Symbol.species]: function () { return reused; } };
  assert.equal(methodV2("shared", reused, "slice").slice(), reused);
  assert.equal(methodV2("shared-filter", reused, "filter").filter(Boolean), reused);
  const sorted = [1, 2];
  assert.equal(methodV2("l", sorted, "sort").sort(), sorted);
  // Strings, Math and dates, against the built-in counterpart.
  assert.equal(methodV2("m", "ABC", "toUpperCase").toUpperCase(), "ABC");
  assert.equal(methodV2("n", "a", "trim").trim(), "a");
  assert.equal(methodV2("o", "http", "startsWith").startsWith("http"), true);
  assert.equal(methodV2("p", Math, "min").min(2, 2), 2);
  const date = new Date(0);
  assert.equal(methodV2("q", date, "setUTCHours").setUTCHours(1), 3_600_000);
  assert.equal(date.getUTCHours(), 1);
  // Any other receiver comes back as it is.
  const custom = { some: () => "own" };
  assert.equal(methodV2("r", custom, "some"), custom);
  const plain = [1];
  assert.equal(methodV2("r", plain, "map"), plain);
  // A concise arrow's value. A regular expression comes back as it is.
  assert.equal(valueV2("s", undefined), undefined);
  const pattern = /^a+$/;
  assert.equal(methodV2("u", pattern, "test"), pattern);
  assert.deepEqual(outcomes(), {
    a: ["same"],
    b: ["differs"],
    c: ["differs"],
    d: ["unknown"],
    e: ["same"],
    f: ["differs"],
    "f-arrow": ["defined"],
    g: ["unknown"],
    h: ["same"],
    i: ["differs"],
    j: ["differs"],
    "j-arrow": ["defined", "undefined"],
    k: ["differs"],
    copy: ["differs"],
    shared: ["unknown"],
    "shared-filter": ["unknown"],
    l: ["same"],
    m: ["differs"],
    n: ["same"],
    o: ["same"],
    p: ["same"],
    q: ["differs"],
    s: ["undefined"],
  });
});

test("shared exports reveal the same workspace builder in either property order", (t) => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-exports-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const preload = resolve(import.meta.dirname, "../../runtime/javascript");
  for (const [file, properties] of [["far", "far: { holder }, holder"], ["near", "holder, far: { holder }"]]) {
    writeFileSync(resolve(root, file + ".cjs"), `
      class Builder { static build(options) { return options; } }
      const holder = { Builder };
      holder.self = holder;
      module.exports = { ${properties} };
    `);
  }
  writeFileSync(resolve(root, "indirect.cjs"), `
    class Builder { static build(options) { return options; } }
    module.exports = { shared: { holder: { Builder } } };
  `);
  writeFileSync(resolve(root, "direct.cjs"), 'module.exports = require("./indirect.cjs").shared;');
  const code = `
    const { shared } = require("./indirect.cjs");
    const options = { hostPath: process.env.SUPERCOV_PROJECT_ROOT, guestPath: "/guest/workspace", snapshotTag: "base" };
    const build = holder => holder.Builder.build(options).snapshotTag;
    const tags = [build(shared.holder)];
    for (const file of ["far", "near", "direct"]) tags.push(build(require("./" + file + ".cjs").holder));
    console.log(JSON.stringify(tags));
  `;
  const { status, stderr, stdout } = spawnSync(process.execPath, [
    "--require", resolve(preload, "v8CoverageHook.cjs"),
    "--import", pathToFileURL(resolve(preload, "register.mjs")).href, "--input-type=commonjs", "-e", code,
  ], {
    cwd: root, encoding: "utf8", timeout: 15_000,
    env: { ...process.env, NODE_OPTIONS: "", SUPERCOV_PROJECT_ROOT: root,
      SUPERCOV_EXECUTION_FINGERPRINT: "abcdef0123456789abcdef0123456789",
      SUPERCOV_RUN_ID: "exports", SUPERCOV_EVIDENCE_DIR: resolve(root, "evidence") },
  });
  assert.equal(status, 0, stdout + stderr);
  const scoped = "base-supercov-abcdef0123456789abcd";
  assert.deepEqual(JSON.parse(stdout), ["base", scoped, scoped, scoped]);
});

// Node's compile cache goes where the run keeps compiled code, and a
// command's own NODE_COMPILE_CACHE is left alone.
test("a process compiles into the run's cache unless the command named its own", () => {
  const hook = resolve(import.meta.dirname, "../../runtime/javascript/v8CoverageHook.cjs");
  const directory = mkdtempSync(resolve(tmpdir(), "supercov-node-cache-"));
  const script = `
    const module = await import("node:module");
    console.log(JSON.stringify({ dir: module.getCompileCacheDir?.() ?? null, supported: typeof module.enableCompileCache === "function" }));
  `;
  const run = (env) => {
    const ran = spawnSync(process.execPath, ["--require", hook, "--input-type=module", "-e", script], { encoding: "utf8", timeout: 15000, env: { ...process.env, NODE_COMPILE_CACHE: undefined, ...env } });
    assert.equal(ran.status, 0, ran.stdout + ran.stderr);
    return JSON.parse(ran.stdout.trim().split("\n").at(-1));
  };
  try {
    const ours = run({ SUPERCOV_COMPILE_CACHE: directory });
    if (process.platform === "win32")
      assert.equal(ours.dir, null);
    else if (ours.supported)
      assert.ok(ours.dir.startsWith(resolve(directory, "node")), ours.dir);
    const container = run({ SUPERCOV_COMPILE_CACHE: directory, SUPERCOV_CONTAINER: "1" });
    if (process.platform === "win32")
      assert.equal(container.dir, null);
    else if (container.supported)
      assert.ok(container.dir.startsWith(resolve(directory, "container-node")), container.dir);
    const native = run({ SUPERCOV_COMPILE_CACHE: directory, NODE_V8_COVERAGE: resolve(directory, "v8") });
    assert.equal(native.dir, null);
    const theirs = resolve(directory, "theirs");
    const kept = run({ SUPERCOV_COMPILE_CACHE: directory, NODE_COMPILE_CACHE: theirs });
    if (kept.supported)
      assert.ok(kept.dir.startsWith(theirs), kept.dir);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

// npm's own process (npm, npx), started through its link, runs none of the
// project's code: it writes nothing to the run's compile cache. A script of
// the project does.
test("npm's own process keeps no compiled code, a project's script does", { skip: process.platform === "win32" }, () => {
  const registerUrl = new URL("../../runtime/javascript/register.mjs", import.meta.url).href;
  const root = mkdtempSync(resolve(tmpdir(), "supercov-npm-cache-"));
  try {
    mkdirSync(resolve(root, "lib/node_modules/npm/bin"), { recursive: true });
    mkdirSync(resolve(root, "bin"));
    const body = "require('node:zlib'); module.exports = Array.from({ length: 50 }, (_, i) => i * 2);\n";
    writeFileSync(resolve(root, "lib/node_modules/npm/bin/npx-cli.js"), body);
    symlinkSync(resolve(root, "lib/node_modules/npm/bin/npx-cli.js"), resolve(root, "bin/npx"));
    writeFileSync(resolve(root, "script.cjs"), body);
    const cached = (script) => {
      const cache = resolve(root, `cache-${script.replaceAll("/", "-")}`);
      const ran = spawnSync(process.execPath, [`--import=${registerUrl}`, resolve(root, script)], { encoding: "utf8", timeout: 15000, env: { ...process.env, NODE_COMPILE_CACHE: undefined, SUPERCOV_COMPILE_CACHE: cache } });
      assert.equal(ran.status, 0, ran.stdout + ran.stderr);
      const files = [];
      const walk = (directory) => {
        for (const entry of readdirSync(directory, { withFileTypes: true }))
          entry.isDirectory() ? walk(resolve(directory, entry.name)) : files.push(entry.name);
      };
      try {
        walk(cache);
      } catch {
        // No cache directory: nothing was kept.
      }
      return files.length;
    };
    if (typeof Module.enableCompileCache !== "function")
      return;
    assert.equal(cached("bin/npx"), 0, "npx kept compiled code");
    assert.ok(cached("script.cjs") > 0, "a project's script kept none");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// And it is given nothing to measure with, nor Node's source maps. What the
// commands it runs come to is noted all the same.
test("npm's own process only notes the commands it runs", { skip: process.platform === "win32" }, () => {
  const preload = resolve(import.meta.dirname, "../../runtime/javascript");
  const root = mkdtempSync(resolve(tmpdir(), "supercov-npm-process-"));
  try {
    mkdirSync(resolve(root, "lib/node_modules/npm/bin"), { recursive: true });
    mkdirSync(resolve(root, "bin"));
    const body = `
      require("node:child_process").spawnSync(process.execPath, ["-e", "process.exit(3)"]);
      console.log(JSON.stringify({ pid: process.pid, measures: "__SUPERCOV_DIRECT_RUNTIME__" in globalThis, maps: process.sourceMapsEnabled }));`;
    writeFileSync(resolve(root, "lib/node_modules/npm/bin/npm-cli.js"), body);
    symlinkSync(resolve(root, "lib/node_modules/npm/bin/npm-cli.js"), resolve(root, "bin/npm"));
    writeFileSync(resolve(root, "script.cjs"), body);
    const run = (script, own = "") => {
      const ran = spawnSync(process.execPath, [resolve(root, script)], {
        encoding: "utf8", timeout: 15000, env: {
          ...process.env,
          NODE_OPTIONS: `--enable-source-maps --import=${pathToFileURL(resolve(preload, "register.mjs"))} --require=${JSON.stringify(resolve(preload, "v8CoverageHook.cjs"))} ${own}`,
          SUPERCOV_EXECUTION_LOG: resolve(root, "execution.jsonl"),
          SUPERCOV_DIRECT_INSTRUMENTATION: "1",
        },
      });
      assert.equal(ran.status, 0, ran.stdout + ran.stderr);
      const { pid, ...told } = JSON.parse(ran.stdout);
      const events = readFileSync(resolve(root, "execution.host.jsonl"), "utf8").trimEnd().split("\n").map((line) => JSON.parse(line)).filter((event) => event.pid === pid);
      assert.deepEqual(events.map(({ event, code }) => [event, code]), [["process", undefined], ["child-launch", undefined], ["child-exit", 3]]);
      return told;
    };
    const tells = process.sourceMapsEnabled !== undefined;
    assert.deepEqual(run("bin/npm"), { measures: false, ...(tells ? { maps: false } : {}) });
    // A command that asked for maps itself keeps them.
    assert.deepEqual(run("bin/npm", "--enable-source-maps"), { measures: false, ...(tells ? { maps: true } : {}) });
    assert.equal(run("script.cjs").measures, true);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// A worker thread uses no Node compile cache: Node writes a thread's compiled
// code as the thread ends, and a runner waits for its worker to end (AVA
// stopped a suite whose workers spent their end renaming cache files on a
// busy disk). Its process keeps the cache.
test("a worker thread keeps no compiled code, its process does", { skip: process.platform === "win32" }, () => {
  if (typeof Module.enableCompileCache !== "function")
    return;
  const registerUrl = new URL("../../runtime/javascript/register.mjs", import.meta.url).href;
  const root = mkdtempSync(resolve(tmpdir(), "supercov-worker-cache-"));
  try {
    const worker = `const { getCompileCacheDir } = require("node:module");
require("node:worker_threads").parentPort.postMessage({ dir: getCompileCacheDir() ?? null, execArgv: process.execArgv });`;
    writeFileSync(resolve(root, "main.mjs"), `
      import { getCompileCacheDir } from "node:module";
      import { Worker } from "node:worker_threads";
      const worker = new Worker(${JSON.stringify(worker)}, { eval: true });
      worker.once("message", (seen) => console.log(JSON.stringify({ main: getCompileCacheDir() ?? null, worker: seen })));
    `);
    const cache = resolve(root, "cache");
    const ran = spawnSync(process.execPath, [`--import=${registerUrl}`, resolve(root, "main.mjs")], { encoding: "utf8", timeout: 15000, env: { ...process.env, NODE_COMPILE_CACHE: undefined, SUPERCOV_COMPILE_CACHE: cache } });
    assert.equal(ran.status, 0, ran.stdout + ran.stderr);
    const seen = JSON.parse(ran.stdout.trim().split("\n").at(-1));
    assert.ok(seen.main?.startsWith(resolve(cache, "node")), JSON.stringify(seen));
    // The preload ran in the worker too.
    assert.ok(seen.worker.execArgv.includes(`--import=${registerUrl}`), JSON.stringify(seen));
    assert.equal(seen.worker.dir, null, JSON.stringify(seen));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// The run's own script can be saved by Vitest after a file finishes, before
// its worker ends. Even there Node should have no packages to write at exit.
test("Vitest threads share only the recorder and write it only on an explicit save", { skip: process.platform === "win32" }, async () => {
  if (typeof Module.enableCompileCache !== "function")
    return;
  const { Worker } = await import("node:worker_threads");
  const root = mkdtempSync(resolve(tmpdir(), "supercov-vitest-thread-"));
  try {
    for (const name of ["v8CoverageHook.cjs", "vitestCache.cjs"])
      writeFileSync(resolve(root, name), readFileSync(new URL("../../runtime/javascript/" + name, import.meta.url)));
    const start = `
      exports.files = {};
      exports.own = module.own;
      exports.start = () => module.own?.keepAtExit?.();
      exports.part = () => {};
    `;
    writeFileSync(resolve(root, "processStart.cjs"), start);
    writeFileSync(resolve(root, "own.cjs"), `/*${"a".repeat(64)} instance*/ ({
      "./processStart.cjs": function (exports, require, module) { ${start} }
    })`);
    const script = resolve(root, "worker.cjs");
    writeFileSync(script, `
      const { parentPort, workerData } = require("node:worker_threads");
      require("./v8CoverageHook.cjs");
      const { own } = require("./processStart.cjs");
      if (workerData) require("./vitestCache.cjs").saveCompileCache();
      parentPort.postMessage([require("node:module").getCompileCacheDir() ?? null, own?.instance, !!own?.keep]);
    `);
    const run = (save, overrides = {}) => new Promise((accept, reject) => {
      const worker = new Worker(script, { workerData: save, execArgv: [], env: {
        SUPERCOV_COMPILE_CACHE: root, SUPERCOV_INSIDE_VITEST: "1", ...overrides,
      } });
      let result;
      worker.once("error", reject);
      worker.once("message", value => { result = value; });
      worker.once("exit", code => code === 0 ? accept(result) : reject(new Error("worker exited " + code)));
    });
    const kept = resolve(root, "supercov-vitest-thread");
    assert.deepEqual(await run(true, { SUPERCOV_INSIDE_VITEST: "0" }), [null, undefined, false]);
    assert.deepEqual(await run(true, { SUPERCOV_STRONG: "1" }), [null, undefined, false]);
    assert.deepEqual(await run(false), [null, "instance", true]);
    assert.ok(!existsSync(kept));
    for (const generation of [1, 2, 3]) {
      assert.deepEqual(await run(true), [null, "instance", true]);
      assert.equal(readFileSync(kept)[64], generation);
    }
    assert.deepEqual(await run(true), [null, "instance", false]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// A test that spies on a built-in collection method counts its own code's
// calls: a probe's first hit, a decision's end and a selection record through
// the built-ins as the runtime found them, so the count is what it is without
// Supercov.
test("a test's spy on Map, Set or Array methods sees none of the runtime's calls", () => {
  const runtimeUrl = new URL("../../runtime/javascript/runtime.mjs", import.meta.url).href;
  const script = `
    const runtime = await import(${JSON.stringify(runtimeUrl)});
    ${TEST_SNAPSHOT}
    runtime.enableRuntimeSnapshotEvidence();
    const file = runtime.registerProbeV2({ key: "spied", points: 8, decisionWidths: [2], selectionPoints: [4, 1] });
    runtime.resetCoverage("spied");
    const counts = { mapSet: 0, mapGet: 0, mapHas: 0, setAdd: 0, setHas: 0, push: 0 };
    const spy = (proto, name, count) => {
      const original = proto[name];
      proto[name] = function (...args) { counts[count] += 1; return original.apply(this, args); };
      return () => { proto[name] = original; };
    };
    const restore = [spy(Map.prototype, "set", "mapSet"), spy(Map.prototype, "get", "mapGet"), spy(Map.prototype, "has", "mapHas"),
      spy(Set.prototype, "add", "setAdd"), spy(Set.prototype, "has", "setHas"), spy(Array.prototype, "push", "push")];
    for (let index = 0; index < 4; index += 1) file.hit(index);
    runtime.mcdcEndV2(file, 0, 1 + 3, true);
    runtime.selectShortV2(file, 4, 0, "or");
    restore.forEach((undo) => undo());
    const snapshot = testSnapshot(runtime);
    console.log(JSON.stringify({ counts, hits: snapshot.hits.length, decisions: snapshot.decisions.length }));
  `;
  const ran = spawnSync(process.execPath, ["--input-type=module", "-e", script], { encoding: "utf8", timeout: 15000 });
  assert.equal(ran.status, 0, ran.stdout + ran.stderr);
  const { counts, hits, decisions } = JSON.parse(ran.stdout.trim().split("\n").at(-1));
  assert.deepEqual(counts, { mapSet: 0, mapGet: 0, mapHas: 0, setAdd: 0, setHas: 0, push: 0 });
  assert.ok(hits >= 4, `${hits}`);
  assert.equal(decisions, 1);
});

// A decision of more than 32 conditions is recorded by its name, any other by
// its place in its module, never one of them both ways.
test("decision events distinguish width, outcome, phase and decision, by name and by place", async () => {
  const runtime = await snapshotRuntime();
  const scope = { version: 1, runId: "run", workerId: "w", testId: "t", testKey: "t", retry: 0, attemptId: "t-0" };
  const widths = [1, 2, 30, 31, 32];
  const files = widths.map(width => runtime.registerProbeV2({ key: "vectors", points: 0, decisionWidths: [width, width] }));
  for (const testId of ["one", "two"]) {
    runtime.resetCoverage(testId);
    for (const phaseId of ["p", "q", "p"]) {
      runtime.withCoverageCarrier({ scope, phaseId }, () => {
        for (const [i, width] of widths.entries()) {
          for (const index of [0, 1]) {
            for (const outcome of [true, false]) {
              for (let evaluated = 0; evaluated < 2; evaluated += 1) {
                if (index === 1) {
                  files[i].end(index, 2, outcome);
                  continue;
                }
                const frame = runtime.mcdcBegin("~dvectors." + index, width);
                runtime.mcdcCondition(frame, 0, true);
                assert.equal(runtime.mcdcEnd(frame, outcome), outcome);
              }
            }
          }
        }
      });
    }
    const snapshot = runtime.testSnapshot();
    assert.equal(snapshot.decisions.length, 2);
    for (const [index, decision] of snapshot.decisions.entries()) {
      assert.equal(decision.id, "~dvectors." + index);
      assert.deepEqual(decision.vectors, widths.flatMap(width => [true, false].map(outcome => ({
        values: [true, ...Array(width - 1).fill(null)], outcome,
      }))));
      for (const phase of ["p", "q"]) {
        const events = snapshot.events.filter(event => event.id === decision.id && event.phaseId === phase);
        assert.deepEqual(events.map(event => event.vector), decision.vectors);
      }
    }
    assert.equal(snapshot.events.length, 40);
  }
});

test("hit positions and decision vectors stay local to each test across aliases and phases", async () => {
  const runtime = await snapshotRuntime();
  const definition = { key: "shared", points: 3, pointAliases: [2, 0], decisionWidths: [2] };
  const first = runtime.registerProbeV2(definition);
  const second = runtime.registerProbeV2(definition);
  const scope = { version: 1, runId: "run", workerId: "w", testId: "t", testKey: "t", retry: 0, attemptId: "t-0" };
  for (const order of [[0, 1], [1, 0]]) {
    runtime.resetCoverage("order-" + order[0]);
    for (const phaseId of ["before", "after", "before"]) {
      runtime.withCoverageCarrier({ scope, phaseId }, () => {
        for (const index of order) first.hit(index);
        second.hit(2);
        // As a `case` of a switch says it, by its name.
        runtime.coverageHit("case");
        runtime.coverageHit("case");
        first.end(0, 2, true);
        second.end(0, 2, true);
        second.end(0, 5, false);
      });
    }
    const snapshot = runtime.testSnapshot();
    assert.deepEqual(snapshot.hits, [...order.map(index => "~pshared." + index), "case"]);
    assert.deepEqual(snapshot.decisions, [{ id: "~dshared.0", vectors: [
      { values: [true, null], outcome: true }, { values: [true, false], outcome: false },
    ] }]);
    assert.deepEqual(snapshot.events.map(event => event.phaseId), [
      ...Array(5).fill("before"), ...Array(5).fill("after"),
    ]);
  }
});

// A page keeps its events as columns, not an object each. What is read of it
// (coverageSnapshotColumns) is what columnarEvents made of the snapshot's
// events, byte for byte, and coverageSnapshot still gives every event as the
// object it was: hits and decisions, with and without a phase, an empty phase.
test("a page's events kept as columns are what columnarEvents made of them", () => {
  const snapshotsUrl = new URL("../../runtime/javascript/snapshots.mjs", import.meta.url).href;
  const { results, events } = inPage(`
    const { columnarEvents } = await import(${JSON.stringify(snapshotsUrl)});
    const compare = () => [JSON.stringify(runtime.coverageSnapshotColumns()), JSON.stringify(columnarEvents(runtime.coverageSnapshot()))];
    const results = [compare()];
    const file = runtime.registerProbeV2({
      file: "src/columns.js", key: "columns", points: 4, decisionWidths: [1], pointAliases: [], decisionAliases: [],
    });
    runtime.coverageHitV2(file, 0);
    phase("first");
    runtime.coverageHitV2(file, 1);
    runtime.mcdcEndV2(file, 0, 2, true);
    phase("");
    runtime.coverageHitV2(file, 2);
    phase("second");
    runtime.coverageHitV2(file, 1);
    runtime.coverageHitV2(file, 3);
    runtime.mcdcEndV2(file, 0, 1, false);
    results.push(compare());
    console.log(JSON.stringify({ results, events: runtime.coverageSnapshot().events }));
  `);
  for (const [columns, converted] of results) assert.equal(columns, converted);
  // The second comparison had events to put in columns, of both kinds.
  assert.match(results[1][0], /"eventColumns"/u);
  assert.deepEqual([...new Set(events.map((event) => event.type))].sort(), ["decision", "hit"]);
  assert.deepEqual([...new Set(events.map((event) => event.phaseId))], [undefined, "first", "second"]);
  for (const event of events) {
    assert.deepEqual(Object.keys(event), event.type === "hit"
      ? ["type", "id", "timestampMs", ...(event.phaseId ? ["phaseId"] : []), "environment"]
      : ["type", "id", "vector", "timestampMs", ...(event.phaseId ? ["phaseId"] : []), "environment"]);
  }
});

test("a process writing records writes each value its probes see once per context, after saying it records values", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-server-values-"));
  try {
    const runtime = pathToFileURL(resolve("runtime/javascript/runtime.mjs")).href;
    const child = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `const runtime = await import(${JSON.stringify(runtime)});
         // One selection: points 0-3 are short falsy, short truthy, right
         // falsy and right truthy, named by their table's key and place.
         const file = runtime.registerProbeV2({
           key: "k",
           points: 4,
           decisionWidths: [],
           selectionPoints: [0, 1],
         });
         const scope = (attemptId) => ({ version: 1, runId: "run-values", workerId: "w", testId: attemptId, testKey: attemptId, retry: 0, attemptId });
         // Outside any test: the process's background. A repeat is not
         // written again.
         runtime.compareV2("src/a.js:1:1", 1, 2, 0);
         runtime.compareV2("src/a.js:1:1", 1, 2, 0);
         runtime.compareV2("src/a.js:1:1", 2, 2, 0);
         // Each test's own, once each: the relation the background saw is
         // the first test's too.
         for (const attempt of ["first", "second"]) {
           await runtime.withCoverageCarrier({ version: 1, scope: scope(attempt) }, async () => {
             runtime.compareV2("src/a.js:1:1", 1, 2, 0);
             runtime.compareV2("src/a.js:1:1", 1, 2, 0);
             runtime.arithV2("src/a.js:2:1-2:6#arith", 3, 0, 0);
             runtime.selectShortV2(file, 0, "", 0) || runtime.selectRightV2(file, 0, 0);
             runtime.selectShortV2(file, 0, "", 0) || runtime.selectRightV2(file, 0, 0);
           });
         }
         await new Promise((done) => setImmediate(done));
         // From here on its values are in its snapshot: nothing more is written.
         runtime.enableRuntimeSnapshotEvidence();
         runtime.compareV2("src/a.js:1:1", 3, 2, 0);
         process.stdout.write(JSON.stringify(runtime.runtimeSnapshot().comparisons));`,
      ],
      {
        cwd: process.cwd(),
        env: { ...process.env, SUPERCOV_RUN_ID: "run-values", SUPERCOV_SERVER_EVIDENCE_ROOT: root },
        encoding: "utf8",
      },
    );
    assert.equal(child.status, 0, child.stderr);
    assert.deepEqual(JSON.parse(child.stdout), [{ id: "src/a.js:1:1", outcomes: ["gt"] }]);
    const read = (directory) =>
      readdirSync(directory)
        .filter((file) => file.endsWith(".jsonl"))
        .sort()
        .map((file) => journalEvents(resolve(directory, file)));
    const values = (records) =>
      records
        .filter((record) => record.type !== "hit")
        .map(({ type, id, outcome }) => [type, id, outcome].filter((part) => part !== undefined).join(" "));
    const [background] = read(resolve(root, "run-values", "background"));
    assert.deepEqual(values(background), ["values", "comparison src/a.js:1:1 lt", "comparison src/a.js:1:1 eq"]);
    const attempts = read(resolve(root, "run-values", "attempts"));
    assert.equal(attempts.length, 2);
    for (const records of attempts) {
      // The note comes first, and names the attempt the lines after it are.
      assert.equal(records[0].type, "values");
      assert.ok(records.every((record) => record.scope.attemptId === records[0].scope.attemptId));
      assert.deepEqual(values(records), [
        "values",
        "comparison src/a.js:1:1 lt",
        "comparison src/a.js:2:1-2:6#arith same",
        // By the place of the point hit: the report reads its branch there.
        "logical ~pk.2 RF",
      ]);
    }
    assert.deepEqual(attempts.map((records) => records[0].scope.attemptId).sort(), ["first", "second"]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a module-level literal is read through a proxy that records which keys each read named, and while a module loads, its escapes", async () => {
  const { trackV2, resumeV2, registerProbeV2 } = await import("../../runtime/javascript/runtime.mjs");
  const hits = [];
  const file = { hit: (place) => hits.push(place) };
  const taken = () => hits.splice(0).sort((a, b) => a - b);
  // A primitive comes back as it is.
  assert.equal(trackV2(file, 0, [], "plain"), "plain");
  assert.equal(trackV2(file, 0, [], null), null);
  // Registering a module marks it loading until its top level ends, or the
  // next microtask where it never does: reads then hit the escapes (any + 1,
  // a key's + 1).
  const registered = registerProbeV2({ key: "values", points: 10, decisionWidths: [], defaultCount: 0, selectionPoints: [0, 0], selectionTrees: [] });
  const words = trackV2(file, 0, ["en"], { en: trackV2(file, 4, ["hi"], { hi: "Hello", bye: "Bye" }), fr: "Bonjour" });
  assert.equal(words.en.hi, "Hello");
  assert.deepEqual(taken(), [1, 3, 5, 7]);
  registered.loaded();
  assert.equal(words.fr, "Bonjour");
  assert.deepEqual(taken(), [0]);
  registerProbeV2({ key: "throws", points: 1, decisionWidths: [], defaultCount: 0, selectionPoints: [0, 0], selectionTrees: [] });
  words.fr;
  assert.deepEqual(taken(), [1]);
  await Promise.resolve();
  // Later, reads: any read of a literal, and its key's where it has one.
  assert.equal(words.fr, "Bonjour");
  assert.deepEqual(taken(), [0]);
  assert.equal(words.en.bye, "Bye");
  assert.deepEqual(taken(), [0, 2, 4]);
  assert.equal("hi" in words.en, true);
  assert.deepEqual(Object.keys(words.en), ["hi", "bye"]);
  assert.equal(Object.getOwnPropertyDescriptor(words.en, "hi").value, "Hello");
  // `in`, Object.keys (which reads each key's descriptor) and the descriptor.
  assert.equal(taken().filter((place) => place === 6).length, 3);
  // Writes, definitions and deletions reach the literal.
  words.en.hi = "Hi";
  Object.defineProperty(words.en, "new", { value: 1, configurable: true });
  delete words.en.new;
  assert.equal(words.en.hi, "Hi");
  assert.equal(Object.hasOwn(words.en, "new"), false);
  // A proxy behaves as its target.
  const list = trackV2(file, 8, ["0"], ["a", "b"]);
  assert.equal(Array.isArray(list), true);
  assert.deepEqual([...list], ["a", "b"]);
  assert.equal(JSON.stringify(words), '{"en":{"hi":"Hi","bye":"Bye"},"fr":"Bonjour"}');
  // structuredClone copies a value holding one through its traps.
  taken();
  const cloned = structuredClone({ words, list, kept: new Map([["k", list]]), set: new Set([words.en]), at: new Date(0) });
  assert.deepEqual(cloned.words, { en: { hi: "Hi", bye: "Bye" }, fr: "Bonjour" });
  assert.deepEqual(cloned.kept.get("k"), ["a", "b"]);
  assert.equal(cloned.at.getTime(), 0);
  assert.ok(taken().includes(8));
  assert.deepEqual(structuredClone({ a: 1 }), { a: 1 });
  assert.deepEqual(structuredClone({ a: 1 }, {}), { a: 1 });
  assert.throws(() => structuredClone(() => 1), { name: "DataCloneError" });
  assert.deepEqual(structuredClone(words, {}).en, { hi: "Hi", bye: "Bye" });
  // A module's top level resumes loading after an await.
  taken();
  assert.equal(resumeV2(registered, 7), 7);
  words.fr;
  assert.deepEqual(taken(), [1]);
  await Promise.resolve();
  // A hit that throws reads on.
  const failing = trackV2({ hit: () => { throw new Error("no"); } }, 0, [], { a: 1 });
  assert.equal(failing.a, 1);
});

test("a forked worker publishes scoped evidence before sending its reply", () => {
  const root = mkdtempSync(resolve(tmpdir(), "supercov-ipc-"));
  const runtime = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href;
  const transport = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/transport.cjs")).href;
  const fixture = pathToFileURL(resolve(import.meta.dirname, "fixtures/attempt-events.mjs")).href;
  try {
    const child = spawnSync(process.execPath, ["--input-type=module", "--eval", `
      import assert from "node:assert/strict";
      import { journalEvents } from ${JSON.stringify(fixture)};
      import { serverEvidencePath } from ${JSON.stringify(transport)};
      const scope = { version: 1, runId: "run", workerId: "w", testId: "t", testKey: "t", retry: 0, attemptId: "t-0" };
      const path = serverEvidencePath(scope);
      const reply = { value: 10 };
      const callback = () => {};
      // Inspect the file at the instant IPC hands off the reply. The
      // parent can stop the worker before it gets its next microtask.
      process.send = function(message, done) {
        assert.equal(this, process);
        assert.equal(message, reply);
        assert.equal(done, callback);
        const hits = journalEvents(path).filter(record => record.type === "hit");
        assert.deepEqual(hits.map(record => [record.id, record.phaseId]), [["double", "t-0:phase:0"]]);
        return false;
      };
      const runtime = await import(${JSON.stringify(runtime)});
      runtime.withCoverageCarrier({ version: 1, scope, phaseId: "t-0:phase:0" }, () => {
        runtime.coverageHit("double");
        assert.equal(process.send(reply, callback), false);
        assert.equal(process.send(reply, callback), false);
      });
    `], { encoding: "utf8", env: { ...process.env, SUPERCOV_SERVER_EVIDENCE_ROOT: root } });
    assert.equal(child.status, 0, child.stderr);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
