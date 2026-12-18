// Skills can be installed standalone, and a slash command can run without
// loading either skill. Each entry point needs the full consent instructions.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test from "node:test";

const root = resolve(import.meta.dirname, "../../plugins/supercov");

test("all remote scan entry points require the same repository consent before running", () => {
  let policy;
  for (const path of [
    "skills/supercov/SKILL.md",
    "skills/supercov-security/SKILL.md",
    "commands/quality.md",
    "commands/security.md",
    "commands/review.md",
  ]) {
    const text = readFileSync(resolve(root, path), "utf8").replaceAll("\r\n", "\n");
    const start = text.indexOf("**Before running a remote scan**");
    const end = text.indexOf("\nWith permission,");
    const scan = text.search(/npx supercov (quality|security)\b/);
    assert.ok(start >= 0 && start < end && end < scan, path);
    const instructions = text.slice(start, end);
    policy ??= instructions;
    assert.equal(instructions, policy, path);
    assert.doesNotMatch(text, /has opted in|without asking again|git config --/i, path);
    assert.doesNotMatch(text, /api\.typesafe\.ai|TYPESAFE_BASE_URL/i, path);
  }
  assert.match(policy, /ask once per repository/);
  assert.match(policy, /source file paths and contents or patches/);
  assert.match(policy, /actual destination host.*local endpoint override/);
  assert.match(policy, /Name the repository and the host in the question/);
  assert.match(policy, /cannot verify the host, skip the remote scan/);
  assert.match(policy, /Wait for an explicit yes/);
  assert.match(policy, /same repository, destination and scope/);
  assert.match(policy, /destination or scope changes, ask again/);
  assert.match(policy, /skip the remote commands/);
});
