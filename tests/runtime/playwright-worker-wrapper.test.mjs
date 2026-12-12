import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";

// A Playwright runner that forks a test worker from its worker entry and
// spawns a web server the way `webServer` does. Each child reports whether
// the wrapper loaded `@playwright/test` into it.
function project(t, workerEntry) {
  const root = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-playwright-worker-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const write = (file, contents) => {
    mkdirSync(dirname(resolve(root, file)), { recursive: true });
    writeFileSync(resolve(root, file), contents);
  };
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(root, ".supercov/node_modules"), { recursive: true });
  write("package.json", JSON.stringify({ name: "project" }));
  write("playwright.config.mjs", "export default {};\n");
  write("node_modules/@playwright/test/package.json", JSON.stringify({ name: "@playwright/test", main: "index.js" }));
  write("node_modules/@playwright/test/index.js", [
    "require('node:fs').appendFileSync(process.env.LOADED, process.env.ROLE + '\\n');",
    "const test = () => {}; test.extend = () => test; test.describe = () => {};",
    "exports.test = test; exports.expect = () => {}; exports.chromium = {};",
    "",
  ].join("\n"));
  write("node_modules/playwright/cli.js", [
    "const { fork, spawn } = require('node:child_process');",
    "const { resolve } = require('node:path');",
    `const worker = fork(resolve(${JSON.stringify(root)}, ${JSON.stringify(workerEntry)}), [], { env: { ...process.env, ROLE: 'worker' } });`,
    "const server = spawn(process.execPath, [resolve(__dirname, '../../server.js')], { env: { ...process.env, ROLE: 'server' }, stdio: 'inherit' });",
    "let open = 2; const done = () => { if (--open === 0) process.exit(0); };",
    "worker.on('exit', done); server.on('exit', done);",
    "",
  ].join("\n"));
  write(workerEntry, "setTimeout(() => process.exit(0), 50);\n");
  write("server.js", "setTimeout(() => process.exit(0), 50);\n");
  return root;
}

function run(root) {
  const loaded = resolve(root, "loaded.txt");
  writeFileSync(loaded, "");
  const result = spawnSync(process.execPath, [
    `--import=${pathToFileURL(resolve(root, ".supercov/node_modules/register.mjs")).href}`,
    resolve(root, "node_modules/playwright/cli.js"),
  ], {
    cwd: root,
    encoding: "utf8",
    timeout: 20000,
    env: {
      ...process.env,
      NODE_OPTIONS: `--import=${pathToFileURL(resolve(root, ".supercov/node_modules/register.mjs")).href}`,
      SUPERCOV_GENERATED_PLAYWRIGHT_CONFIG: resolve(root, "playwright.config.mjs"),
      SUPERCOV_CJS_INTERCEPT: "1",
      SUPERCOV_PROJECT_ROOT: root,
      ROLE: "runner",
      LOADED: loaded,
    },
  });
  assert.equal(result.status, 0, result.stderr);
  return readFileSync(loaded, "utf8").split("\n").filter(Boolean).sort();
}

// The runner lists the tests with the wrapper's fixtures, as its workers run
// them; the servers it starts never load it.
test("only the runner and its test workers load the Playwright wrapper", t => {
  const root = project(t, "node_modules/playwright/lib/worker/workerProcessEntry.js");
  assert.deepEqual(run(root), ["runner", "worker"]);
});

test("a worker installed outside node_modules still loads it", t => {
  // Yarn Plug'n'Play keeps packages in zip archives, with no node_modules path
  // to recognise Playwright's files by: the runner's mark is what tells.
  const root = project(t, ".yarn/unplugged/playwright/lib/worker/workerProcessEntry.js");
  assert.deepEqual(run(root), ["runner", "worker"]);
});

test("live contexts prepare together and every frame gets the phase and its own browser's cookies", (t) => {
  const root = project(t, "worker.js");
  writeFileSync(resolve(root, "node_modules/@playwright/test/index.js"), `
    exports.test = { extend: fixtures => fixtures };
    exports.expect = () => {};
    exports.chromium = new class { async launchPersistentContext(context) { return context; } };
  `);
  writeFileSync(resolve(root, "suite.mjs"), `
    import assert from "node:assert/strict";
    import { runInNewContext } from "node:vm";
    import { chromium, test } from "./.supercov/node_modules/playwright.mjs";
    const registered = [];
    let release;
    const slow = new Promise(resolve => release = resolve);
    class Page {
      constructor(owner) { this.owner = owner; this.phases = []; }
      context() { return this.owner; }
      workers() { return []; }
      on() {}
      frames() { return [this]; }
      async goto() {}
      async evaluate(fn, args) {
        if (!args?.id) return;
        const frame = { args, document: {}, location: { hostname: "localhost" }, localStorage: { setItem() {} } };
        runInNewContext("(" + fn + ")(args)", frame);
        this.phases.push(frame.__SUPERCOV_PHASE_ID__);
      }
    }
    class Context {
      constructor(id, engine) { this.id = id; this.engine = engine; this.page = new Page(this); this.batches = []; }
      browser() { return { browserType: () => ({ name: () => this.engine }) }; }
      async addInitScript() {}
      async exposeBinding() {}
      serviceWorkers() { return []; }
      pages() { return [this.page]; }
      handlers = [];
      listeners() { return this.handlers; }
      on(event, handler) {
        if (event === "page") {
          registered.push(this.id);
          this.handlers.push(handler);
        }
      }
      async addCookies(cookies) {
        this.batches.push(cookies);
        if (this.id === 0) await slow;
        if (this.id === 2) release();
      }
    }
    const contexts = [new Context(0, "chromium"), new Context(1, "firefox"), new Context(2, "chromium")];
    for (const context of contexts) await chromium.launchPersistentContext(context);
    registered.length = 0;
    const info = { project: { use: {} }, workerIndex: 0, testId: "test", title: "test", titlePath: ["test"], file: "suite.mjs", retry: 0, status: "passed" };
    await test.mcdcAutoCollect[0]({}, async () => {
      assert.deepEqual(registered, [0, 1, 2]);
      await test.page({ page: contexts[0].page }, async page => {
        await page.goto("http://localhost/");
        await page.goto("http://localhost/again");
      }, info);
    }, info);
    for (const context of contexts) {
      assert.equal(context.batches.length, 3);
      assert.equal(context.page.phases.length, 2);
      assert.notEqual(context.page.phases[0], context.page.phases[1]);
      for (const [i, phase] of context.page.phases.entries()) {
        const cookies = context.batches[i + 1];
        assert.equal(cookies.some(c => c.sameSite === "Lax"), context.engine !== "chromium");
        const site = cookies.find(c => c.name === "__supercov_phase_site");
        assert.equal(decodeURIComponent(site.value), phase);
      }
    }
  `);
  const result = spawnSync(process.execPath, ["suite.mjs"], {
    cwd: root, encoding: "utf8", timeout: 10000,
    env: { ...process.env, SUPERCOV_EVIDENCE_DIR: resolve(root, "evidence") },
  });
  assert.equal(result.status, 0, result.stderr);
});
