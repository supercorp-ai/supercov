// Join the two reports of each timed round. The plain replay needs every
// disputed edit once, even when only an early round disagreed.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const [module, folder, count] = process.argv.slice(2);
assert.ok(module && folder && Number.isSafeInteger(+count) && +count > 0);
const read = (file) => JSON.parse(readFileSync(file, "utf8"));
const answers = { supercov: [], gremlins: [] };
const rounds = [];
const replay = new Map();
for (let round = 1; round <= +count; round++) {
  const pair = join(folder, String(round));
  const ours = join(pair, "supercov.json");
  const theirs = join(pair, "gremlins.json");
  const { data } = read(join(pair, "summary.json"));
  const tests = data.testOutcomes;
  assert.ok(data.valid && data.stale === false && data.testExitCode === 0);
  assert.equal(data.measurement.evidenceCorruptions, 0);
  assert.ok(tests.passed > 0);
  for (const key of ["failed", "flaky", "unknown", "unstarted", "interrupted", "timedOut"]) assert.equal(tests[key], 0);
  if (round > 1) assert.deepEqual(tests, rounds[0].tests, "test outcomes changed");

  const result = spawnSync(process.execPath, [
    join(import.meta.dirname, "gremlins-compare.mjs"), module, theirs, "--supercov", ours, "--json",
  ], { encoding: "utf8" });
  if (result.error) throw result.error;
  if (result.stderr) process.stderr.write(result.stderr);
  const comparison = JSON.parse(result.stdout);
  // Exit 1 signals a disagreement only when the report says so.
  assert.equal(result.status, comparison.disagreements.soundness ? 1 : 0);
  rounds.push({ round, tests, ...comparison });
  for (const entry of comparison.list) {
    if (!entry.id || !["soundness", "other"].includes(entry.kind)) continue;
    if (!replay.has(entry.id)) replay.set(entry.id, { ...entry, disputes: [] });
    replay.get(entry.id).disputes.push({ round, gremlins: entry.gremlins, supercov: entry.supercov });
  }

  const strong = read(ours);
  assert.equal(strong.run, data.run);
  answers.supercov.push(Object.fromEntries(Object.entries(strong.mutants).map(([id, verdict]) => [id, verdict.status])));
  answers.gremlins.push(Object.fromEntries(read(theirs).files.flatMap((file) => file.mutations.map((m) =>
    [`${file.file_name}:${m.line}:${m.column} ${m.type}`, m.status]))));
}

function changes(rows) {
  const edits = Object.keys(rows[0]).sort();
  for (const row of rows) assert.deepEqual(Object.keys(row).sort(), edits, "mutation set changed");
  return edits.flatMap((edit) => {
    const statuses = rows.map((row) => row[edit]);
    return new Set(statuses).size > 1 ? [{ edit, statuses }] : [];
  });
}
const changed = { supercov: changes(answers.supercov), gremlins: changes(answers.gremlins) };
// Even two matching reports can both detect an edit in one round and
// both miss it in the next. Replay those edits too, once per source span.
for (const { edit: id, statuses } of changed.supercov) {
  if (!replay.has(id)) replay.set(id, { id, kind: "variable", statuses, disputes: [] });
}
console.log(JSON.stringify({ rounds, changed, list: [...replay.values()] }, null, 2));
