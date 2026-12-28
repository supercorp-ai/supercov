import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { closeSync, mkdtempSync, openSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";

const runtime = resolve(import.meta.dirname, "../../runtime/python");

// Supercov's end of the pipe closed with nothing said: it died while the
// process it had started early waited.
const missing = process.platform === "win32" || spawnSync("python3", ["-c", "0"]).error;
test("Python ends quietly when the run it waits for is gone", { skip: missing && "no Python" }, () => {
  const evidence = mkdtempSync(join(tmpdir(), "supercov-early-"));
  const gate = openSync("/dev/null", "r");
  const ended = spawnSync("python3", ["-c", "print('ran')"], {
    encoding: "utf8",
    env: {
      ...process.env,
      PYTHONPATH: runtime,
      PYTHONDONTWRITEBYTECODE: "1",
      SUPERCOV_PYTHON_PLAN: join(evidence, "plan"),
      SUPERCOV_PYTHON_EVIDENCE_DIR: evidence,
      SUPERCOV_GATE: "3",
      SUPERCOV_RUN_ID: "run_1",
    },
    stdio: ["ignore", "pipe", "pipe", gate],
  });
  closeSync(gate);
  rmSync(evidence, { recursive: true });
  assert.deepEqual([ended.status, ended.stdout, ended.stderr], [1, "", ""]);
});
