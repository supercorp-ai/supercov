import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import * as Module from "node:module";

const register = new URL("../../runtime/javascript/register.mjs", import.meta.url).href;
const loader = new URL("../../runtime/javascript/resolve-loader.mjs", import.meta.url).href;

// A worker of a strong pass: it starts (imports the package `tool`, which
// imports `./part.js`, `dep` and a built-in), takes its assignment, then
// imports `late` through a dependency.
function worker(root, notes) {
    const child = spawnSync(process.execPath, ["--import", register, "worker.mjs"], {
        cwd: root,
        env: { ...process.env, SUPERCOV_PROJECT_ROOT: root, NOTES: notes, NODE_OPTIONS: "" },
        encoding: "utf8",
    });
    assert.equal(child.status, 0, child.stderr);
    return child.stdout.trim();
}

test("a worker started ahead reads where the first one found its modules, up to its assignment", { skip: typeof Module.registerHooks !== "function" }, () => {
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
        write("worker.mjs", `
            import { rememberStart } from "${loader}";
            rememberStart(process.env.NOTES);
            const { value, late } = await import("tool");
            const { own } = await import("./own.mjs");
            globalThis[Symbol.for("supercov.resolvedStart")]();
            console.log(value, own, await late(), globalThis[Symbol.for("supercov.resolvedStart")]);
        `);
        const notes = join(root, "notes");
        assert.equal(worker(root, notes), "part,part,dep own late undefined");
        const noted = readFileSync(notes, "utf8");
        // The dependencies' own imports, and nothing of the project's or
        // after the assignment.
        const found = Object.assign({}, ...Object.values(JSON.parse(noted)));
        assert.deepEqual(Object.keys(found).sort(), ["./part.js", "dep", "node:path"]);

        // What the notes say is where the next worker loads from; what comes
        // after its assignment Node finds.
        writeFileSync(notes, noted.replace("dep/a.js", "dep/b.js"));
        write("node_modules/late/package.json", '{"type":"module","exports":"./b.js"}');
        assert.equal(worker(root, notes), "part,part,other dep own other late undefined");

        // Notes that cannot be read or written change nothing.
        const missing = join(root, "no", "such", "notes");
        assert.equal(worker(root, missing), "part,part,dep own other late undefined");
        assert.equal(existsSync(missing), false);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});
