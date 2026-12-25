import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

function project(t) {
  const root = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-node-types-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const preload = resolve(root, ".supercov/node_modules");
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), preload, { recursive: true });
  const files = [];
  const write = (file, source) => {
    files.push({ path: file });
    writeFileSync(resolve(root, file), source);
  };
  mkdirSync(resolve(root, "test"));
  write("package.json", '{"type":"module"}');
  const run = (mode, flags = []) => {
    writeFileSync(resolve(root, ".supercov/frontend-cache.json"), JSON.stringify({ artifacts: files }));
    const args = ["--experimental-" + mode + "-types", ...flags, "--test", "--test-concurrency=1"];
    const env = {
      ...process.env,
      NODE_TEST_CONTEXT: undefined,
      NODE_COMPILE_CACHE: undefined,
      NODE_V8_COVERAGE: undefined,
      NODE_OPTIONS: `--enable-source-maps --import=${pathToFileURL(resolve(preload, "register.mjs"))} --require=${JSON.stringify(resolve(preload, "v8CoverageHook.cjs"))}`,
      SUPERCOV_COMPILE_CACHE: resolve(root, "scratch"),
      SUPERCOV_PHASE_TIMING: "1",
    };
    return spawnSync(process.execPath, args, { cwd: root, encoding: "utf8", env, timeout: 30000 });
  };
  return { write, run, root };
}

const supported = Number(process.versions.node.split(".")[0]) >= 22 && process.features.typescript;
// Node 26 only strips types.
const transforms = supported && process.allowedNodeEnvironmentFlags.has("--experimental-transform-types");
const share = process.platform !== "win32" && process.versions.node.startsWith("22.") && !!process.getBuiltinModule("node:module").registerHooks;
for (const mode of ["strip", "transform"]) {
  test(`native TypeScript workers use the loaded source in ${mode} mode`, { skip: mode === "strip" ? !supported : !transforms }, t => {
    const { write, run } = project(t);
    write("test/a.test.ts", `
      import { writeFileSync } from "node:fs";
      import { test } from "node:test";
      import assert from "node:assert/strict";
      import { n } from "../value.mts";
      test("first", () => {
        assert.equal(n, 1);
        writeFileSync("value.mts", "export const n: number = 2;");
      });
    `);
    write("test/b.test.mts", `
      import { test } from "node:test";
      import assert from "node:assert/strict";
      import { n } from "../value.mts";
      test("second", () => assert.equal(n, 2));
    `);
    write("value.mts", mode === "strip" ? "export const n: number = 1;" : "enum N { A, B } export const n = N.B;");
    write("unused.ts", "export const unused: =");
    const result = run(mode);
    const output = result.stdout + result.stderr;
    assert.equal(result.status, 0, output);
    assert.match(output, /pass 2/);
    assert.equal(output.match(/shared TypeScript/g)?.length ?? 0, share ? 3 : 0, output);
  });
}

test("TypeScript syntax errors stay with the worker that imports the file", { skip: !supported }, t => {
  const { write, run } = project(t);
  write("test/a.test.ts", 'import { test } from "node:test"; test("other file", () => {});');
  write("test/b.test.mts", 'import "../bad.ts";');
  write("bad.ts", "export const bad: = 3;");
  const result = run("strip");
  const output = result.stdout + result.stderr;
  assert.equal(result.status, 1, output);
  assert.match(output, /bad\.ts/);
  assert.match(output, /pass 1/);
  assert.match(output, /fail 1/);
});

test("a worker ignores a changed translation cache", { skip: !share }, t => {
  const { write, run } = project(t);
  write("test/a.test.mts", `
    import { readdirSync, writeFileSync } from "node:fs";
    const file = readdirSync("scratch").find(name => name.startsWith("types-"));
    writeFileSync("scratch/" + file, JSON.stringify([process.version, "strip", [
      [new URL("./b.test.mts", import.meta.url).href, ["export const n: number = 1;", "throw Error('wrong file')"]],
    ]]));
  `);
  write("test/b.test.mts", "export const n: number = 1;");
  write("test/c.test.mts", "export const n: number = 2;");
  const result = run("strip");
  const output = result.stdout + result.stderr;
  assert.equal(result.status, 0, output);
  assert.match(output, /pass 3/);
  assert.equal(output.match(/shared TypeScript/g)?.length, 1, output);
});

test("an additional preload leaves TypeScript translation to the command", { skip: !share }, t => {
  const { write, run } = project(t);
  write("custom.mjs", `
    import { registerHooks } from "node:module";
    registerHooks({ load(url, context, next) {
      const loaded = next(url, context);
      if (url.endsWith("/value.ts")) return { ...loaded, source: "export const n: number = 2;" };
      return loaded;
    }});
  `);
  write("test/a.test.mts", 'import { n } from "../value.ts"; if (n !== 2) throw Error("missing loader");');
  write("test/b.test.ts", "export const n: number = 1;");
  write("value.ts", "export const n: number = 1;");
  const result = run("strip", ["--import=./custom.mjs"]);
  const output = result.stdout + result.stderr;
  assert.equal(result.status, 0, output);
  assert.match(output, /pass 2/);
  assert.doesNotMatch(output, /shared TypeScript/);
});

test("workers check each translated file against the coordinator's index", { skip: !share }, t => {
  const { write, run } = project(t);
  write("test/a.test.mts", `
    import { readdirSync, readFileSync, writeFileSync, unlinkSync } from "node:fs";
    const file = readdirSync("scratch").find(name => name.startsWith("types-"));
    const [, , entries] = JSON.parse(readFileSync("scratch/" + file));
    for (const [url, [, hash]] of entries) {
      if (url.endsWith("/b.test.mts")) writeFileSync("scratch/translated-" + hash, "throw Error('wrong file')");
      if (url.endsWith("/c.test.mts")) unlinkSync("scratch/translated-" + hash);
    }
  `);
  for (const name of ["b", "c", "d"])
    write(`test/${name}.test.mts`, "export const n: number = 1;");
  const result = run("strip");
  const output = result.stdout + result.stderr;
  assert.equal(result.status, 0, output);
  assert.match(output, /pass 4/);
  assert.equal(output.match(/shared TypeScript/g)?.length, 2, output);
});

test("native TypeScript keeps source locations and does not translate CommonJS as an ES module", { skip: !transforms }, t => {
  const { write, run } = project(t);
  write("test/line.test.mts", `import assert from "node:assert/strict";
enum State {
  Done
}
assert.equal(State.Done, 0);
assert.ok(new Error().stack.includes("line.test.mts:6:"));
`);
  write("test/entry.test.ts", 'import "./line.test.mts"; import "../value.mts";');
  write("value.mts", "export const n: number = 1;");
  write("test/common.test.cts", 'const assert = require("node:assert/strict"); const n: number = 1; assert.equal(n, 1);');
  const result = run("transform");
  const output = result.stdout + result.stderr;
  assert.equal(result.status, 0, output);
  assert.match(output, /pass 3/);
  assert.doesNotMatch(output, /shared TypeScript .*common\.test\.cts/);
  assert.equal(output.match(/shared TypeScript/g)?.length ?? 0, share ? 4 : 0, output);
});

test("warm TypeScript workers reuse only unchanged inputs in the same mode", { skip: !share }, t => {
  const { write, run, root } = project(t);
  write("test/a.test.mts", 'import { n } from "../value.ts"; if (n !== 1) throw Error("wrong value");');
  write("test/b.test.ts", "export const n: number = 1;");
  write("value.ts", "export const n: number = 1;");
  const scratch = resolve(root, "scratch");
  const check = (mode, reused) => {
    const result = run(mode);
    const output = result.stdout + result.stderr;
    assert.equal(result.status, 0, output);
    assert.match(output, /pass 2/);
    assert.equal(output.match(/reused TypeScript/g)?.length ?? 0, reused, output);
    assert.equal(output.match(/shared TypeScript/g)?.length ?? 0, 3, output);
    // As in the CLI, only the Node cache survives into the next run.
    renameSync(resolve(scratch, "node"), resolve(root, "retained"));
    rmSync(scratch, { recursive: true });
    mkdirSync(scratch);
    renameSync(resolve(root, "retained"), resolve(scratch, "node"));
  };
  check("strip", 0);
  check("strip", 3);
  const files = readdirSync(resolve(scratch, "node")).filter(f => f.startsWith("typescript-"))
    .map(f => resolve(scratch, "node", f));
  assert.equal(files.length, 3);
  writeFileSync(files[0], readFileSync(files[1]));
  writeFileSync(files[1], "throw Error('damaged translation')");
  check("strip", 1);
  check("transform", 0);
  check("transform", 3);
  writeFileSync(resolve(root, "value.ts"), "export const n: number = 2;");
  writeFileSync(resolve(root, "test/a.test.mts"), 'import { n } from "../value.ts"; if (n !== 2) throw Error("wrong value");');
  check("transform", 1);
});
