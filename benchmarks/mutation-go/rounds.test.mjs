import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { outcome } from "./replay.mjs";

test("only a failing test counts as a kill in the plain replay", () => {
  const result = (status, ...events) => outcome({
    status, stdout: events.map((e) => JSON.stringify(e)).join("\n"), stderr: "",
  });
  const fail = { Action: "fail", Test: "TestAddition" };
  assert.deepEqual(result(1, fail), { status: "failed", test: "TestAddition" });
  assert.equal(result(1, { Action: "fail" }).status, "error");
  assert.equal(result(1, fail, { Action: "build-fail" }).status, "build failed");
  assert.equal(result(1, fail, { Output: "panic: test timed out after 10m" }).status, "timeout");
  assert.equal(outcome({ error: { code: "ETIMEDOUT" } }).status, "timeout");
  assert.equal(result(0).status, "error");
  assert.equal(result(0, { Action: "pass", Test: "TestAddition" }).status, "passed");
});

function fixture(t, {
  source = "x + y", type = "ARITHMETIC_BASE", column = 3, end = "1:4", change = "ArithmeticOperator:-",
} = {}) {
  const folder = mkdtempSync(join(tmpdir(), "go-rounds-"));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  writeFileSync(join(folder, "main.go"), source);
  const id = `main.go:1:${column}-${end}:${change}`;
  const add = (round, { passed = 1, run = round, twice = false, gremlins = "KILLED", status = "killed" } = {}) => {
    const pair = join(folder, String(round));
    mkdirSync(pair, { recursive: true });
    const write = (file, value) => writeFileSync(join(pair, file), JSON.stringify(value));
    write("summary.json", { data: {
      run, valid: true, stale: false, testExitCode: 0, measurement: { evidenceCorruptions: 0 },
      testOutcomes: { passed, failed: 0, flaky: 0, unknown: 0, unstarted: 0, interrupted: 0, timedOut: 0 },
    } });
    write("supercov.json", { run: round, mutants: { [id]: { status } } });
    const edit = { type, line: 1, column, status: gremlins };
    write("gremlins.json", { files: [{ file_name: "main.go", mutations: twice ? [edit, edit] : [edit] }] });
  };
  const read = () => spawnSync(process.execPath, [
    join(import.meta.dirname, "rounds.mjs"), folder, folder, "3",
  ], { encoding: "utf8" });
  add(1, { status: "survived" });
  add(2, { gremlins: "LIVED" });
  add(3);
  return { id, add, read };
}

test("an early disagreement is replayed once even when the last pair agrees", (t) => {
  const { read, id } = fixture(t);
  const result = read();
  assert.equal(result.status, 0, result.stderr);
  const { rounds, changed, list } = JSON.parse(result.stdout);
  assert.equal(rounds.length, 3);
  assert.equal(list.length, 1);
  assert.equal(list[0].id, id);
  assert.deepEqual(list[0].disputes.map((row) => row.round), [1, 2]);
  assert.deepEqual(changed.supercov[0].statuses, ["survived", "killed", "killed"]);
  assert.deepEqual(changed.gremlins[0].statuses, ["KILLED", "LIVED", "KILLED"]);
});

test("matching verdicts that change between rounds still get a plain replay", (t) => {
  const { read, add, id } = fixture(t);
  add(1);
  add(2, { gremlins: "LIVED", status: "survived" });
  const result = read();
  assert.equal(result.status, 0, result.stderr);
  const { list } = JSON.parse(result.stdout);
  assert.deepEqual(list, [{ id, kind: "variable", statuses: ["killed", "survived", "killed"], disputes: [] }]);
});

test("incomplete or ambiguous rounds stop the comparison", (t) => {
  const { read, add } = fixture(t);
  for (const bad of [{ passed: 0 }, { passed: 2 }, { run: 1 }, { twice: true }, { status: "unfinished" }, { gremlins: "UNKNOWN" }]) {
    add(2, bad);
    const result = read();
    assert.notEqual(result.status, 0);
    assert.equal(result.stdout, "");
  }
});

test("Go source columns count bytes and distinguish edits of the same operator", (t) => {
  for (const [type, to] of [["CONDITIONALS_BOUNDARY", "<"], ["CONDITIONALS_NEGATION", ">"]]) {
    const { read } = fixture(t, { source: "π <= y", column: 4, end: "1:6", type, change: `EqualityOperator:${to}` });
    const result = read();
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout).rounds.map((row) => row.matched), [1, 1, 1]);
  }
});

test("a shared location and mutator do not excuse a different source edit", (t) => {
  for (const bad of [
    { change: "ArithmeticOperator:*" },
    { source: "x - y" },
    { end: "2:4" },
    { end: "1:5" },
    { source: "x += y" },
    { source: "x <<= y", change: "EqualityOperator:<=", type: "CONDITIONALS_BOUNDARY" },
    { source: "x <- y", change: "EqualityOperator:>=", type: "CONDITIONALS_NEGATION" },
    { source: "x breakfast", change: "INVERT_LOOPCTRL:continue", type: "INVERT_LOOPCTRL", end: "1:8" },
  ]) {
    const { read } = fixture(t, bad);
    const result = read();
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /edit does not match the Go source/);
    assert.equal(result.stdout, "");
  }
});
