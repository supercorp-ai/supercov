// Check the commands that produced the times, after both tools have finished.
// Each round starts from the same checkout. Check every ID against the plan
// and against the first round, including changes that no test reached.
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { agreement, cargoId } from "../../../scripts/cargo-mutants-report.mjs";

function unique(entries, label) {
  const values = new Map();
  for (const [id, value] of entries) {
    assert.ok(!values.has(id), `duplicate ${label} for ${id}`);
    values.set(id, value);
  }
  return values;
}

export function failed(result) {
  return result.soundnessViolations.length > 0 || result.weak.violations.length > 0 ||
    result.onlyCargoMutants.length > 0 || result.onlySupercov.length > 0;
}

function totals(counts, field, value) {
  assert.equal(counts[field], value, `wrong ${field} count, expected ${value}, found ${counts[field]}`);
}

export function checkRound({ times, plan, cargo, command, rows }, previous) {
  assert.ok(plan.length > 0, "no planned mutants");
  assert.equal(times.length, 2);
  assert.ok(times.every(t => Number.isFinite(t.seconds) && t.seconds > 0), "invalid time");
  const exits = unique(times.map(t => [t.tool, t.exit]), "time");
  assert.equal(exits.get("supercov"), 0, "Supercov failed");
  assert.equal(exits.get("cargo-mutants"), cargo.timeout ? 3 : cargo.missed ? 2 : 0, "unexpected cargo-mutants exit");
  assert.equal(command.mutantSet, `cargo-mutants@${cargo.cargo_mutants_version}`);
  const summary = command.summary;
  assert.equal(summary.commandExitCode, 0, "measured tests failed");
  const baseline = cargo.outcomes.filter(o => o.scenario === "Baseline");
  assert.deepEqual(baseline.map(o => o.summary), ["Success"], "cargo-mutants baseline failed");
  const reference = unique(cargo.outcomes.filter(o => o.scenario !== "Baseline").map(o =>
    [cargoId(o.scenario.Mutant), o.summary]), "cargo-mutants result");
  const ids = plan.map(cargoId).sort();
  if (previous) assert.deepEqual(ids, previous, "planned mutants changed across rounds");
  assert.deepEqual([...reference.keys()].sort(), ids, "cargo-mutants results differ from the plan");
  const checked = unique(rows.map(r => [r.id, r.strong]), "Supercov result");
  totals(cargo, "total_mutants", ids.length);
  // If a file was compiled out of one run, keep a list of the missing
  // edits in the report. A truncated export is a different error.
  totals(summary, "mutants", checked.size);
  const theirs = { CaughtMutant: "caught", MissedMutant: "missed", Unviable: "unviable", Timeout: "timeout" };
  const ours = { killed: "killed", timeout: "timeout", survived: "survived", "no-coverage": "noCoverage", unviable: "unviable", equivalent: "equivalent" };
  for (const [id, verdict] of reference) assert.ok(Object.hasOwn(theirs, verdict), `no cargo-mutants verdict for ${id}`);
  for (const row of rows) {
    assert.ok(Object.hasOwn(ours, row.strong?.status), `no Supercov verdict for ${row.id}`);
    assert.ok(["not-reached", "not-infected", "infected", "unknown", "equivalent"].includes(row.status), `no weak result for ${row.id}`);
  }
  for (const [status, key] of Object.entries(theirs))
    totals(cargo, key, [...reference.values()].filter(v => v === status).length);
  for (const [status, key] of Object.entries(ours))
    totals(summary, key, rows.filter(r => r.strong.status === status).length);
  return { ids, ...agreement(Object.fromEntries(checked), reference, rows) };
}

const read = file => readFileSync(file, "utf8");
const lines = file => read(file).trim().split("\n").map(line => JSON.parse(line));

export function verify(out, rounds) {
  const times = lines(path.join(out, "times.jsonl"));
  assert.ok(Number.isInteger(rounds) && rounds > 0);
  assert.equal(times.length, rounds * 2);
  const results = [];
  let previous;
  for (let round = 1; round <= rounds; round++) {
    const cargo = path.join(out, `cargo-mutants-${round}`, "mutants.out");
    const ours = path.join(out, `supercov-${round}`);
    const { ids, ...report } = checkRound({
      times: times.filter(t => t.round === round),
      plan: JSON.parse(read(path.join(cargo, "mutants.json"))),
      cargo: JSON.parse(read(path.join(cargo, "outcomes.json"))),
      command: JSON.parse(read(path.join(ours, "strong.json"))),
      rows: lines(path.join(ours, "mutants.jsonl")),
    }, previous);
    previous = ids;
    results.push({ round, ...report });
  }
  return results;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const out = process.argv[2];
  const results = verify(out, Number(process.argv[3]));
  writeFileSync(path.join(out, "agreement.json"), JSON.stringify(results, null, 2) + "\n");
  for (const result of results) {
    const { round, matched, agree, soundnessViolations, viabilityDisagreements, weak } = result;
    console.log(`round ${round}: ${agree}/${matched} agree, ${viabilityDisagreements.length} build differences, ${soundnessViolations.length} strong and ${weak.violations.length} weak conflicts`);
    if (result.onlyCargoMutants.length || result.onlySupercov.length)
      console.log(`round ${round}: ${result.onlyCargoMutants.length} only in cargo-mutants, ${result.onlySupercov.length} only in Supercov`);
    if (failed(result)) process.exitCode = 1;
  }
}
