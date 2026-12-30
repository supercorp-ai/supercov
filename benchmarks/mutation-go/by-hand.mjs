#!/usr/bin/env node
// Applies each disputed Go mutant by hand and runs the suite as written,
// whole, several times: what the module's own tests say of the mutant,
// whatever either tool's selection or timing did.
//
//   node benchmarks/mutation-go/by-hand.mjs <module dir> <compare.json> [runs] [kinds]
//
// <compare.json> is `gremlins-compare.mjs --json`'s output. Each mutant of
// the listed kinds (default `soundness,other,variable`) is applied to a copy of the
// module (its token, from its id, replaced) and `go test -json -count=1 ./...`
// runs `runs` times (default 5). Prints one JSON line per mutant.

import assert from "node:assert/strict";
import { outcome } from "./replay.mjs";
import { spawnSync } from "node:child_process";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, relative, resolve } from "node:path";

const [moduleArgument, compareArgument, runsArgument = "5", kindsArgument = "soundness,other,variable"] =
  process.argv.slice(2);
const module = resolve(moduleArgument);
const runs = Number(runsArgument);
const kinds = new Set(kindsArgument.split(","));
const compared = JSON.parse(readFileSync(compareArgument, "utf8"));
assert.ok(Number.isSafeInteger(runs) && runs > 0);

function test(cwd) {
  return outcome(spawnSync("go", ["test", "-json", "-count=1", "./..."], {
    cwd,
    encoding: "utf8",
    timeout: 120_000,
    maxBuffer: 64 * 1024 * 1024,
  }));
}

function apply(copy, id) {
  const match = id.match(/^(.*):(\d+):(\d+)-(\d+):(\d+):([A-Za-z_]+):(.*)$/);
  assert.ok(match, id);
  const [, file, line, column, endLine, endColumn, , replacement] = match;
  const path = resolve(copy, file);
  assert.ok(!relative(copy, path).startsWith("..") && file.endsWith(".go"));
  const bytes = readFileSync(path);
  const offset = (lineNumber, columnNumber) => {
    let at = 0;
    for (let index = 1; index < lineNumber; index += 1) {
      at = bytes.indexOf(10, at) + 1;
      assert.ok(at > 0, id);
    }
    const next = bytes.indexOf(10, at);
    const result = at + columnNumber - 1;
    assert.ok(columnNumber > 0 && result <= (next < 0 ? bytes.length : next), id);
    return result;
  };
  const start = offset(+line, +column);
  const end = offset(+endLine, +endColumn);
  assert.ok(start < end && bytes.subarray(start, end).toString() !== replacement, id);
  writeFileSync(path, Buffer.concat([bytes.subarray(0, start), Buffer.from(replacement), bytes.subarray(end)]));
}

function replay(id) {
  const copy = mkdtempSync(join(tmpdir(), "go-mutant-"));
  try {
    cpSync(module, copy, {
      recursive: true,
      filter: (source) => ![".supercov", ".git"].includes(basename(source)),
    });
    const control = test(copy);
    assert.deepEqual(control, { status: "passed" }, `unchanged module: ${JSON.stringify(control)}`);
    apply(copy, id);
    const results = Array.from({ length: runs }, () => test(copy));
    const failed = results.filter((result) => result.status === "failed");
    const passed = results.filter((result) => result.status === "passed");
    return { runs, failed: failed.length, passed: passed.length, firstFailure: failed[0]?.test ?? null, control, results };
  } finally {
    rmSync(copy, { recursive: true, force: true });
  }
}

for (const entry of compared.list.filter((entry) => kinds.has(entry.kind) && entry.id)) {
  const byHand = replay(entry.id);
  console.log(JSON.stringify({ ...entry, byHand }));
  if (byHand.failed + byHand.passed !== runs) process.exitCode = 1;
}
