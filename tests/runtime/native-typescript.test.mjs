// From version 7 on TypeScript's commands only start a native program. In a run
// they start Supercov's for it, which has the compiler read each file as its
// author wrote it (native_typescript.rs).
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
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

const root = realpathSync(mkdtempSync(join(tmpdir(), "supercov-native-typescript-")));
test.after(() => rmSync(root, { recursive: true, force: true }));
const write = (file, text) => {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    writeFileSync(join(root, file), text);
    return join(root, file);
};
write("package.json", "{}");
write("right.ts", "export const count: number = 1;\n");
// Node is Supercov's program here: this is what `__typescript` names to it.
write("__typescript", "console.log(JSON.stringify(process.argv.slice(2)));\nprocess.exitCode = 3;\n");

/** How `command` ends in a run, and what it started, if Supercov's program did. */
function started(command, args, env = {}) {
    const { SUPERCOV_STRONG, SUPERCOV_CONTAINER, SUPERCOV_EXECUTABLE, ...outside } = process.env;
    const ran = spawnSync(process.execPath, ["--import", preload, command, ...args], {
        cwd: root,
        encoding: "utf8",
        env: { ...outside, SUPERCOV_EXECUTABLE: process.execPath, ...env },
    });
    const line = ran.stdout.split("\n").find((text) => text.startsWith("["));
    return { status: ran.status, started: line && JSON.parse(line), said: ran.stdout + ran.stderr };
}

/** A package that has a compiler as `@typescript/native-preview` has one. */
function compiler(name, version, bin) {
    const directory = `node_modules/${name}`;
    write(`${directory}/package.json`, JSON.stringify({ name, version, type: "module" }));
    write(`${directory}/lib/${bin}.js`, [
        'import { execFileSync } from "node:child_process";',
        'try { execFileSync("/no/such/compiler", process.argv.slice(2), { stdio: "inherit" }); }',
        "catch (error) { process.exitCode = error.status ?? 70; }",
        "",
    ].join("\n"));
    return write(`${directory}/bin/${bin}`, `#!/usr/bin/env node\nimport "../lib/${bin}.js";\n`);
}

test("the native compiler is started by Supercov's program, with what it is given", () => {
    const measured = started(tsc, ["-p", ".", "--noEmit"]);
    assert.equal(measured.status, 3, measured.said);
    const [program, ...given] = measured.started;
    assert.match(program.replaceAll("\\", "/"), /\/lib\/tsc(?:\.exe)?$/);
    assert.deepEqual(given, ["-p", ".", "--noEmit"]);
    // With every mutant behind a switch it only has to put out code.
    assert.deepEqual(started(tsc, ["-b"], { SUPERCOV_STRONG: "1" }).started.slice(1), ["-b", "--noCheck"]);
});

test("where Supercov's program cannot be, the compiler runs as it is", () => {
    for (const env of [
        { SUPERCOV_EXECUTABLE: "" },
        { SUPERCOV_EXECUTABLE: join(root, "gone") },
        { SUPERCOV_CONTAINER: "1" },
    ]) {
        const ran = started(tsc, ["--ignoreConfig", "--noEmit", "--types", "", "right.ts"], env);
        assert.equal(ran.status, 0, ran.said);
        assert.equal(ran.started, undefined);
    }
});

test("so are the previews of it, and no other compiler is", () => {
    const preview = compiler("@typescript/native-preview", "7.0.0-dev.20260707.2", "tsgo");
    assert.deepEqual(started(preview, ["-p", "."]), {
        status: 3,
        started: ["/no/such/compiler", "-p", "."],
        said: '["/no/such/compiler","-p","."]\n',
    });
    for (const [name, version, bin] of [
        ["@typescript/typescript6", "6.0.2", "tsc6"],
        ["another", "7.0.0", "tsc"],
        ["typescript", "next", "tsc"],
    ])
        assert.equal(started(compiler(name, version, bin), ["-p", "."]).status, 70, name);
});
