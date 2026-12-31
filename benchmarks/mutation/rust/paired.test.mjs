import assert from "node:assert/strict";
import test from "node:test";
import { checkRound, failed } from "./paired.mjs";

function example() {
  const span = { start: { line: 9, column: 7 }, end: { line: 9, column: 8 } };
  const plan = [
    { file: "a.rs", genre: "BinaryOperator", span, replacement: "-" },
    { file: "b.rs", genre: "UnaryOperator", span, replacement: "" },
  ];
  return {
    times: [{ tool: "cargo-mutants", seconds: 4, exit: 2 }, { tool: "supercov", seconds: 2, exit: 0 }],
    plan,
    cargo: {
      cargo_mutants_version: "27.1.0", total_mutants: 2, caught: 1, missed: 1, timeout: 0, unviable: 0,
      outcomes: [
        { scenario: "Baseline", summary: "Success" },
        { scenario: { Mutant: plan[0] }, summary: "CaughtMutant" },
        { scenario: { Mutant: plan[1] }, summary: "MissedMutant" },
      ],
    },
    command: {
      mutantSet: "cargo-mutants@27.1.0",
      summary: { commandExitCode: 0, mutants: 2, killed: 1, survived: 0, noCoverage: 1, timeout: 0, equivalent: 0, unviable: 0 },
    },
    rows: [
      { id: "b.rs:9:7-9:8:UnaryOperator:removed", status: "not-reached", strong: { status: "no-coverage" } },
      { id: "a.rs:9:7-9:8:BinaryOperator:-", status: "infected", strong: { status: "killed" } },
    ],
  };
}

test("a missed change with no coverage agrees, as do a kill and a timeout", () => {
  const data = example();
  const first = checkRound(data);
  assert.equal(first.agree, 2);
  assert.ok(!failed(first));
  data.cargo.outcomes[1].summary = "Timeout";
  Object.assign(data.cargo, { caught: 0, timeout: 1 });
  data.times[0].exit = 3;
  data.plan.reverse();
  assert.equal(checkRound(data, first.ids).agree, 2);
});

test("swapping two verdicts leaves totals unchanged but fails both comparisons", () => {
  const data = example();
  const [a, b] = data.rows;
  [a.strong, b.strong] = [b.strong, a.strong];
  const result = checkRound(data);
  assert.equal(result.agree, 0);
  assert.ok(failed(result));
  assert.equal(result.soundnessViolations.length, 2);
  assert.deepEqual(result.weak.violations, []);
});

test("a weak conflict is visible even when both strong verdicts agree", () => {
  const data = example();
  for (const status of ["not-infected", "not-reached", "equivalent"]) {
    data.rows[1].status = status;
    const result = checkRound(data);
    assert.equal(result.agree, 2);
    assert.equal(result.weak.violations[0].id, data.rows[1].id);
    assert.ok(failed(result));
  }
});

test("a build difference is separate from detection", () => {
  const data = example();
  data.cargo.outcomes[1].summary = "Unviable";
  Object.assign(data.cargo, { caught: 0, unviable: 1 });
  const result = checkRound(data);
  assert.equal(result.agree, 1);
  assert.equal(result.viabilityDisagreements[0].id, data.rows[1].id);
  assert.deepEqual(result.soundnessViolations, []);
});

test("failed controls, invalid verdicts and incomplete or changing plans reject a timing", () => {
  const update = (change, pattern) => {
    const data = example();
    change(data);
    assert.throws(() => checkRound(data), pattern);
  };
  update(d => { d.times[0].exit = 1; }, /cargo-mutants exit/);
  update(d => { d.command.summary.commandExitCode = 1; }, /tests failed/);
  update(d => { d.cargo.outcomes[0].summary = "Failure"; }, /baseline failed/);
  update(d => { d.rows[0].strong = null; }, /no Supercov verdict/);
  update(d => { d.rows[0].strong.status = "error"; }, /no Supercov verdict/);
  update(d => { d.rows[0].status = "invalid"; }, /no weak result/);
  update(d => { d.cargo.outcomes.pop(); }, /differ from the plan/);
  update(d => { d.rows.pop(); }, /wrong mutants count/);
  update(d => { d.cargo.outcomes.push(d.cargo.outcomes[1]); }, /duplicate cargo-mutants/);
  update(d => { d.rows.push(d.rows[0]); }, /duplicate Supercov/);
  update(d => { d.command.summary.killed = 2; }, /wrong killed count/);
  assert.throws(() => checkRound(example(), ["other"]), /changed across rounds/);
});

test("an edit in a file compiled out of one run is reported by ID and fails the comparison", () => {
  const data = example();
  const absent = data.rows.shift();
  Object.assign(data.command.summary, { mutants: 1, noCoverage: 0 });
  const result = checkRound(data);
  assert.deepEqual(result.onlyCargoMutants, [absent.id]);
  assert.equal(result.agree, 1);
  assert.ok(failed(result));
  data.rows.push({ ...absent, id: "c.rs:9:7-9:8:UnaryOperator:removed" });
  Object.assign(data.command.summary, { mutants: 2, noCoverage: 1 });
  const swapped = checkRound(data);
  assert.equal(swapped.onlySupercov.length, 1);
  assert.ok(failed(swapped));
});
