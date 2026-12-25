import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";

const require = createRequire(import.meta.url);
const tsc = join(dirname(require.resolve("typescript/package.json")), "bin", "tsc");
const entry = new URL("../../runtime/javascript/runnerEntry.cjs", import.meta.url);
const preload = `data:text/javascript,${encodeURIComponent(
    `import { adaptRunnerEntry } from ${JSON.stringify(entry.href)}; await adaptRunnerEntry(process.argv[1].replaceAll("\\\\", "/"));`,
)}`;

test("tsc emits switched TypeScript and still checks the measured build", () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-tsc-strong-"));
    try {
        writeFileSync(join(root, "bad.ts"), "const count: number = 'text';\n");
        const compile = (strong, ...options) => spawnSync(process.execPath, [
            "--import", preload, tsc, "--strict", "--skipLibCheck", "--noEmitOnError", ...options, "bad.ts",
        ], {
            cwd: root,
            encoding: "utf8",
            env: { ...process.env, SUPERCOV_STRONG: strong },
        });
        const measured = compile("");
        assert.equal(measured.status, 1, measured.stdout + measured.stderr);
        assert.match(measured.stdout, /TS2322/);
        assert.equal(existsSync(join(root, "bad.js")), false);
        const explicit = compile("1", "--noCheck", "false");
        assert.equal(explicit.status, 1, explicit.stdout + explicit.stderr);
        assert.equal(existsSync(join(root, "bad.js")), false);
        const switched = compile("1");
        assert.equal(switched.status, 0, switched.stdout + switched.stderr);
        assert.equal(existsSync(join(root, "bad.js")), true);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});
