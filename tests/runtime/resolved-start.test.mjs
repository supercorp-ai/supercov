import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import * as Module from "node:module";
import { fileURLToPath } from "node:url";

const runtime = new URL("../../runtime/javascript/", import.meta.url);
const preload = fileURLToPath(new URL("v8CoverageHook.cjs", runtime));
const register = new URL("register.mjs", runtime).href;
const hooks = new URL("moduleHooks.cjs", runtime).href;

// A worker of Vitest's: it starts (imports the package `tool`, which imports
// `./part.js`, `dep` and a built-in), gets to its test file, then imports
// `late` through a dependency.
function worker(root, notes, ...options) {
    const child = spawnSync(process.execPath, ["--require", preload, ...options, "--import", register, "worker.mjs"], {
        cwd: root,
        env: { ...process.env, SUPERCOV_PROJECT_ROOT: root, NOTES: notes, NODE_OPTIONS: "" },
        encoding: "utf8",
    });
    assert.equal(child.status, 0, child.stderr);
    return child.stdout.trim();
}

test("a worker reads where the first one found its modules, up to its test file", { skip: typeof Module.registerHooks !== "function" }, () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-resolved-start-"));
    try {
        const write = (path, text) => {
            mkdirSync(join(root, path, ".."), { recursive: true });
            writeFileSync(join(root, path), text);
        };
        write("package.json", '{"type":"module"}');
        write("node_modules/tool/package.json", '{"type":"module","exports":{".":"./index.js"}}');
        write("node_modules/tool/index.js", 'import { basename } from "node:path"; import { part } from "./part.js"; import { dep } from "dep"; export const value = [basename("a/part"), part, dep].join(); export const late = async () => (await import("late")).late;');
        write("node_modules/tool/part.js", 'export const part = "part";');
        for (const [name, value] of [["dep", "dep"], ["late", "late"]]) {
            write(`node_modules/${name}/package.json`, '{"type":"module","exports":"./a.js"}');
            write(`node_modules/${name}/a.js`, `export const ${name} = "${value}";`);
            write(`node_modules/${name}/b.js`, `export const ${name} = "other ${value}";`);
        }
        write("own.mjs", 'export const own = "own";');
        const resolve = "(specifier, context, next) => next(specifier, context)";
        write("loader.mjs", `export const resolve = ${resolve};`);
        write("hooks.cjs", `require("node:module").registerHooks({ resolve: ${resolve} });`);
        write("worker.mjs", `
            import { rememberStart } from "${hooks}";
            rememberStart(process.env.NOTES);
            const { value, late } = await import("tool");
            const { own } = await import("./own.mjs");
            const ended = Symbol.for("supercov.resolvedStart");
            process[ended]?.();
            console.log(value, own, await late(), process[ended]);
        `);
        const notes = join(root, "made", "notes");
        assert.equal(worker(root, notes), "part,part,dep own late undefined");
        const noted = readFileSync(notes, "utf8");
        // The dependencies' own imports, and nothing of the project's or of
        // what the test file loads.
        const found = Object.assign({}, ...Object.values(JSON.parse(noted).found));
        assert.deepEqual(Object.keys(found).sort(), ["./part.js", "dep", "node:path"]);

        // What the notes say is where the next worker loads from; what its
        // test file loads Node finds.
        writeFileSync(notes, noted.replace("dep/a.js", "dep/b.js"));
        write("node_modules/late/package.json", '{"type":"module","exports":"./b.js"}');
        assert.equal(worker(root, notes), "part,part,other dep own other late undefined");

        // Node finds all of it in a worker with other options than the first
        // one's, and where the notes can be neither read nor written.
        const asNode = "part,part,dep own other late undefined";
        assert.equal(worker(root, notes, "--no-warnings"), asNode);
        assert.equal(worker(root, join(root, "package.json", "notes")), asNode);
        // It does with module hooks of the program's own, which are asked for
        // each, and with a loader of its own.
        const others = join(root, "others");
        const hooked = ["--require", join(root, "hooks.cjs")];
        assert.equal(worker(root, others, ...hooked), asNode);
        assert.deepEqual(JSON.parse(readFileSync(others, "utf8")).found, {});
        rmSync(others);
        assert.equal(worker(root, others, "--no-warnings", "--experimental-loader", "./loader.mjs"), asNode);
        assert.throws(() => readFileSync(others), { code: "ENOENT" });
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});
