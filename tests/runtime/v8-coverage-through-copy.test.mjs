import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import test from "node:test";
import { rewriteV8Coverage } from "../../runtime/javascript/v8Coverage.cjs";
import "../../runtime/javascript/v8CoverageHook.cjs";

// A copy as Supercov writes one, from its pieces in order: the author's text
// (`["a", text]`, taken from the source in order), Supercov's (`["s",
// text]`), Supercov's in place of the author's (`["r", text, replaced]`).
// `continued` pairs a wrapped loop's end with where V8's range after it ends,
// each named by the author's text that ends there. The layout is kept apart
// from the copy's map, as the frontend keeps it.
function copyOf(pieces, continued = []) {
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
  const map = {
    version: 3,
    sources: ["f.js"],
    sourcesContent: [source],
    names: [],
    mappings: "",
  };
  const layout = {
    x_supercovAuthored: authored,
    x_supercovReplaced: replaced,
    // Each place named by the author's text that ends there.
    x_supercovContinued: continued.flat().map((text) => source.indexOf(text) + text.length),
  };
  return { source, layout, code: `${code}\n//# sourceMappingURL=data:application/json;base64,${Buffer.from(JSON.stringify(map)).toString("base64")}\n` };
}

// A map's mappings as, for each line, its segments' column, source line and
// source column.
function decoded(mappings) {
  const digits = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const at = [0, 0, 0, 0];
  return mappings.split(";").map((line) => {
    at[0] = 0;
    return line.split(",").filter(Boolean).map((segment) => {
      const values = [];
      let value = 0;
      let shift = 0;
      for (const digit of segment) {
        const bits = digits.indexOf(digit);
        value += (bits & 31) << shift;
        shift += 5;
        if (!(bits & 32)) {
          values.push(value & 1 ? -(value >> 1) : value >> 1);
          value = 0;
          shift = 0;
        }
      }
      values.forEach((delta, index) => (at[index] += delta));
      return [at[0], at[2], at[3]];
    });
  });
}

// The copy and the author's file beside it, as the map says, in a directory
// of their own with the copy's layout where the frontend keeps it and an
// empty `coverage/` for V8's files.
async function withCopy(copy, run) {
  const root = mkdtempSync(join(tmpdir(), "supercov-v8-copy-"));
  try {
    writeFileSync(join(root, "f.js"), copy.source);
    const script = join(root, "copy.js");
    writeFileSync(script, copy.code);
    mkdirSync(join(root, ".supercov/node_modules/.layout"), { recursive: true });
    writeFileSync(join(root, ".supercov/node_modules/.layout/copy.js.json"), JSON.stringify(copy.layout));
    mkdirSync(join(root, "coverage"));
    return await run(root, script);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

const range = (code, text, count, nth = 0, length = text.length) => {
  let at = -1;
  for (let found = 0; found <= nth; found++) at = code.indexOf(text, at + 1);
  assert.ok(at >= 0, text);
  return { startOffset: at, endOffset: at + length, count };
};

// The report V8 writes of `functions` in the copy, read through it in
// `forNode`'s form: each function's ranges as the author's text they cover.
function rewritten(copy, functions, forNode = false) {
  return withCopy(copy, (root, script) => {
    const url = pathToFileURL(script).href;
    const report = {
      result: [
        { scriptId: "1", url, functions },
        { scriptId: "2", url: "node:internal/x", functions: [{ functionName: "", ranges: [{ startOffset: 0, endOffset: 3, count: 1 }], isBlockCoverage: true }] },
      ],
      "source-map-cache": { [url]: { lineLengths: [1], data: { version: 3, sources: [], mappings: "" } } },
    };
    const coverage = join(root, "coverage");
    writeFileSync(join(coverage, "coverage-1-2-0.json"), JSON.stringify(report));
    writeFileSync(join(coverage, "other.json"), "{}");
    rewriteV8Coverage(coverage, forNode);
    const once = readFileSync(join(coverage, "coverage-1-2-0.json"), "utf8");
    rewriteV8Coverage(coverage, forNode);
    assert.equal(readFileSync(join(coverage, "coverage-1-2-0.json"), "utf8"), once, "a second rewrite changes nothing");
    assert.deepEqual(readdirSync(coverage).sort(), ["coverage-1-2-0.json", "other.json"]);
    assert.equal(readFileSync(join(coverage, "other.json"), "utf8"), "{}");
    const written = JSON.parse(once);
    assert.deepEqual(written.result[1], report.result[1], "a script that is no copy stays as V8 gave it");
    const [script0] = written.result;
    const file = forNode ? script : join(root, "f.js");
    assert.equal(script0.url, pathToFileURL(file).href);
    const text = forNode ? copy.source : readFileSync(fileURLToPath(script0.url), "utf8");
    return {
      functions: script0.functions.map((fn) => ({ name: fn.functionName, ranges: fn.ranges.map((r) => [text.slice(r.startOffset, r.endOffset), r.count]) })),
      cache: written["source-map-cache"],
      url,
    };
  });
}

const early = copyOf([
  ["a", "// f\nfunction f(a) {\n  "],
  ["s", "{"],
  ["a", "if (a) "],
  ["s", "{__supercovS[1]===__supercovC.e||__supercovH(1);"],
  ["a", "return 1;"],
  ["s", "}1&&__supercovE(1);}"],
  ["a", "\n  "],
  ["s", "__supercovS[2]===__supercovC.e||__supercovH(2);"],
  ["a", "return 2;\n}\n"],
]);

test("ranges start and end at the author's text, and Supercov's own are left out", async () => {
  const { code } = early;
  const { functions, cache } = await rewritten(early, [
    { functionName: "", ranges: [{ startOffset: 0, endOffset: code.length, count: 1 }], isBlockCoverage: true },
    { functionName: "f", ranges: [
      range(code, "function f", 2, 0, code.indexOf("\n//#") - 1 - code.indexOf("function f")),
      range(code, "||__supercovH(1)", 1),
      range(code, "{__supercovS[1]", 1, 0, "{__supercovS[1]===__supercovC.e||__supercovH(1);return 1;}".length),
      range(code, "1&&__supercovE(1)", 2),
    ], isBlockCoverage: true },
    { functionName: "", ranges: [range(code, "__supercovE(1)", 1)], isBlockCoverage: true },
  ]);
  assert.deepEqual(functions, [
    { name: "", ranges: [[early.source, 1]] },
    { name: "f", ranges: [[early.source.slice(5, -1), 2], ["return 1;", 1]] },
  ]);
  assert.deepEqual(cache, {}, "the author's file has no map of the copy's");
});

test("a range a probe cut short reaches as far as it would without the probe", async () => {
  const { code } = early;
  const after = code.indexOf("}1&&") + 1;
  const { functions } = await rewritten(early, [
    { functionName: "f", ranges: [
      range(code, "function f", 2, 0, code.indexOf("\n//#") - 1 - code.indexOf("function f")),
      range(code, "{__supercovS[1]", 1, 0, after - code.indexOf("{__supercovS[1]")),
      { startOffset: after, endOffset: code.indexOf("||__supercovH(2)"), count: 1 },
      range(code, "||__supercovH(2)", 0),
    ], isBlockCoverage: true },
  ]);
  // Beside the range before it, as often run, with only Supercov's text
  // between: one range, as V8 gives it of the author's file.
  assert.deepEqual(functions, [
    { name: "f", ranges: [[early.source.slice(5, -1), 2], [early.source.slice(early.source.indexOf("return 1;"), -1), 1]] },
  ]);
});

test("Supercov's text in place of the author's counts as all of what it replaced", async () => {
  const copy = copyOf([
    ["a", "const n = value"],
    ["r", "?.[(_c=1,`call`)]", "?.call"],
    ["r", "?.(", "?.("],
    ["s", "...(_c=2,__supercovF.none)"],
    ["r", ")", ")"],
    ["a", ";\n"],
  ]);
  const { code } = copy;
  const { functions } = await rewritten(copy, [
    { functionName: "", ranges: [
      { startOffset: 0, endOffset: code.indexOf("\n//#"), count: 1 },
      range(code, "?.[(_c=1", 1, 0, "?.[(_c=1,`call`)]".length),
      { startOffset: code.indexOf("?.(..."), endOffset: code.indexOf(";\n"), count: 0 },
    ], isBlockCoverage: true },
  ]);
  assert.deepEqual(functions, [{ name: "", ranges: [[copy.source, 1], ["?.call", 1], ["?.()", 0]] }]);
});

test("what runs after a loop wrapped in a try runs on to the end of the author's body", async () => {
  const copy = copyOf([
    ["a", "// f\nfunction f(xs) {\n  if (xs) {\n    "],
    ["s", "{_l=0;try{"],
    ["a", "for (const x of xs) { return 1; }"],
    ["s", "}finally{_l||__supercovH(3)}}"],
    ["a", "\n  }\n  return 2;\n}\n"],
  ], [["return 1; }", "\n  }"]]);
  const { code } = copy;
  const loopEnd = code.indexOf("}finally");
  const { functions } = await rewritten(copy, [
    { functionName: "f", ranges: [
      range(code, "function f", 2, 0, code.indexOf("\n//#") - 1 - code.indexOf("function f")),
      { startOffset: loopEnd, endOffset: loopEnd + 1, count: 0 },
      range(code, "||__supercovH(3)", 0),
    ], isBlockCoverage: true },
  ]);
  assert.deepEqual(functions, [{ name: "f", ranges: [[copy.source.slice(5, -1), 2], ["\n  }", 0]] }]);
});

test("Node's own coverage keeps the copy, with a map that places each position at itself", async () => {
  const { code } = early;
  const { functions, cache, url } = await rewritten(early, [
    { functionName: "f", ranges: [
      range(code, "function f", 2, 0, code.indexOf("\n//#") - 1 - code.indexOf("function f")),
      range(code, "{__supercovS[1]", 1, 0, "{__supercovS[1]===__supercovC.e||__supercovH(1);return 1;}".length),
    ], isBlockCoverage: true },
  ], true);
  assert.deepEqual(functions, [{ name: "f", ranges: [[early.source.slice(5, -1), 2], ["return 1;", 1]] }]);
  assert.deepEqual(cache[url].lineLengths, early.source.split("\n").map((line) => line.length));
  assert.equal(cache[url].data.x_supercovSelf, true);
  assert.deepEqual(cache[url].data.sourcesContent, [early.source]);
  // Each line's start, and each range's first and last character, maps to
  // itself; Node looks a range that starts a line up one past the end of the
  // line before, which maps to that line's start.
  assert.deepEqual(decoded(cache[url].data.mappings), [
    [[0, 0, 0], [5, 1, 0]],
    [[0, 1, 0]],
    [[0, 2, 0], [9, 2, 9], [17, 2, 17]],
    [[0, 3, 0]],
    [[0, 4, 0]],
    [[0, 5, 0]],
  ]);
});

test("a copy changed after Supercov wrote it is left as V8 gave it", async () => {
  const changed = { ...early, code: early.code.replace("return 1;", "return 3;") };
  await withCopy(changed, (root, script) => {
    const coverage = join(root, "coverage");
    const report = JSON.stringify({ result: [{ scriptId: "1", url: pathToFileURL(script).href, functions: [{ functionName: "", ranges: [{ startOffset: 0, endOffset: 4, count: 1 }], isBlockCoverage: true }] }] });
    writeFileSync(join(coverage, "coverage-1.json"), report);
    rewriteV8Coverage(coverage);
    assert.equal(readFileSync(join(coverage, "coverage-1.json"), "utf8"), report);
  });
});

test("a copy with no layout kept for it is left as V8 gave it", async () => {
  await withCopy(early, (root, script) => {
    rmSync(join(root, ".supercov"), { recursive: true });
    const coverage = join(root, "coverage");
    const report = JSON.stringify({ result: [{ scriptId: "1", url: pathToFileURL(script).href, functions: [{ functionName: "", ranges: [{ startOffset: 0, endOffset: 4, count: 1 }], isBlockCoverage: true }] }] });
    writeFileSync(join(coverage, "coverage-1.json"), report);
    rewriteV8Coverage(coverage);
    assert.equal(readFileSync(join(coverage, "coverage-1.json"), "utf8"), report);
  });
});

test("a child that writes V8's coverage has its files read through the copies when it exits", async () => {
  await withCopy(early, async (root, script) => {
    const coverage = join(root, "coverage");
    const { code } = early;
    const report = { result: [{ scriptId: "1", url: pathToFileURL(script).href, functions: [{ functionName: "f", ranges: [range(code, "function f", 2, 0, code.indexOf("\n//#") - 1 - code.indexOf("function f")), range(code, "||__supercovH(1)", 1)], isBlockCoverage: true }] }] };
    const child = spawn(process.execPath, ["-e", `require("fs").writeFileSync(${JSON.stringify(join(coverage, "coverage-9.json"))}, ${JSON.stringify(JSON.stringify(report))})`], {
      env: { ...process.env, NODE_V8_COVERAGE: "coverage", NODE_OPTIONS: "" },
      cwd: root,
      stdio: "ignore",
    });
    await new Promise((resolve) => child.on("exit", resolve));
    const written = JSON.parse(readFileSync(join(coverage, "coverage-9.json"), "utf8"));
    assert.equal(written.result[0].url, pathToFileURL(join(root, "f.js")).href);
    assert.deepEqual(written.result[0].functions[0].ranges.length, 1);
  });
});
