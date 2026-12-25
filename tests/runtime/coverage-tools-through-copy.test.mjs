import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import vm from "node:vm";
import { istanbulAsAuthor, layoutOfCode, vitestV8ThroughCopy } from "../../runtime/javascript/v8Coverage.cjs";

const require = createRequire(import.meta.url);
const babel = require("@babel/core");
const istanbul = require("babel-plugin-istanbul");

// A copy from its pieces in order: the author's text (`["a", text]`),
// Supercov's (`["s", text]`), Supercov's in place of the author's (`["r",
// text, replaced]`), with its layout where the frontend keeps it.
function copyOf(pieces) {
  let source = "";
  let code = "";
  const authored = [];
  const replaced = [];
  for (const [kind, text, instead = ""] of pieces) {
    if (kind === "a") authored.push(code.length, text.length, source.length);
    if (kind === "r") replaced.push(code.length, text.length, source.length, instead.length);
    if (kind !== "s") source += kind === "a" ? text : instead;
    code += text;
  }
  const map = { version: 3, sources: ["f.js"], sourcesContent: [source], names: [], mappings: "" };
  const text = `${code}\n//# sourceMappingURL=data:application/json;base64,${Buffer.from(JSON.stringify(map)).toString("base64")}\n`;
  return { source, code, text, layout: { x_supercovAuthored: authored, x_supercovReplaced: replaced, x_supercovContinued: [] } };
}

function withLayout(copy, run) {
  const root = mkdtempSync(join(tmpdir(), "supercov-tools-copy-"));
  try {
    const path = join(root, "copy.js");
    writeFileSync(path, copy.text);
    mkdirSync(join(root, ".supercov/node_modules/.layout"), { recursive: true });
    writeFileSync(join(root, ".supercov/node_modules/.layout/copy.js.json"), JSON.stringify(copy.layout));
    return run(path, layoutOfCode(path, copy.text));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

// What Istanbul instruments of `code`, as babel-jest has it instrument a file.
const instrumented = (code, filename) =>
  babel.transformSync(code, {
    filename,
    babelrc: false,
    configFile: false,
    compact: false,
    auxiliaryCommentBefore: " istanbul ignore next ",
    plugins: [[istanbul, { cwd: realpathSync(dirname(filename)), exclude: [], extension: false, useInlineSourceMap: false }]],
  }).code;

// The coverage an instrumented file keeps once `drive` ran its exports.
function covered(code, drive) {
  const context = { module: { exports: {} }, __coverage__: undefined };
  context.globalThis = context;
  vm.runInNewContext(`var __supercovS = [], __supercovC = { e: 1 }, __supercovH = () => {};\n${code}`, context);
  drive(context.module.exports);
  const [file] = Object.values(context.__coverage__);
  const { statementMap, fnMap, branchMap, s, f, b } = JSON.parse(JSON.stringify(file));
  return { statementMap, fnMap, branchMap, s, f, b };
}

const pick = copyOf([
  ["a", "function pick(a, b) {\n  "],
  ["s", "__supercovS[1]===__supercovC.e||__supercovH(1);"],
  ["a", "const nested = a ? "],
  ["s", "((void __supercovH(2)),"],
  ["a", "(b ? 'ab' : 'a')"],
  ["s", ")"],
  ["a", " : 'none';\n  "],
  ["s", "{"],
  ["a", "for (const item of [a, b]) "],
  ["s", "{__supercovH(3);"],
  ["a", "if (item) break;"],
  ["s", "}}"],
  ["a", "\n  return nested;\n}\nconst arrow = (c) => "],
  ["s", "{__supercovH(4);return "],
  ["a", "c ?? 'none'"],
  ["s", ";}"],
  ["a", ";\nmodule.exports = { pick, arrow };\n"],
]);
const drive = (lib) => {
  lib.pick(1, 0);
  lib.pick(0, 1);
  lib.arrow(null);
};

test("Istanbul's coverage of a copy reads as of the author's file", () => {
  withLayout(pick, (path, layout) => {
    assert.ok(layout);
    const copy = instrumented(pick.text, path);
    const own = instrumented(pick.source, path);
    const rewritten = istanbulAsAuthor(copy, own, layout, pick.text);
    assert.ok(rewritten, "the copy's items line up with the author's");
    assert.deepEqual(covered(rewritten, drive), covered(own, drive));
    // As read through the copy's map, Supercov's statements and branches
    // were counted too.
    assert.notDeepEqual(covered(copy, drive).s, covered(own, drive).s);
    // Every line after the table stays where the transformer's map has it.
    assert.equal(rewritten.split("\n").length, copy.split("\n").length);
    const after = (code) => code.slice(code.indexOf("\nfunction pick"));
    assert.deepEqual(after(rewritten).split("\n").map((line) => line.length), after(copy).split("\n").map((line) => line.length));
  });
});

test("a copy whose items do not line up with the author's is left as Istanbul read it", () => {
  withLayout(pick, (path, layout) => {
    const copy = instrumented(pick.text, path);
    const other = instrumented("function pick(a) { return a; }\nmodule.exports = { pick };\n", path);
    assert.equal(istanbulAsAuthor(copy, other, layout, pick.text), undefined);
    assert.equal(istanbulAsAuthor("var x = 1;", instrumented(pick.source, path), layout, pick.text), undefined);
  });
});

// A module as Vite makes one of a copy: its own text before it, the copy's
// map comment blanked, its map comment after it.
test("Vitest's v8 module of a copy reads as of the author's file", () => {
  const copy = copyOf([
    ["a", "function f(a) {\n  "],
    ["s", "__supercovS[1]===__supercovC.e||__supercovH(1);"],
    ["a", "return a?."],
    ["r", "[(_x=1,`b`)]", "b"],
    ["a", " ?? 2;\n}\n"],
  ]);
  withLayout(copy, (_path, layout) => {
    const prefix = 'vite("f", () => f);\n';
    const blanked = copy.text.replace(/\/\/# sourceMappingURL=.*/, (comment) => " ".repeat(comment.length));
    const code = `${prefix}${blanked}//# sourceMappingSource=vite-generated\n//# sourceMappingURL=data:application/json;base64,e30=\n`;
    // Vite's own text maps nowhere but its first character.
    const map = { version: 3, sources: ["file:///f.js"], names: [], mappings: "AAAA" };
    const wrapper = 10;
    const at = (text) => wrapper + code.indexOf(text);
    const functions = [
      { functionName: "", ranges: [{ startOffset: 0, endOffset: wrapper + code.length + 5, count: 1 }] },
      { functionName: "f", ranges: [{ startOffset: at("function f"), endOffset: at("\n}\n") + 2, count: 2 }, { startOffset: at("__supercovS"), endOffset: at("return"), count: 0 }] },
      { functionName: "", ranges: [{ startOffset: at("__supercovH"), endOffset: at("(1);") + 3, count: 1 }] },
    ];
    const plain = vitestV8ThroughCopy({ code, map }, functions, wrapper, layout, copy.text);
    assert.ok(plain);
    assert.ok(plain.result.code.startsWith(`${prefix}${copy.source.trimEnd()}`), plain.result.code);
    const authorAt = (text) => wrapper + plain.result.code.indexOf(text);
    assert.deepEqual(plain.functions.map((fn) => fn.ranges), [
      [{ startOffset: 0, endOffset: wrapper + plain.result.code.length + 5, count: 1 }],
      [{ startOffset: authorAt("function f"), endOffset: authorAt("\n}\n") + 2, count: 2 }],
    ]);
    // A mapping at each word's start and every other character, onto the
    // author's text; Vite's own where it wrote text.
    const [first, second] = plain.result.map.mappings.split(";");
    assert.equal(first, "AAAA");
    assert.ok(second.length > 0);
    assert.equal(plain.result.map.sourcesContent[0], copy.source);
  });
});

test("text of a module that is not the copy's is kept as Vite wrote it", () => {
  const copy = copyOf([["a", "function f() {}\n"], ["s", "__supercovH(1);"]]);
  withLayout(copy, (_path, layout) => {
    const map = { version: 3, sources: ["f.js"], names: [], mappings: "" };
    assert.equal(vitestV8ThroughCopy({ code: "x".repeat(10), map }, [], 0, layout, copy.text)?.result.code, "x".repeat(10));
    assert.equal(vitestV8ThroughCopy({ code: undefined, map }, [], 0, layout, copy.text), undefined);
  });
});
