import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import test from "node:test";
import { rewriteV8Coverage } from "../../runtime/javascript/launchSupervisor.mjs";

const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
function encode(lines) {
  const state = [0, 0, 0, 0];
  const vlq = (number) => {
    let value = number < 0 ? (-number << 1) | 1 : number << 1;
    let out = "";
    do {
      let digit = value & 31;
      value >>>= 5;
      if (value > 0) digit |= 32;
      out += BASE64[digit];
    } while (value > 0);
    return out;
  };
  return lines.map((segments) => {
    state[0] = 0;
    return segments.map((segment) => segment.map((value, index) => {
      const delta = value - state[index];
      state[index] = value;
      return vlq(delta);
    }).join("")).join(",");
  }).join(";");
}

// A copy as Supercov writes one: each line a list of pieces, the author's
// (with the source column it starts at, one token per piece) or Supercov's
// (a source column it maps to, or none).
function copyOf(source, pieces) {
  const lines = pieces.map((line) => line.map(([text]) => text).join(""));
  const mappings = pieces.map((line, lineIndex) => {
    let column = 0;
    return line.flatMap(([text, at, onLine = lineIndex]) => {
      const segment = at === undefined ? [column] : [column, 0, onLine, at];
      column += text.length;
      return [segment];
    });
  });
  const map = { version: 3, sources: ["f.js"], sourcesContent: [source], names: [], mappings: encode(mappings) };
  return `${lines.join("\n")}\n//# sourceMappingURL=data:application/json;base64,${Buffer.from(JSON.stringify(map)).toString("base64")}\n`;
}

const source = "function f(a) {\n  if (a) return 1;\n  return 2;\n}\n";
const copy = copyOf(source, [
  [["function f(a) {", 0]],
  [["  ", undefined], ["{", 2], ["if (a) ", 2], ["{__supercovS[1]===__supercovC.e||__supercovH(1);", 9], ["return 1;", 9], ["}1&&__supercovE(1)", 17], [";", 17], ["}", 17]],
  [["  ", undefined], ["__supercovS[2]===__supercovC.e||__supercovH(2);", 2], ["return 2;", 2]],
  [["}", 0]],
  [["", undefined]],
]);

function rewritten(functions) {
  const root = mkdtempSync(join(tmpdir(), "supercov-v8-copy-"));
  try {
    const script = join(root, "f.js");
    writeFileSync(script, copy);
    const url = pathToFileURL(script).href;
    const report = { result: [{ scriptId: "1", url, functions }, { scriptId: "2", url: "node:internal/x", functions: [{ functionName: "", ranges: [{ startOffset: 0, endOffset: 3, count: 1 }], isBlockCoverage: true }] }] };
    writeFileSync(join(root, "coverage-1-2-0.json"), JSON.stringify(report));
    writeFileSync(join(root, "other.json"), "{}");
    rewriteV8Coverage(root);
    const once = readFileSync(join(root, "coverage-1-2-0.json"), "utf8");
    rewriteV8Coverage(root);
    assert.equal(readFileSync(join(root, "coverage-1-2-0.json"), "utf8"), once, "a second rewrite changes nothing");
    assert.deepEqual(readdirSync(root).sort(), ["coverage-1-2-0.json", "f.js", "other.json"]);
    assert.equal(readFileSync(join(root, "other.json"), "utf8"), "{}");
    const result = JSON.parse(once).result;
    assert.deepEqual(result[1], report.result[1], "a script that is no copy stays as V8 gave it");
    return result[0].functions.map((fn) => ({ name: fn.functionName, ranges: fn.ranges.map((range) => [copy.slice(range.startOffset, range.endOffset), range.count]) }));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

const range = (from, to, count) => ({ startOffset: from, endOffset: to, count });
const at = (text, nth = 0) => {
  let index = -1;
  for (let found = 0; found <= nth; found++) index = copy.indexOf(text, index + 1);
  assert.ok(index >= 0, text);
  return index;
};
const fnStart = at("function f");
const fnEnd = at("\n}\n") + 2;

test("ranges start and end at the author's text, and Supercov's own are left out", () => {
  const thenStart = at("{__supercovS[1]");
  const thenEnd = at("}1&&");
  const functions = rewritten([
    { functionName: "", ranges: [range(0, copy.length, 1)], isBlockCoverage: true },
    { functionName: "f", ranges: [
      range(fnStart, fnEnd, 2),
      range(at("||__supercovH(1)"), at("||__supercovH(1)") + "||__supercovH(1)".length, 1),
      range(thenStart, thenEnd + 1, 1),
      range(at("1&&"), at("1&&") + "1&&__supercovE(1)".length, 2),
    ], isBlockCoverage: true },
    { functionName: "", ranges: [range(at("__supercovE(1)"), at("__supercovE(1)") + 14, 1)], isBlockCoverage: true },
  ]);
  assert.deepEqual(functions, [
    { name: "", ranges: [[copy, 1]] },
    { name: "f", ranges: [[copy.slice(fnStart, fnEnd), 2], ["return 1;", 1]] },
  ]);
});

test("a range a probe cut short reaches as far as it would without the probe", () => {
  // V8 ends what runs after `if (a) return 1;` at the next range beside it:
  // in the copy, the probe's `||` on the next line.
  const after = at("}\n  __supercovS[2]") + 1;
  const functions = rewritten([
    { functionName: "f", ranges: [
      range(fnStart, fnEnd, 2),
      range(at("{__supercovS[1]"), at("}1&&") + 1, 1),
      range(after, at("||__supercovH(2)"), 1),
      range(at("||__supercovH(2)"), at("||__supercovH(2)") + "||__supercovH(2)".length, 0),
    ], isBlockCoverage: true },
  ]);
  // Beside the range before it, as often run, with only Supercov's text
  // between: one range, as V8 gives it of the author's file.
  assert.deepEqual(functions, [
    { name: "f", ranges: [[copy.slice(fnStart, fnEnd), 2], [copy.slice(at("return 1;"), fnEnd), 1]] },
  ]);
});

test("Supercov's text that reads like the author's is still Supercov's", () => {
  // The `;` after `__supercovE(1)` maps to the author's `;` and reads the
  // same; the author's `;` is the one after `return 1`.
  const semicolon = at(";}\n");
  const functions = rewritten([
    { functionName: "f", ranges: [range(fnStart, fnEnd, 2), range(semicolon, semicolon + 1, 1)], isBlockCoverage: true },
  ]);
  assert.deepEqual(functions, [{ name: "f", ranges: [[copy.slice(fnStart, fnEnd), 2]] }]);
});
