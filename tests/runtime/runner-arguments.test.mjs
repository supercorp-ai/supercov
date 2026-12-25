import assert from "node:assert/strict";
import { createRequire } from "node:module";
import test from "node:test";

const { useGeneratedPlaywrightConfig } = createRequire(import.meta.url)("../../runtime/javascript/playwrightEntry.cjs");

// Jest's and Vitest's command lines are tested through the CLI
// (`a_runner_given_operands_after_two_dashes_has_its_tests_attributed`):
// Playwright finds a project's configuration without Supercov's as well, and
// says nothing of one it did not read.
test("the run's Playwright configuration goes before a command's `--`", async (t) => {
  const { argv } = process;
  t.after(() => { process.argv = argv; });
  for (const [given, read] of [
    [["test", "a.spec.js"], ["test", "a.spec.js", "--config", "run.mjs"]],
    [["test", "-c", "own.mjs", "--", "a", "--config=b"], ["test", "--config", "run.mjs", "--", "a", "--config=b"]],
  ]) {
    process.argv = ["node", "playwright", ...given];
    await useGeneratedPlaywrightConfig("run.mjs");
    assert.deepEqual(process.argv.slice(2), read);
  }
});
