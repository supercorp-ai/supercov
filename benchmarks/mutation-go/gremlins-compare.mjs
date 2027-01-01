#!/usr/bin/env node
// Compares a Go strong pass's verdicts with Gremlins' on the same module.
//
//   node benchmarks/mutation-go/gremlins-compare.mjs <module dir> <gremlins report.json> [--supercov strong-mutation.json] [--json]
//
// Gremlins is run with every test per mutant and the mutators Supercov
// lists:
//
//   gremlins unleash --integration --coverpkg ./... --invert-assignments \
//     --invert-logical --invert-loopctrl --remove-self-assignments -o report.json .
//
// Supercov's verdicts are read from the module's latest run
// (`.supercov/runs/<id>/strong-mutation.json`). A mutant is joined by its
// file, its token's line and byte column, and its Gremlins mutator. Check
// the complete source token and replacement before counting a match.
//
// A disagreement is listed with its kind:
//
//   soundness   Gremlins killed (or timed out) and Supercov says survived or
//               no-coverage, or the reverse: Gremlins says LIVED and
//               Supercov killed it.
//   unviable    Supercov says the mutant does not compile; Gremlins counts a
//               build that fails (exit 1) as KILLED.
//   uncovered   Gremlins says NOT COVERED (its coverage profile has no block
//               there, as for a constant declaration) and Supercov ran it.
//   other       anything else (error, timeout against kill).
//
// Exit 1 when there is a soundness disagreement.

import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

const [moduleArgument, reportArgument, ...flags] = process.argv.slice(2);
if (!moduleArgument || !reportArgument) {
  console.error("usage: gremlins-compare.mjs <module dir> <gremlins report.json> [--supercov strong-mutation.json] [--json]");
  process.exit(2);
}
const module = resolve(moduleArgument);
const report = JSON.parse(readFileSync(reportArgument, "utf8"));
const paired = flags.indexOf("--supercov");
const strong = paired < 0 ? latestReport() : flags[paired + 1];
const { run, mutants: verdicts } = JSON.parse(readFileSync(strong, "utf8"));
if (!run || !Object.keys(verdicts).length) throw new Error("empty Supercov report");

function latestReport() {
  const runs = join(module, ".supercov/runs");
  const latest = readdirSync(runs)
    .filter((name) => name.startsWith("run_"))
    .map((name) => ({ name, at: statSync(join(runs, name)).mtimeMs }))
    .filter(({ name }) => {
      try {
        statSync(join(runs, name, "strong-mutation.json"));
        return true;
      } catch {
        return false;
      }
    })
    .sort((a, b) => b.at - a.at)[0];
  if (!latest) {
    console.error(`no run with strong verdicts under ${runs}`);
    process.exit(2);
  }
  return join(runs, latest.name, "strong-mutation.json");
}

// Gremlins reports a position and a mutator name, without the replacement.
// Resolve both against the same checkout using the operators of the version
// pinned in corpus.sh (0.6.0, internal/engine/mappings.go). In particular
// two mutations of the very same comparison have different replacements.
const arithmetic = { "+": "-", "-": "+", "*": "/", "/": "*", "%": "*" };
const bitwise = { "&": "|", "|": "&", "^": "&", "&^": "&", "<<": ">>", ">>": "<<" };
const assignments = (operators) => Object.fromEntries(
  Object.entries(operators).map(([from, to]) => [from + "=", to + "="]),
);
const replacements = {
  ARITHMETIC_BASE: arithmetic,
  CONDITIONALS_BOUNDARY: { "<": "<=", "<=": "<", ">": ">=", ">=": ">" },
  CONDITIONALS_NEGATION: { "==": "!=", "!=": "==", "<": ">=", ">=": "<", ">": "<=", "<=": ">" },
  INCREMENT_DECREMENT: { "++": "--", "--": "++" },
  // Gremlins maps %= to itself.
  INVERT_ASSIGNMENTS: { ...assignments(arithmetic), "%=": "%=" },
  INVERT_BITWISE: bitwise,
  INVERT_BWASSIGN: assignments(bitwise),
  INVERT_LOGICAL: { "&&": "||", "||": "&&" },
  INVERT_LOOPCTRL: { break: "continue", continue: "break" },
  INVERT_NEGATIVES: { "-": "+" },
  REMOVE_SELF_ASSIGNMENTS: Object.fromEntries(Object.keys({ ...arithmetic, ...bitwise }).map((op) => [op + "=", "="])),
};

// Match the longest operator. For example, a span containing only the
// first byte of <<= must not pass as a mutation of <.
const tokens = [...new Set(Object.values(replacements).flatMap(Object.keys))].sort((a, b) => b.length - a.length);
const sources = new Map();
function tokenAt(file, line, column) {
  if (!sources.has(file)) {
    const lines = readFileSync(join(module, file), "utf8").split("\n");
    sources.set(file, lines.map((s) => Buffer.from(s)));
  }
  const text = sources.get(file)[line - 1]?.subarray(column - 1).toString();
  if (!text || column < 1 || text.startsWith("<-")) return;
  if (/^(break|continue)[\p{L}\p{Nd}_]/u.test(text)) return;
  return tokens.find((op) => text.startsWith(op));
}

function gremlinsType(mutator, token, replacement) {
  switch (mutator) {
    case "ArithmeticOperator":
    case "UnaryOperator":
      return "ARITHMETIC_BASE";
    case "AssignmentOperator":
      return replacement === "=" ? "REMOVE_SELF_ASSIGNMENTS" : "INVERT_ASSIGNMENTS";
    case "EqualityOperator":
      return replacements.CONDITIONALS_BOUNDARY[token] === replacement
        ? "CONDITIONALS_BOUNDARY"
        : "CONDITIONALS_NEGATION";
    case "LogicalOperator":
      return "INVERT_LOGICAL";
    case "UpdateOperator":
      return "INCREMENT_DECREMENT";
    default:
      return mutator;
  }
}

const ours = new Map();
for (const [id, verdict] of Object.entries(verdicts)) {
  if (!["killed", "timeout", "survived", "unviable", "no-coverage", "error"].includes(verdict.status)) {
    throw new Error(`unrecognized Supercov status for ${id}: ${verdict.status}`);
  }
  const match = id.match(/^(.*):(\d+):(\d+)-(\d+):(\d+):([A-Za-z_]+):(.*)$/);
  if (!match) throw new Error(`unrecognized mutation: ${id}`);
  const [, file, line, column, endLine, endColumn, mutator, replacement] = match;
  const token = tokenAt(file, +line, +column);
  const type = gremlinsType(mutator, token, replacement);
  if (!token || line !== endLine || +endColumn !== +column + token.length || replacements[type]?.[token] !== replacement) {
    throw new Error(`edit does not match the Go source and Gremlins operator: ${id}`);
  }
  const key = `${file}:${line}:${column} ${type}`;
  if (ours.has(key)) throw new Error(`ambiguous Supercov edit: ${key}`);
  ours.set(key, { id, ...verdict });
}

const theirs = new Map();
for (const file of report.files) {
  for (const mutation of file.mutations) {
    const key = `${file.file_name}:${mutation.line}:${mutation.column} ${mutation.type}`;
    if (!["KILLED", "TIMED OUT", "LIVED", "NOT COVERED", "NOT VIABLE"].includes(mutation.status)) {
      throw new Error(`unrecognized Gremlins status for ${key}: ${mutation.status}`);
    }
    if (theirs.has(key)) throw new Error(`ambiguous Gremlins edit: ${key}`);
    theirs.set(key, mutation.status);
  }
}

const detected = (status) => status === "killed" || status === "timeout";
const counts = {};
const disagreements = [];
let matched = 0;
for (const [key, status] of theirs) {
  const verdict = ours.get(key);
  if (!verdict) {
    disagreements.push({ key, kind: "only-gremlins", gremlins: status });
    continue;
  }
  matched += 1;
  const pair = `${status} / ${verdict.status}`;
  counts[pair] = (counts[pair] ?? 0) + 1;
  const gremlinsDetected = status === "KILLED" || status === "TIMED OUT";
  let kind = null;
  if (verdict.status === "unviable") {
    if (status !== "NOT VIABLE") kind = "unviable";
  } else if (status === "NOT COVERED") {
    if (verdict.status !== "no-coverage" && verdict.status !== "survived") kind = "uncovered";
  } else if (verdict.status === "error") {
    kind = "other";
  } else if (gremlinsDetected && !detected(verdict.status)) {
    kind = "soundness";
  } else if (status === "LIVED" && detected(verdict.status)) {
    kind = "soundness";
  } else if (status === "NOT VIABLE") {
    kind = "other";
  }
  if (kind) {
    disagreements.push({
      key,
      id: verdict.id,
      kind,
      gremlins: status,
      supercov: verdict.status,
      killedBy: verdict.killedBy ?? null,
      reason: verdict.reason ?? null,
    });
  }
}
for (const key of ours.keys()) {
  if (!theirs.has(key)) disagreements.push({ key, kind: "only-supercov", supercov: ours.get(key).status });
}
const byKind = {};
for (const { kind } of disagreements) byKind[kind] = (byKind[kind] ?? 0) + 1;
if (!matched) throw new Error("no shared mutations");
const result = { run, matched, counts, disagreements: byKind, list: disagreements };
if (flags.includes("--json")) {
  console.log(JSON.stringify(result, null, 2));
} else {
  console.log(`run ${run}: ${matched} mutants joined`);
  for (const [pair, count] of Object.entries(counts).sort()) console.log(`  ${pair.padEnd(28)} ${count}`);
  console.log("disagreements:", JSON.stringify(byKind));
  for (const entry of disagreements.filter((entry) => entry.kind === "soundness" || entry.kind === "other")) {
    console.log(`  ${entry.kind}: ${entry.key}  gremlins ${entry.gremlins}  supercov ${entry.supercov}${entry.killedBy ? ` by ${entry.killedBy}` : ""}${entry.reason ? ` (${entry.reason})` : ""}`);
  }
}
process.exit(disagreements.some((entry) => entry.kind === "soundness") ? 1 : 0);
