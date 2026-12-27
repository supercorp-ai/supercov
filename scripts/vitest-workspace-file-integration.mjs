#!/usr/bin/env node
// Vitest 2 and 3 find their projects in a file beside the configuration
// (`vitest.workspace.ts`), which 4 has no more. Each project's tests run with
// its own settings under Supercov as they do without it, and are told apart.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const repository = resolve(import.meta.dirname, "..");
const { version } = JSON.parse(readFileSync(join(repository, "node_modules/vitest/package.json"), "utf8"));
if (Number(version.split(".")[0]) >= 4) {
  console.log(`[vitest-workspace-file] Vitest ${version} has no such file`);
  process.exit(0);
}
const binary =
  process.env.SUPERCOV_BINARY ??
  join(repository, `target/debug/supercov${process.platform === "win32" ? ".exe" : ""}`);
const root = mkdtempSync(join(tmpdir(), "supercov-vitest-workspace-"));
const run = (program, args) => {
  const { status, stdout, stderr } = spawnSync(program, args, { cwd: root, encoding: "utf8" });
  return { status, stdout, said: `${stdout}${stderr}` };
};
const configured = (test) =>
  `import { defineConfig } from "vitest/config";\nexport default defineConfig(${JSON.stringify({ test })});\n`;
const files = {
  "package.json": JSON.stringify({ name: "projects", private: true, type: "module" }),
  "vitest.config.ts": configured({}),
  "vitest.workspace.ts":
    'import { defineWorkspace } from "vitest/config";\nexport default defineWorkspace(["./vitest.one.config.ts", "./vitest.two.config.ts"]);\n',
  "src/sign.ts": "export const sign = (x: number) => {\n  if (x > 0) return 1;\n  return -1;\n};\n",
};
for (const [name, given, wanted] of [["one", 3, 1], ["two", -3, -1]]) {
  files[`vitest.${name}.config.ts`] = configured({ name, include: [`${name}/*.test.ts`], env: { KIND: name } });
  files[`${name}/sign.test.ts`] =
    `import { expect, test } from "vitest";\nimport { sign } from "../src/sign";\ntest("${name}", () => {\n  expect(process.env.KIND).toBe("${name}");\n  expect(sign(${given})).toBe(${wanted});\n});\n`;
}
for (const [name, text] of Object.entries(files)) {
  mkdirSync(join(root, name, ".."), { recursive: true });
  writeFileSync(join(root, name), text);
}
symlinkSync(join(repository, "node_modules"), join(root, "node_modules"), "junction");
const npx = process.platform === "win32" ? "npx.cmd" : "npx";
for (const [arguments_, lines] of [
  [[], { 2: ["one", "two"], 3: ["two"] }],
  [["--project", "one"], { 2: ["one"], 3: [] }],
]) {
  const command = ["vitest", "run", ...arguments_];
  const plain = run(npx, command);
  assert.equal(plain.status, 0, plain.said);
  const measured = run(binary, ["--", "npx", ...command]);
  assert.equal(measured.status, 0, measured.said);
  for (const [line, tests] of Object.entries(lines)) {
    const { said } = run(binary, ["runs", "latest", "line", `src/sign.ts:${line}`]);
    for (const name of ["one", "two"])
      assert.equal(said.includes(`${name}/sign.test.ts`), tests.includes(name), `${command.join(" ")}, line ${line}:\n${said}`);
  }
}
rmSync(root, { recursive: true, force: true });
console.log(`[vitest-workspace-file] Vitest ${version}: each project's tests ran with its settings`);
