import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";
import test from "node:test";
import { SourceMap } from "node:module";
import hooks from "../../runtime/javascript/moduleHooks.cjs";
import sourceMaps from "../../runtime/javascript/sourceMaps.cjs";

// Where the module hooks see every module of a process, a file runs without
// its source map and Supercov writes the stacks (moduleHooks.cjs).
const skip = !hooks.LOAD_HOOK;

const digits = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
function encoded(value) {
  let rest = value < 0 ? (-value << 1) | 1 : value << 1;
  let text = "";
  do {
    const digit = rest & 31;
    rest >>>= 5;
    text += digits[rest ? digit | 32 : digit];
  } while (rest);
  return text;
}
// A copy as Supercov writes one: the author's text, what Supercov adds in
// arrays, and at the end the map of each token of the author's to itself.
function copyOf(name, ...pieces) {
  const lines = [[]];
  const last = [0, 0, 0];
  let column = 0;
  let before = 0;
  const at = [0, 0];
  const segment = (...source) => {
    lines.at(-1).push([column - before, ...source].map(encoded).join(""));
    before = column;
  };
  const advance = (unit) => {
    if (unit === "\n") {
      lines.push([]);
      column = 0;
      before = 0;
    } else column += 1;
  };
  for (const piece of pieces) {
    if (Array.isArray(piece)) {
      segment();
      [...piece[0]].forEach(advance);
      continue;
    }
    let word = false;
    for (const unit of piece) {
      const inWord = /\w/.test(unit);
      if (unit !== "\n" && !(word && inWord)) {
        segment(0, at[0] - last[1], at[1] - last[2]);
        last[1] = at[0];
        last[2] = at[1];
      }
      word = inWord;
      advance(unit);
      if (unit === "\n") {
        at[0] += 1;
        at[1] = 0;
      } else at[1] += 1;
    }
  }
  const authored = pieces.filter((piece) => !Array.isArray(piece)).join("");
  const map = { version: 3, sources: [name], sourcesContent: [authored], names: [], mappings: lines.map((line) => line.join(",")).join(";") };
  return { authored, text: `${pieces.flat().join("")}\n//# sourceMappingURL=data:application/json;base64,${Buffer.from(JSON.stringify(map)).toString("base64")}\n` };
}

// A measured file is known by the runtime function its copy names.
const HEAD = ["const __scR = 'mcdcBegin';\n"];
const PROBE = ["void __scR;"];
// The author's files are in one directory and their copies in another, as in a
// run. A copy's map names the author's file, to tell the two apart, unless
// `named` says otherwise.
function project(t, files, named = resolve) {
  const directory = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-source-maps-")));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const root = resolve(directory, "copy");
  const author = resolve(directory, "author");
  const preload = resolve(root, ".supercov/node_modules");
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), preload, { recursive: true });
  const sizes = {};
  for (const [file, pieces] of Object.entries({ "package.json": '{ "type": "module" }\n', ...files })) {
    const { authored, text } = Array.isArray(pieces) ? copyOf(named(author, file), ...pieces) : { authored: pieces, text: pieces };
    if (Array.isArray(pieces)) sizes[file] = [text.lastIndexOf("\n//# "), text.length];
    for (const [directory, written] of [[root, text], [author, authored]]) {
      mkdirSync(dirname(resolve(directory, file)), { recursive: true });
      writeFileSync(resolve(directory, file), written);
    }
  }
  const rewritten = Object.keys(sizes).sort();
  writeFileSync(resolve(preload, "authored-sources.json"), JSON.stringify(rewritten));
  writeFileSync(resolve(preload, "authored-sizes.json"), JSON.stringify(rewritten.flatMap((file) => sizes[file])));
  // What a program of the project prints: a path of the author's from `/`,
  // and one of the copy from `/copy/`, written alike on every system.
  const paths = [author, directory].map((path) => new RegExp(`${path.split(sep).map((part) => part.replace(/[.+]/g, "\\$&")).join("[\\\\/]+")}([^\\s:'")]*)`, "g"));
  const own = (text) => paths.reduce(
    (text, path) => text.replace(path, (_, rest) => rest.replace(/\\+/g, "/")),
    text.replaceAll("\r\n", "\n").replaceAll(pathToFileURL(author).href, "file:").replaceAll(pathToFileURL(directory).href, "file:"),
  );
  const start = (cwd, args, input, env) => {
    const { status, stdout, stderr } = spawnSync(process.execPath, args, {
      cwd,
      encoding: "utf8",
      input,
      timeout: 30000,
      env: {
        ...process.env,
        NODE_OPTIONS: undefined,
        NODE_TEST_CONTEXT: undefined,
        NODE_COMPILE_CACHE: undefined,
        NODE_V8_COVERAGE: undefined,
        ...env,
      },
    });
    return { status, out: own(stdout), error: own(stderr) };
  };
  const run = (args, { env = {}, input } = {}) => start(root, args, input, {
    NODE_OPTIONS: `--enable-source-maps --import=${pathToFileURL(resolve(preload, "register.mjs"))} --require=${JSON.stringify(resolve(preload, "v8CoverageHook.cjs"))}`,
    SUPERCOV_PROJECT_ROOT: root,
    ...env,
  });
  // The same of the author's own files, without Supercov.
  const plain = (args) => start(author, args);
  return { directory, plain, run };
}
// What this process holds, of a program's text put before its exit.
const STATE = `
process.on("exit", () => {
  const { maps } = process[Object.getOwnPropertySymbols(process).find((symbol) => /^Symbol\\(supercov file:/.test(String(symbol)))];
  const files = [...maps.held].map(([name, file]) => [name.replace(/^.*[\\\\/]/, ""), Boolean(file.given)]);
  console.log(JSON.stringify({ ours: maps.stack !== undefined, holding: maps.holding, needed: Boolean(maps.needed), others: Boolean(maps.others), files: Object.fromEntries(files) }));
});`;
const stateOf = (result) => {
  assert.equal(result.status, 0, result.error);
  return JSON.parse(result.out.trim().split("\n").at(-1));
};
const LIB = [HEAD, "export function fail(x) {\n  ", PROBE, "if (x) throw new Error('failed ' + x);\n  return x;\n}\nexport const outer = (x) => ", ["(void __scR, "], "[x].map(fail)", [")"], ";\n"];
const SHELF = [HEAD, "exports.fail = (x) => { ", PROBE, "throw new TypeError(`shelf ${x}`); };\n"];
const frames = (stack) => stack.split("\n").filter((line) => /^\s+at .*(?:lib\.js|shelf\.cjs|main\.c?js)/.test(line)).map((line) => line.trim());

test("a stack is as V8 writes it for the author's file, and no map is read for it", { skip }, t => {
  const { run } = project(t, {
    "src/lib.js": LIB,
    "src/shelf.cjs": SHELF,
    "main.js": `import { outer } from "./src/lib.js"; import shelf from "./src/shelf.cjs";${STATE}
for (const call of [() => outer("a"), () => shelf.fail(1), () => eval("outer('b')"), () => new Function("f", "f('c')")(outer)])
  try { call(); } catch (error) { console.log(error.stack); }
console.log("maps", process.sourceMapsEnabled);
`,
  });
  const result = run(["main.js"]);
  const lines = frames(result.out);
  assert.deepEqual(lines.slice(0, 2), ["at fail (file:/src/lib.js:2:16)", "at outer (file:/src/lib.js:5:33)"]);
  assert.ok(lines.includes("at exports.fail (/src/shelf.cjs:1:31)") || lines.includes("at module.exports.fail (/src/shelf.cjs:1:31)"), lines.join("\n"));
  assert.ok(lines.some((line) => /^at eval \(eval at <anonymous> \(file:\/copy\/main\.js:\d+:\d+\), <anonymous>:1:1\)$/.test(line)), lines.join("\n"));
  assert.match(result.out, /^maps false$/m);
  assert.deepEqual(stateOf(result), { ours: true, holding: true, needed: false, others: false, files: { "lib.js": false, "shelf.cjs": false } });
});

test("a map that is read line by line says what Node's own says", () => {
  // The same each time: maps of a few lines, with lines that have no place,
  // code of nobody's, names, more than one source, and columns far apart.
  let seed = 7;
  const random = (limit) => (seed = (seed * 48271) % 2147483647) % limit;
  for (let round = 0; round < 300; round += 1) {
    const lines = [];
    const last = [0, 0, 0, 0];
    for (let line = random(6); line >= 0; line -= 1) {
      const places = [];
      for (let place = random(5); place > 0; place -= 1) {
        const moved = random(4) === 0 ? random(5000) : random(6);
        const kind = random(4);
        if (kind === 0) {
          places.push(encoded(moved));
          continue;
        }
        const next = [random(3), random(40), random(200), random(4)];
        const fields = kind === 1 ? 4 : 3;
        places.push([moved, ...next.slice(0, fields).map((value, field) => value - last[field])].map(encoded).join(""));
        next.slice(0, fields).forEach((value, field) => { last[field] = value; });
      }
      lines.push(places.join(","));
    }
    const map = { version: 3, sources: ["a.js", "b.js", "c.js"], names: ["d", "e", "f", "g"], mappings: lines.join(";") };
    const node = new SourceMap(map);
    const own = new sourceMaps.LineMap(map);
    // In any order: what is asked for later can be before what was read.
    for (let ask = 0; ask < 40; ask += 1) {
      const line = random(lines.length + 2);
      const column = random(3) === 0 ? random(6000) : random(20);
      const { originalSource, originalLine, originalColumn } = node.findEntry(line, column);
      const expected = originalSource === undefined ? {} : { originalSource, originalLine, originalColumn };
      assert.deepEqual(own.findEntry(line, column), expected, `${map.mappings} at ${line}:${column}`);
    }
  }
});

test("a file's map is read where it is when something asks for it", { skip }, t => {
  const files = {
    "src/lib.js": LIB,
    "src/other.js": [HEAD, "export const other = 1;\n", PROBE],
    "main.js": `import { readFileSync, rmSync, writeFileSync } from "node:fs";
await import("./change.js");
const lib = await import("./src/lib.js");
const { change } = await import("./change.js");
change?.({ readFileSync, rmSync, writeFileSync });
try { lib.outer("a"); } catch (error) { console.log(error.stack.split("\\n").slice(0, 2).join("\\n")); }
console.log(Object.keys(lib).join(), (await import("./src/other.js")).other);
`,
  };
  const read = `import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
const file = new URL("./src/lib.js", import.meta.url);
const text = readFileSync(file, "utf8");
const at = text.lastIndexOf(",") + 1;
`;
  const changed = 'const map = Buffer.from(text.slice(at), "base64").toString().replace(/lib\\.js/, "bil.js");\n';
  const cases = [
    ["", /^Error: failed a\n {4}at fail \(file:\/src\/lib\.js:2:16\)\nfail,outer 1$/],
    // Another map of the same length, once the file is loaded.
    [`${read}${changed}export const change = () => writeFileSync(file, text.slice(0, at) + Buffer.from(map).toString("base64") + "\\n");`, /at fail \(file:\/src\/bil\.js:2:16\)\n/],
    // No map, once it is: the copy's own place.
    [`${read}export const change = ({ rmSync }) => rmSync(file);`, /at fail \(file:\/copy\/src\/lib\.js:3:\d+\)\nfail,outer 1$/],
    [`${read}export const change = () => writeFileSync(file, "x".repeat(text.length));`, /at fail \(file:\/copy\/src\/lib\.js:3:\d+\)\n/],
    // What a file has by the time it is loaded is what runs.
    [`${read}appendFileSync(file, "export const more = 1;\\n");`, /at fail \((?:file:)?\/src\/lib\.js:2:16\)\nfail,more,outer 1$/],
    [`${read}writeFileSync(file, "export const outer = () => { throw new Error('new'); };".padEnd(text.length));`, /^Error: new\n {4}at .*outer \(file:\/copy\/src\/lib\.js:1:\d+\)\nouter 1$/],
    [`${read}writeFileSync(file, text.replace("failed", "FAILED"));`, /^Error: FAILED a\n {4}at fail \(file:\/src\/lib\.js:2:16\)\n/],
  ];
  for (const [body, printed] of cases) {
    const { status, out, error } = project(t, { ...files, "change.js": body }).run(["main.js"]);
    assert.equal(status, 0, error);
    assert.match(out.trim(), printed, body);
  }
  // Node refuses an attribute an ES module cannot have, whichever file it is.
  const { run } = project(t, { ...files, "main.js": 'import("./src/lib.js", { with: { type: "json" } }).catch((error) => console.log(error.code));\n' });
  assert.equal(run(["main.js"]).out, "ERR_IMPORT_ATTRIBUTE_TYPE_INCOMPATIBLE\n");
});

test("a map is given to whoever asks Node for one", { skip }, t => {
  const files = { "src/lib.js": LIB, "src/shelf.cjs": SHELF };
  const program = (body) => `import { outer } from "./src/lib.js"; import shelf from "./src/shelf.cjs"; import Module, { createRequire } from "node:module";${STATE}
const require = createRequire(import.meta.url);
const stack = () => { try { outer("a"); } catch (error) { return error.stack; } };
${body}
`;
  const held = { ours: true, holding: true, needed: false, others: false, files: { "lib.js": false, "shelf.cjs": false } };
  const given = { "lib.js": true, "shelf.cjs": true };
  const cases = {
    // Asked for one by one, or for all the frames of a stack.
    "const map = Module.findSourceMap(new URL('./src/lib.js', import.meta.url).href); console.log(map.findEntry(1, 0).originalLine, map.payload.sources[0]);": [{ files: { "lib.js": true, "shelf.cjs": false } }, /^0 .*lib\.js$/m],
    "console.log(Module.findSourceMap('/nowhere.js'));": [{}, /^undefined$/m],
    "const { getCallSites } = require('node:util'); outer.call(null, 0); console.log(JSON.stringify(getCallSites(1)));": [{ files: given }, /main\.js/],
    // A program switches them on, and off again.
    "process.setSourceMapsEnabled(true); console.log(process.sourceMapsEnabled, stack());": [{ holding: false, files: given }, /^true Error: failed a\n\s+at fail \(.*lib\.js:2:16\)$/m],
    "process.setSourceMapsEnabled(true); process.setSourceMapsEnabled(false); console.log(process.sourceMapsEnabled, stack());": [{ files: given }, /^false Error: failed a\n\s+at fail \(file:\/src\/lib\.js:2:16\)$/m],
    "Module.setSourceMapsSupport(true, { nodeModules: true }); console.log(Module.getSourceMapsSupport().nodeModules);": [{ holding: false, files: given }, /^true$/m],
    "Module.setSourceMapsSupport(false); console.log(process.sourceMapsEnabled);": [{}, /^false$/m],
    // Its own way to write a stack sees the frames that ran, as it always
    // did; without one, Node writes stacks by the maps it has.
    "const { prepareStackTrace } = Error; Error.prepareStackTrace = (_, sites) => sites[0].getFunctionName(); console.log(stack()); Error.prepareStackTrace = prepareStackTrace; console.log(stack());": [{}, /^fail\nError: failed a\n\s+at fail \(file:\/src\/lib\.js:2:16\)$/m],
    "Error.prepareStackTrace = undefined; console.log(stack());": [{ holding: false, needed: true, files: given }, /at fail \(.*lib\.js:2:16\)$/m],
    "class Mine extends Error {} Mine.prepareStackTrace = 1; console.log(Object.keys(Mine), typeof Error.prepareStackTrace);": [{}, /^\[ 'prepareStackTrace' \] function$/m],
    "delete Error.prepareStackTrace; console.log(typeof Error.prepareStackTrace);": [{}, /^undefined$/m],
    // An error that leaves a script has its line before its stack.
    "const vm = require('node:vm'); globalThis.outer = outer; console.log(vm.compileFunction('return 1')()); try { vm.runInThisContext('outer(1)'); } catch (error) { console.log(error.stack); }": [{ holding: false, needed: true, files: given }, /lib\.js:2\n  if \(x\) throw new Error\('failed ' \+ x\);\n\s+\^/],
    "const { Script } = require('node:vm'); const mine = () => 'mine'; Script.prototype.runInThisContext = mine; class Other extends Script {} Other.prototype.runInContext = mine; const { get } = Object.getOwnPropertyDescriptor(Script.prototype, 'runInNewContext'); console.log(new Other('1').runInContext(), new Script('1').runInThisContext(), typeof get);": [{}, /^mine mine function$/m],
    // A debugger is told of a map as its file is compiled.
    "require('node:inspector');": [{ holding: false, needed: true, files: given }, /./],
    "require('node:repl'); process.setSourceMapsEnabled(false);": [{ holding: false, needed: true, files: given }, /./],
    "process.getBuiltinModule('node:assert');": [{ holding: false, needed: true, files: given }, /./],
    // Another tool's text, by a map of its own, is Node's to map.
    "Module.registerHooks({ resolve: (name, context, next) => next(name, context) }); outer.call(null, 0);": [{}, /./],
    "Module.registerHooks({ load: (url, context, next) => next(url, context) }); console.log(stack());": [{ holding: false, others: true, files: given }, /at fail \(.*lib\.js:2:16\)$/m],
  };
  for (const [body, [state, printed]] of Object.entries(cases)) {
    const { run } = project(t, { ...files, "main.js": program(body) });
    const result = run(["main.js"]);
    assert.deepEqual(stateOf(result), { ...held, ...state }, body);
    assert.match(result.out, printed, body);
  }
});

test("a process that something else reads the maps of holds none", { skip }, t => {
  const { run } = project(t, {
    "src/lib.js": LIB,
    "main.js": `import { outer } from "./src/lib.js";${STATE}\ntry { outer("a"); } catch (error) { console.log(error.stack); }\n`,
    "asks.cjs": "process.setSourceMapsEnabled(true);\n",
    "setup.cjs": "globalThis.set = true;\n",
  });
  const ours = (args, options) => {
    const result = run(args, options);
    assert.match(result.out, /at fail \(.*lib\.js:2:16\)$/m, args.join(" "));
    return stateOf(result).ours;
  };
  assert.equal(ours(["main.js"]), true);
  assert.equal(ours(["--require=./setup.cjs", "main.js"]), true);
  // What Node's test runner gives every process it starts.
  assert.equal(ours(["--inspect-port=0", "main.js"]), true);
  assert.equal(ours(["--require=./asks.cjs", "main.js"]), false);
  assert.equal(ours(["--enable-source-maps", "main.js"]), false);
  assert.equal(ours(["--inspect=0", "main.js"]), false);
  assert.equal(ours(["main.js"], { env: { NODE_V8_COVERAGE: ".supercov/v8" } }), false);
  assert.equal(ours(["main.js"], { env: { VSCODE_INSPECTOR_OPTIONS: "{}" } }), false);
  // Code given in place of a file: an error leaves it as it leaves a script.
  assert.equal(ours(["--input-type=module", "--eval", "await import('./main.js');"]), false);
  assert.equal(ours(["-"], { input: "import('./main.js');\n" }), false);
});

test("a fatal error and a missing export are reported on the author's line", { skip }, t => {
  const { run } = project(t, {
    "src/lib.js": LIB,
    "throws.js": 'import { outer } from "./src/lib.js";\nouter("a");\n',
    "missing.js": [HEAD, "const a = 1; ", PROBE, "\n\timport { gone } from './src/lib.js';\nconsole.log(a, gone);\n"],
    "catches.js": 'try { await import("./missing.js"); } catch (error) { console.log(error.stack); }\n',
    "package.js": 'try { await import("./node_modules/other/index.js"); } catch (error) { console.log(error.stack); }\n',
    "node_modules/other/index.js": 'import { gone } from "../../src/lib.js";\n',
    "node_modules/other/package.json": '{ "type": "module" }\n',
  });
  const thrown = run(["throws.js"]);
  assert.equal(thrown.status, 1);
  assert.match(thrown.error, /lib\.js:2\n  if \(x\) throw new Error\('failed ' \+ x\);\n\s+\^\n/);
  assert.match(thrown.error, /^\s+at fail \(file:\/src\/lib\.js:2:16\)$/m);
  const expected = /^file:\/missing\.js:2\n\timport \{ gone \} from '\.\/src\/lib\.js';\n\t {9}\^\^\^\^\nSyntaxError: The requested module '\.\/src\/lib\.js' does not provide an export named 'gone'$/m;
  assert.match(run(["missing.js"]).error, expected);
  assert.match(run(["catches.js"]).out, expected);
  assert.match(run(["package.js"]).out, /^file:\/copy\/node_modules\/other\/index\.js:1\nimport \{ gone \} from "\.\.\/\.\.\/src\/lib\.js";\n {9}\^\^\^\^\nSyntaxError: /m);
});

// Node notes the line as such a module fails, before anyone can have it read
// a map, and marks no place past a line's thousandth column.
test("a required ES module that fails is reported as without Supercov, as far along its line as that is", { skip }, t => {
  const far = [" ".repeat(1100)];
  const { plain, run } = project(t, {
    "src/fails.js": [HEAD, "export const a = 1;\n\tif (a) ", PROBE, "throw new (class NoneError extends Error { of = 'us'; })('at once');\n"],
    "src/fails-far.js": [HEAD, far, "const fail = () => { ", PROBE, "throw new RangeError('at once'); }; fail();\n"],
    "src/named.js": [HEAD, "import { a, gone as b } from './has.js'; export { a, b };\n"],
    "src/named-far.js": [HEAD, far, "import { a, gone as b } from './has.js'; export { a, b };\n"],
    "src/quoted-far.js": [HEAD, far, "import { 'not it' as b } from './has.js'; export { b };\n"],
    "src/default-far.js": [HEAD, far, "import whole, { a } from './has.js'; export { a, whole };\n"],
    "src/again-far.js": [HEAD, far, "export { a, gone as b } from './has.js';\n"],
    "src/has.js": "export const a = 1;\n",
    "main.cjs": "require(process.argv[2]);\n",
    "handles.cjs": 'process.on("uncaughtException", ({ stack }) => console.log(stack));\nrequire(process.argv[2]);\n',
  });
  // To the first of Node's own frames, which are not the same.
  const above = (text) => text.split(/\n    at (?=.*\bnode:)/)[0];
  for (const [name, says] of Object.entries({
    fails: "NoneError: at once\n    at file:/src/fails.js:2:15",
    "fails-far": "RangeError: at once\n    at fail (file:/src/fails-far.js:1:28)\n",
    named: "SyntaxError: The requested module './has.js' does not provide an export named 'gone'",
    "named-far": "SyntaxError: The requested module './has.js' does not provide an export named 'gone'",
    "quoted-far": "SyntaxError: The requested module './has.js' does not provide an export named 'not it'",
    "default-far": "SyntaxError: The requested module './has.js' does not provide an export named 'default'",
    "again-far": "SyntaxError: The requested module './has.js' does not provide an export named 'gone'",
  })) {
    const args = ["main.cjs", `./src/${name}.js`];
    const [without, measured] = [plain(args), run(args)];
    assert.match(without.error, new RegExp(`^file:/src/${name}\\.js:\\d\\n.+\\n\\s+\\^+\\n`));
    assert.ok(without.error.includes(`^\n\n${says}`) || without.error.includes(`^\n${says}`), without.error);
    assert.equal(above(measured.error), above(without.error));
    assert.equal(measured.status, 1);
    // A program that has the error itself is told of no line.
    args[0] = "handles.cjs";
    assert.equal(above(run(args).out), above(plain(args).out));
  }
  assert.match(run(["main.cjs", "./src/fails.js"]).error, /\n    at .* \{\n  of: 'us'\n\}\n/);
});

test("Node finds out what kind of module a file is by the text that runs", { skip: skip || process.platform === "win32" }, t => {
  const { directory, plain, run } = project(t, {
    "package.json": '{ "name": "untyped" }\n',
    "src/shelf.js": SHELF,
    "main.js": [HEAD, "const shelf = require('./src/shelf.js');\n", PROBE, "try { shelf.fail(1); } catch (error) { console.log(error.stack.split('\\n').slice(0, 3).join('\\n')); }\n"],
    "both.mjs": "import shelf from './src/shelf.js'; import main from './main.js'; console.log(typeof shelf.fail, typeof main);",
    "module.js": [HEAD, "import { fail } from './src/shelf.js';\n", PROBE, "try { fail(2); } catch (error) { console.log(error.stack.split('\\n').slice(0, 3).join('\\n')); }\n"],
  });
  // Node keeps one entry a file in its compile cache, for one text of it.
  const cache = resolve(directory, "cache");
  const entries = () => readdirSync(cache, { recursive: true })
    .map((name) => [name, statSync(resolve(cache, name))])
    .filter(([, stat]) => stat.isFile())
    .map(([name, { ino, mtimeMs }]) => `${name} ${ino} ${mtimeMs}`)
    .sort();
  for (const args of [["main.js"], ["both.mjs"], ["module.js"]]) {
    const expected = plain(args);
    const env = { SUPERCOV_COMPILE_CACHE: cache };
    assert.equal(run(args, { env }).out, expected.out);
    const written = entries();
    assert.equal(run(args, { env }).out, expected.out);
    assert.deepEqual(entries(), written, args[0]);
  }
});

test("another's hooks see each file as often as without Supercov, and as it is", { skip }, t => {
  const { plain, run } = project(t, {
    "package.json": '{ "name": "untyped" }\n',
    "src/shelf.js": SHELF,
    "main.mjs": "import shelf from './src/shelf.js'; try { shelf.fail('here'); } catch (error) { console.log(error.stack.split('\\n').slice(0, 2).join('\\n')); }",
    // One that reads the file itself, and says whether its last line is there.
    "hooks.cjs": `const { registerHooks } = require("node:module");
const { basename } = require("node:path");
registerHooks({
  resolve(specifier, context, next) {
    if (/shelf|main/.test(specifier)) console.log("resolve", basename(specifier));
    return next(specifier, context);
  },
  load(url, context, next) {
    const result = next(url, context);
    if (!/shelf|main/.test(url)) return result;
    console.log("load", basename(url), result.format);
    const text = Buffer.from(result.source).toString();
    globalThis.whole = !text.includes("mcdcBegin") || text.includes("sourceMappingURL=data:");
    return { ...result, source: text.replace("shelf \${", "SHELF \${") };
  },
});
process.on("exit", () => console.log(globalThis.whole));`,
  });
  // Before Supercov's own hooks, and after them.
  for (const args of [["--require", "./hooks.cjs", "main.mjs"], ["--import", "./hooks.cjs", "main.mjs"]]) {
    const expected = plain(args);
    assert.match(expected.out, /TypeError: SHELF here\n {4}at exports\.fail \(\/src\/shelf\.js:1:31\)/);
    // With hooks after them, Node maps the stacks, and writes the type too.
    assert.equal(run(args).out.replace("at Object.exports", "at exports"), expected.out, args[0]);
  }
});

test("another tool's text is mapped by Node, with the files held before it", { skip }, t => {
  // A `require` hook that prepends a line, its map to the file it read.
  const compiles = (keep) => `
    const Module = require("node:module");
    const native = Module._extensions[".cjs"] ?? Module._extensions[".js"];
    Module._extensions[".cjs"] = (module, filename) => {
      if (!filename.endsWith("tool.cjs")) return native(module, filename);
      const mappings = Buffer.from(JSON.stringify({ version: 3, sources: [filename], names: [], mappings: ";AAAA;AACA" })).toString("base64");
      module._compile("/* the tool's */\\n" + require("node:fs").readFileSync(filename, "utf8")${keep ? ' + "\\n//# sourceMappingURL=data:application/json;base64," + mappings + "\\n"' : ""}, filename);
    };
  `;
  const main = `import { outer } from "./src/lib.js"; import { createRequire } from "node:module";${STATE}
const require = createRequire(import.meta.url);
require("./hook.cjs");
try { require("./tool.cjs"); } catch (error) { console.log(error.stack); }
try { outer("a"); } catch (error) { console.log(error.stack); }
`;
  const files = { "src/lib.js": LIB, "main.js": main, "tool.cjs": "exports.a = 1;\nthrow new Error('tool');\n" };
  const mapped = project(t, { ...files, "hook.cjs": compiles(true) }).run(["main.js"]);
  assert.match(mapped.out, /^Error: tool\n\s+at .*tool\.cjs:2:\d+\)?$/m);
  assert.match(mapped.out, /at fail \(.*lib\.js:2:16\)$/m);
  assert.deepEqual(stateOf(mapped), { ours: true, holding: false, needed: false, others: true, files: { "lib.js": true } });
  // Text without a map has none to read.
  const unmapped = project(t, { ...files, "hook.cjs": compiles(false) }).run(["main.js"]);
  assert.match(unmapped.out, /^Error: tool\n\s+at .*tool\.cjs:3:\d+\)?$/m);
  assert.equal(stateOf(unmapped).holding, true);
});

test("a failed assertion says its call, and only Node's own needs a map read for that", { skip }, t => {
  const inside = ["value > 2", ["|| void __scR"], " && value < 9"];
  const { run } = project(t, {
    "src/checks.js": [HEAD, "import assert from 'node:assert';\nexport function check(value) {\n  ", PROBE, "assert(", ...inside, ");\n}\n"],
    "src/checks.cjs": [HEAD, "const assert = require('node:assert');\nexports.check = (value) => { ", PROBE, "assert.ok(", ...inside, "); };\n"],
    "src/context.js": [HEAD, "export const check = (t, value) => { ", PROBE, "t.assert.ok(", ...inside, "); };\n"],
    "src/lib.js": LIB,
    "imports.js": `import { check } from "./src/checks.js";${STATE}\ntry { check(1); } catch (error) { console.log(error.message); }\n`,
    "requires.js": `import checks from "./src/checks.cjs";${STATE}\ntry { checks.check(1); } catch (error) { console.log(error.message); }\n`,
    "asserts.js": `import assert from "node:assert"; import { outer } from "./src/lib.js";${STATE}\nouter.call(null, 0);\ntry { assert(1 > 2); } catch (error) { console.log(error.message); }\n`,
    "../runner.cjs": `require("./copy/state.cjs");\ntry { require("./copy/src/checks.cjs").check(1); } catch (error) { console.log(error.message); }\n`,
    "state.cjs": STATE,
    "context.test.js": `import test from "node:test"; import { check } from "./src/context.js";${STATE}\ntest("context", (t) => { try { check(t, 1); } catch (error) { console.log(error.message); } });\n`,
  });
  const says = (text, args, options) => {
    const result = run(args, options);
    assert.ok(result.out.includes(`The expression evaluated to a falsy value:\n\n  ${text}\n`), `${args}\n${result.out}${result.error}`);
    return stateOf(result);
  };
  const held = { ours: true, holding: true, needed: false, others: false };
  const read = { ours: true, holding: false, needed: true, others: false };
  // A file of tests has Supercov's adapter for `assert`, which finds the call.
  const env = { SUPERCOV_CJS_INTERCEPT: "1" };
  assert.deepEqual(says("assert(value > 2 && value < 9)", ["imports.js"], { env }), { ...held, files: { "checks.js": false } });
  assert.deepEqual(says("assert.ok(value > 2 && value < 9)", ["requires.js"], { env }), { ...held, files: { "checks.cjs": false } });
  // So has a runner that starts itself from where its package really is, as Mocha does.
  assert.deepEqual(says("assert.ok(value > 2 && value < 9)", ["../runner.cjs"], { env }), { ...held, files: { "checks.cjs": false } });
  // Any other program has Node's own.
  assert.deepEqual(says("assert.ok(value > 2 && value < 9)", ["requires.js"]), { ...read, files: { "checks.cjs": true } });
  assert.deepEqual(says("t.assert.ok(value > 2 && value < 9)", ["context.test.js"], { env }), { ...held, files: { "context.js": false } });
  // Where no measured file asserts, the text is as the file has it.
  assert.deepEqual(says("assert(1 > 2)", ["asserts.js"]), { ...held, files: { "lib.js": false } });
});

test("context ok counts once and reports the author's expression on failure", { skip }, t => {
  const { run, plain } = project(t, {
    "src/context.js": [HEAD, "export function exercise(t) {\n",
      "  t.plan(6);\n",
      "  const { ok } = t.assert;\n",
      "  ok(true);\n",
      "  const mine = Object.freeze(new Error('mine'));\n",
      "  const report = (fn) => { try { fn(); } catch (e) {\n",
      "    console.log('failure', JSON.stringify([e === mine, e.message, e.generatedMessage, e.code, e.actual, e.expected, e.operator]));\n",
      "    if (e !== mine) console.log('place', e.stack.split('\\n').find(line => line.includes('context.js:'))?.trim());\n",
      "  } };\n",
      "  report(() => { ", PROBE, "t.assert.ok(1 > 2", [" && void __scR"], "); });\n",
      "  report(() => { ", PROBE, "ok(false); });\n",
      "  report(() => { ", PROBE, "ok(0, 'custom'); });\n",
      "  report(() => { ", PROBE, "ok(); });\n",
      "  report(() => { ", PROBE, "ok(null, mine); });\n",
      "}\n"],
    "context.test.js": 'import test from "node:test"; import { exercise } from "./src/context.js"; test("plan", exercise);\n',
  });
  const lines = result => {
    assert.equal(result.status, 0, result.out + result.error);
    return result.out.split("\n").filter(line => /^(place|failure) /.test(line));
  };
  const expected = lines(plain(["context.test.js"]));
  assert.equal(expected.filter(line => line.startsWith("failure ")).length, 5);
  assert.deepEqual(lines(run(["context.test.js"], { env: { SUPERCOV_CJS_INTERCEPT: "1" } })), expected);
});

test("a failed assertion in a project's file says what Node says without Supercov", t => {
  const { run } = project(t, {
    "asserts.mjs": `import assert from "node:assert";
const say = (name, call) => { try { call(); console.log(name, "passed"); } catch (error) { console.log(name, JSON.stringify([error.message, error.generatedMessage, error.code, error.operator, error.actual, error.expected])); } };
say("call", () => assert(1 > 2));
say("member", () => { assert.ok(true); assert.ok(0); });
say("lines", () => assert.ok(
  [1]
    .includes(2)));
say("none", () => assert.ok());
say("null", () => assert.ok(0, null));
say("words", () => assert.ok(0, "mine"));
say("error", () => assert.ok(0, new RangeError("mine")));
say("passes", () => assert.ok(1, undefined));
say("evaluated", () => eval("assert.ok('')"));
say("instance", () => { if (assert.Assert) new assert.Assert().ok(null); else assert.ok(null); });
`,
  });
  const result = run(["asserts.mjs"], { env: { SUPERCOV_CJS_INTERCEPT: "1" } });
  assert.equal(result.status, 0, result.error);
  const said = Object.fromEntries(result.out.trim().split("\n").map((line) => [line.slice(0, line.indexOf(" ")), line.slice(line.indexOf(" ") + 1)]));
  const falsy = (text, actual) => JSON.stringify([`The expression evaluated to a falsy value:\n\n  ${text}\n`, true, "ERR_ASSERTION", "==", actual, true]);
  assert.equal(said.call, falsy("assert(1 > 2)", false));
  assert.equal(said.member, falsy("assert.ok(0)", 0));
  assert.match(said.lines, /assert\.ok\(/);
  assert.match(said.none, /No value argument passed to `assert\.ok\(\)`/);
  assert.equal(said.null, falsy("assert.ok(0, null)", 0));
  assert.equal(said.words, JSON.stringify(["mine", false, "ERR_ASSERTION", "==", 0, true]));
  assert.match(said.error, /^\["mine",null/);
  assert.equal(said.passes, "passed");
  // Where the call's text is nowhere to read, as Node says without it.
  assert.equal(said.evaluated, JSON.stringify(["'' == true", true, "ERR_ASSERTION", "==", "", true]));
  assert.match(said.instance, /The expression evaluated to a falsy value/);
});

test("tests on one line are told apart by where each is", { skip }, t => {
  const { run } = project(t, {
    "test/several.test.js": 'import { test } from "node:test";\nconst no = () => { throw new Error("no"); };\ntest("one", no); test("two", no); /* ) */ test("three", no);\n',
    "test/measured.test.js": [HEAD, 'import { test } from "node:test";\nconst no = () => { throw new Error("no"); };\n', PROBE, 'test("four", no); ', PROBE, 'test("five", no);\n'],
  });
  const env = { SUPERCOV_CJS_INTERCEPT: "1" };
  const places = (file) => [...run(["--test", "--test-reporter=spec", file], { env }).out.matchAll(/^test at (.*)$/gm)].map(([, place]) => place.replaceAll("\\", "/"));
  assert.deepEqual(places("test/several.test.js"), ["test/several.test.js:3:1", "test/several.test.js:3:18", "test/several.test.js:3:43"]);
  assert.deepEqual(places("test/measured.test.js"), ["../author/test/measured.test.js:3:1", "../author/test/measured.test.js:3:19"]);
});

// The registrations of a file that has several are compiled together, from
// what its text says of where they may be.
test("each of a file's tests is reported where it is without Supercov", { skip }, t => {
  const added = ["void globalThis.__scR;"];
  const { directory, plain, run } = project(t, {
    "test/many.test.js": [`import { describe, it, test } from "node:test";
const no = () => { throw new Error("no"); };
const check = test;
describe("suite", () => {
\tit("one", no); it("two", no);
  /* é */ it("three", no);
  test.skip("not run", no);
  `, added, `describe("inner", () => {
    for (const row of ["four", "five"])
      it(row,
        no);
    check("six", no);
  });
});
if (/test(e|d)/.test("tested")) test(\`seven
\`, no); `, added, `test("eight", no);
test.todo("nine", no);
test("ten", no);
`],
  }, (_, file) => basename(file));
  writeFileSync(resolve(directory, "compiled.cjs"), `const vm = require("node:vm");
const { compileFunction } = vm;
let compiled = 0;
vm.compileFunction = (...parameters) => { compiled += parameters[0].includes("original("); return compileFunction(...parameters); };
process.on("exit", () => { if (process.env.NODE_TEST_CONTEXT) process.stderr.write(\`compiled \${compiled}\\n\`); });
`);
  const args = ["--test", "--test-reporter=spec", "test/many.test.js"];
  const places = ({ out }) => [...out.matchAll(/^test at .*many\.test\.js:(\d+:\d+)$/gm)].map(([, place]) => place);
  const measured = run([`--require=${resolve(directory, "compiled.cjs")}`, ...args], { env: { SUPERCOV_CJS_INTERCEPT: "1" } });
  assert.deepEqual(places(measured), places(plain(args)));
  assert.equal(places(measured).length, 10, measured.out);
  // The suite and "one" alone, before it is known that there are more, then
  // all together but these: "two" and "seven" come second on their lines, what
  // Supercov wrote moved "inner" and "eight", and "six" has another name.
  assert.match(measured.out + measured.error, /compiled 8\b/);
});

// Told the line the tool's map gives, Node took that through the map again:
// every test of a file run through tsx was reported at one line of it.
test("a test of a file that a tool compiled is reported at its own line", t => {
  const { run } = project(t, {
    "package.json": "{}\n",
    // It puts two lines above the file's, and every line's map is its own.
    "tool.cjs": `const Module = require("node:module");
const native = Module._extensions[".js"];
Module._extensions[".js"] = (module, filename) => {
  if (!filename.endsWith(".test.js")) return native(module, filename);
  const text = require("node:fs").readFileSync(filename, "utf8");
  const mappings = ";;AAAA" + ";AACA".repeat(text.split("\\n").length - 1);
  const map = Buffer.from(JSON.stringify({ version: 3, sources: [filename], names: [], mappings })).toString("base64");
  module._compile("/* the tool's */\\n\\n" + text + "//# sourceMappingURL=data:application/json;base64," + map + "\\n", filename);
};
`,
    "several.test.js": 'const { describe, test } = require("node:test");\nconst no = () => { throw new Error("no"); };\ntest("one", no);\ntest("two", no);\ndescribe("suite", () => {\n  test("three", no);\n});\n',
  });
  const result = run(["--require=./tool.cjs", "--test", "--test-reporter=tap", "several.test.js"], { env: { SUPERCOV_CJS_INTERCEPT: "1" } });
  assert.deepEqual([...result.out.matchAll(/location: '\/copy\/several\.test\.js:(\d+):1'/g)].map(([, line]) => Number(line)), [3, 4, 6, 5], result.out);
});
