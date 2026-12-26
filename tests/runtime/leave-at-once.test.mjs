// Before a process ends by itself, Node takes apart all it made for it.
// `process.exit()` leaves that to the system, and so does a measured process,
// where nothing outside it would tell the two apart (processStart.cjs).
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import * as Module from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const runtime = new URL("../../runtime/javascript/", import.meta.url);
const preload = fileURLToPath(new URL("v8CoverageHook.cjs", runtime));
const register = new URL("register.mjs", runtime).href;
const [major] = process.versions.node.split(".").map(Number);
const leaves = { skip: process.platform === "win32" ? "Node ends every process on Windows" : typeof Module.registerHooks !== "function" && "Node does not say what a program imports" };

let root;
before(() => {
    root = mkdtempSync(join(tmpdir(), "supercov-leave-"));
    // Says who ended the process, where it was not Node.
    writeFileSync(join(root, "witness.cjs"), `
        const { reallyExit } = process;
        process.reallyExit = function (...args) {
            require("node:fs").writeSync(2, /leaveAtOnce/.test(new Error().stack) ? "[left]" : "[exit]");
            return reallyExit.apply(this, args);
        };
    `);
});
after(() => rmSync(root, { recursive: true, force: true }));

function run(source, { options = [], env = {}, name = "program.mjs" } = {}) {
    writeFileSync(join(root, name), source);
    const { status, stdout, stderr } = spawnSync(process.execPath,
        ["--require", join(root, "witness.cjs"), "--require", preload, ...options, "--import", register, name], {
            cwd: root,
            env: { ...process.env, NODE_OPTIONS: "", NODE_TEST_CONTEXT: "child-v8", SUPERCOV_EVIDENCE_DIR: join(root, "evidence"), ...env },
            encoding: "utf8",
        });
    return { status, stdout, stderr };
}
const left = (stdout = "") => ({ status: 0, stdout, stderr: "[left]" });
const byNode = (stdout = "", status = 0, stderr = "") => ({ status, stdout, stderr });

test("a process that ended well leaves at once, with all it wrote and did", leaves, () => {
    assert.deepEqual(run(""), left());
    // More than a pipe holds, after a timer, a promise and a file's write.
    assert.deepEqual(run(`
        import { writeFile, readFile } from "node:fs/promises";
        await writeFile("written", "x".repeat(200000));
        setTimeout(async () => {
            process.stdout.write(await readFile("written", "utf8"));
            process.once("beforeExit", () => console.log("before"));
        }, 5);
    `), left(`${"x".repeat(200000)}before\n`));
    assert.equal(readFileSync(join(root, "evidence", "node-test-processes.jsonl"), "utf8").trim().split("\n").length, 2);
    assert.deepEqual(run("process.exitCode = 0;"), left());
    assert.deepEqual(run("process.exit()"), byNode("", 0, "[exit]"));
    // For this import Node loads its threads' module.
    assert.deepEqual(run('import { format } from "node:util"; console.log(format("%d", 1));'), left("1\n"));
    // A thread still at work is stopped first, as Node does it.
    assert.deepEqual(run(`
        import { once } from "node:events";
        import { Worker } from "node:worker_threads";
        const worker = new Worker("require('node:worker_threads').parentPort.postMessage('works'); setInterval(() => {}, 1)", { eval: true });
        console.log(...await once(worker, "message"));
        worker.unref();
    `), left("works\n"));
});

test("so does one whose evidence is written as it ends, whatever started it", leaves, () => {
    const source = `
        import { flushOnTermination } from ${JSON.stringify(new URL("runtime.mjs", runtime).href)};
        flushOnTermination(() => console.log("written"));
    `;
    const env = { NODE_TEST_CONTEXT: "" };
    assert.deepEqual(run(source, { env }), left("written\n"));
    assert.deepEqual(run("", { env }), byNode());
    // The program's own listener is seen, though it is gone by then.
    assert.deepEqual(run(`process.once("exit", async () => { await 1; await 2; await 3; console.log("after"); });`.concat(
        `await import(${JSON.stringify(new URL("runtime.mjs", runtime).href)}).then((made) => made.flushOnTermination(() => console.log("written")));`), { env }),
    byNode("written\nafter\n"));
});

test("Node ends a process that did not end well", () => {
    const thrown = run("setTimeout(() => { throw new Error('went wrong'); });");
    assert.equal(thrown.status, 1);
    assert.match(thrown.stderr, /Error: went wrong/);
    assert.doesNotMatch(thrown.stderr, /\[left\]/);
    const unsettled = run("await new Promise(() => {});");
    assert.equal(unsettled.status, 13);
    if (major >= 22)
        assert.match(unsettled.stderr, /unsettled top-level await/);
    assert.deepEqual(run("process.exitCode = 3;"), byNode("", 3));
});

test("Node ends a process that listens for its end, or had something of its own put in for it", () => {
    const late = 'async () => { await 1; await 2; await 3; console.log("after"); }';
    for (const listens of ["on", "once", "prependListener", "prependOnceListener"])
        assert.deepEqual(run(`process.${listens}("exit", ${late});`), byNode("after\n"), listens);
    // As signal-exit has it.
    assert.deepEqual(run(`
        const { emit } = process;
        process.emit = function (name, ...args) {
            const answer = emit.call(this, name, ...args);
            if (name === "exit") (${late})();
            return answer;
        };
    `), byNode("after\n"));
    assert.deepEqual(run("process.reallyExit = () => {};"), byNode());
    // Before Supercov, by another preload.
    writeFileSync(join(root, "early.cjs"), `process.once("exit", ${late});`);
    assert.deepEqual(run("", { options: ["--require", join(root, "early.cjs")] }), byNode("after\n"));
});

test("Node ends a process with something open that it takes down itself", () => {
    for (const asks of ['import net from "node:net";', 'const { default: net } = await import("net");', 'import { createRequire } from "node:module"; const net = createRequire(import.meta.url)("net");',
        ...(process.getBuiltinModule ? ['const net = process.getBuiltinModule("net");'] : [])]) {
        const socket = process.platform === "win32" ? "\\\\\\\\.\\\\pipe\\\\supercov-leave" : "open.sock";
        assert.deepEqual(run(`${asks} net.createServer().listen(${JSON.stringify(socket)}, () => console.log("listens")).unref(); await new Promise((done) => setTimeout(done, 50));`),
            byNode("listens\n"), asks);
        assert.ok(!existsSync(join(root, "open.sock")), asks);
    }
    assert.deepEqual(run('import "node:https";'), byNode());
    // An addon can have work of its own; this one is none.
    assert.deepEqual(run('try { process.dlopen({ exports: {} }, "nothing.node"); } catch { console.log("tried"); }'), byNode("tried\n"));
});

test("Node closes the database a process has open", { skip: major < 24 && "no node:sqlite without a flag" }, () => {
    mkdirSync(join(root, "data"));
    const { status, stderr } = run(`
        import { DatabaseSync } from "node:sqlite";
        const base = new DatabaseSync("data/base");
        base.exec("PRAGMA journal_mode = WAL; CREATE TABLE a (b); INSERT INTO a VALUES (1);");
    `);
    assert.equal(status, 0);
    assert.doesNotMatch(stderr, /\[left\]/);
    assert.deepEqual(readdirSync(join(root, "data")), ["base"]);
});

test("Node ends a process that is told to say how it ended, and one that is started with a channel", () => {
    assert.deepEqual(run("", { options: ["--trace-exit"] }), byNode());
    assert.deepEqual(run("", { env: { NODE_OPTIONS: "--trace_exit" } }), byNode());
    const program = join(root, "sender.mjs");
    writeFileSync(program, `import { fork } from "node:child_process"; import { writeFileSync } from "node:fs";
        writeFileSync("sent.mjs", 'process.send("a message");');
        fork("sent.mjs", { execArgv: ["--require", ${JSON.stringify(join(root, "witness.cjs"))}, "--require", ${JSON.stringify(preload)}, "--import", ${JSON.stringify(register)}] }).on("message", (said) => console.log(said));`);
    const { stdout, stderr } = spawnSync(process.execPath, [program], { cwd: root, env: { ...process.env, NODE_OPTIONS: "", NODE_TEST_CONTEXT: "child-v8", SUPERCOV_EVIDENCE_DIR: join(root, "evidence") }, encoding: "utf8" });
    assert.deepEqual({ stdout, stderr }, { stdout: "a message\n", stderr: "" });
});

test("what Node keeps of the code it compiled is there after a process left", leaves, () => {
    const cache = join(root, "kept");
    writeFileSync(join(root, "part.cjs"), "module.exports = 'part';");
    const env = { SUPERCOV_COMPILE_CACHE: cache };
    assert.deepEqual(run(`import part from ${JSON.stringify(pathToFileURL(join(root, "part.cjs")).href)}; console.log(part);`, { env }), left("part\n"));
    const kept = readdirSync(cache, { recursive: true });
    assert.ok(kept.length > 5, kept.join());
});
