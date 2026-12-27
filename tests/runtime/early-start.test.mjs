import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { closeSync, mkdtempSync, openSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";

const runtime = resolve(import.meta.dirname, "../../runtime");

// Supercov's end of the pipe closed with nothing said: it died while the
// process it had started early waited.
for (const [language, program, options, variables] of [
  ["Python", "python3", ["-c", "print('ran')"], { PYTHONPATH: join(runtime, "python") }],
  ["Ruby", "ruby", ["-e", "puts 'ran'"], { RUBYOPT: `-r${join(runtime, "ruby/supercov_runtime.rb")}` }],
]) {
  const missing = process.platform === "win32" || spawnSync(program, ["-e", "0"]).error;
  test(`${language} ends quietly when the run it waits for is gone`, { skip: missing && `no ${language}` }, () => {
    const evidence = mkdtempSync(join(tmpdir(), "supercov-early-"));
    const gate = openSync("/dev/null", "r");
    const names = { Python: "PYTHON", Ruby: "RUBY" }[language];
    const ended = spawnSync(program, options, {
      encoding: "utf8",
      env: {
        ...process.env,
        ...variables,
        [`SUPERCOV_${names}_PLAN`]: join(evidence, "plan"),
        [`SUPERCOV_${names}_EVIDENCE_DIR`]: evidence,
        PYTHONDONTWRITEBYTECODE: "1",
        SUPERCOV_GATE: "3",
        SUPERCOV_RUN_ID: "run_1",
      },
      stdio: ["ignore", "pipe", "pipe", gate],
    });
    closeSync(gate);
    rmSync(evidence, { recursive: true });
    assert.deepEqual([ended.status, ended.stdout, ended.stderr], [1, "", ""]);
  });
}
