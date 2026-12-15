import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { spawnSync } from "node:child_process";

const root = mkdtempSync(resolve(tmpdir(), "supercov-watchdog-"));
const rustBinary =
  process.env.SUPERCOV_BINARY ??
  resolve(
  "target/debug",
  `supercov${process.platform === "win32" ? ".exe" : ""}`,
);
try {
  mkdirSync(resolve(root, "src"));
  writeFileSync(
    resolve(root, "package.json"),
    `${JSON.stringify({ name: "watchdog-fixture", type: "module" })}\n`,
  );
  writeFileSync(resolve(root, "src/index.js"), "export const value = 1;\n");
  const sourceBefore = readFileSync(resolve(root, "src/index.js"), "utf8");
  const run = (script, deadline) => spawnSync(
    process.execPath,
    [
      resolve("bin/supercov.js"),
      "--",
      process.execPath,
      "-e",
      script,
    ],
    {
      cwd: root,
      encoding: "utf8",
      env: {
        ...process.env,
        SUPERCOV_RUST_BINARY: rustBinary,
        SUPERCOV_VERBOSE: "1",
        SUPERCOV_DIAGNOSTIC_INTERVAL_MS: "50",
        SUPERCOV_COMMAND_TIMEOUT_MS: String(deadline),
      },
      timeout: 30_000,
    },
  );
  // The watchdog starts before Node loads the preload. On a busy runner
  // the command can time out before Node has even installed its reporter.
  // Let the first real report release the fixture's only referenced timer.
  if (process.platform !== "win32") {
    const report = run(`
      const hold = setInterval(() => {}, 1000);
      const log = console.error;
      console.error = (...args) => {
        log(...args);
        if (String(args[0]).startsWith("[supercov:active-resources] ")) clearInterval(hold);
      };
    `, 15_000);
    const line = report.stderr.split("\n").find(row => row.startsWith("[supercov:active-resources] "));
    if (report.status !== 0 || !line)
      throw new Error(`missing Node active-resource report:\n${report.stderr}`);
    const { resources } = JSON.parse(line.slice(line.indexOf("{")));
    if (!(resources.Timeout > 0))
      throw new Error(`expected the fixture timer in the resource report: ${line}`);
  }
  const result = run("setInterval(() => {}, 1000)", 220);
  if (result.status !== 124)
    throw new Error(
      `expected timeout exit 124, received ${result.status ?? result.signal}:\n${result.stderr}`,
    );
  if (!result.stderr.includes("command still running after"))
    throw new Error(`missing periodic process diagnostic:\n${result.stderr}`);
  if (!result.stderr.includes("command exceeded SUPERCOV_COMMAND_TIMEOUT_MS=220"))
    throw new Error(`missing explicit timeout diagnostic:\n${result.stderr}`);
  if (readFileSync(resolve(root, "src/index.js"), "utf8") !== sourceBefore)
    throw new Error("watchdog coverage run modified project source");
  console.log(
    "[watchdog] periodic process tree, Node active resources, explicit timeout, exit 124, unchanged source",
  );
} finally {
  rmSync(root, { recursive: true, force: true });
}
