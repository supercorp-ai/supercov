import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

test("Vitest sets the longest test timeout even with more file copies than fit in a call", (t) => {
    const root = mkdtempSync(join(tmpdir(), "supercov-plan-"));
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const files = Array.from({ length: 400 }, (_, i) => i + ".test.js");
    const tests = files.map((file, i) => ({ file, id: "vitest:" + i, durationMs: i === 399 ? 40_000 : 1 }));
    const mutants = Array.from({ length: 350 }, (_, i) => ({ id: "m" + i, candidates: [], wholeFiles: files }));
    mkdirSync(join(root, ".supercov/frontend-evidence"), { recursive: true });
    writeFileSync(join(root, ".supercov/frontend-evidence/mutants.json"), JSON.stringify({
        files: { "src.js": mutants.map(({ id }) => ({ id })) },
    }));
    writeFileSync(join(root, "plan.json"), JSON.stringify({ tests, mutants }));
    // The reporter installs a process-wide fork hook. Keep it in a child
    // and leave all slots unclaimed to exercise the scheduler alone.
    const reporter = new URL("../../runtime/javascript/vitestStrongReporter.mjs", import.meta.url);
    const child = spawnSync(process.execPath, ["--input-type=module", "-e", `
        import Reporter from "${reporter.href}";
        import { resolve } from "node:path";
        const vitest = {
            config: { root: process.cwd(), maxWorkers: 2 },
            projects: [], version: "4.0.0", async runFiles() {},
        };
        new Reporter().onInit(vitest);
        await vitest.runFiles(${JSON.stringify(files)}.map(file => resolve(file)));
        console.log(vitest.config.testTimeout);
    `], {
        cwd: root, encoding: "utf8",
        env: { ...process.env, SUPERCOV_STRONG_PLAN: "plan.json", SUPERCOV_STRONG_RESULTS: "results" },
    });
    assert.equal(child.status, 0, child.stderr);
    assert.equal(Number(child.stdout), 130_000);
    const records = readFileSync(join(root, "results"), "utf8").trim().split("\n").map(JSON.parse);
    assert.equal(records.filter(record => record.status === "error").length, mutants.length);
    assert.equal(records.at(-1).summary, true);
});
