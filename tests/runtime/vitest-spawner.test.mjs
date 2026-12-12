import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { test } from "node:test";

const spawner = new URL("../../runtime/javascript/vitestStrongSpawner.mjs", import.meta.url);

// Reproduce Vitest exiting between the connected check and completion
// of the spawner's reply. Keep the IPC hooks inside a separate process.
function replyAfterExit(code) {
    return spawnSync(process.execPath, ["--input-type=module", "-e", `
        import childProcess from "node:child_process";
        import { EventEmitter } from "node:events";
        import { syncBuiltinESMExports } from "node:module";
        import { writeSync } from "node:fs";
        const worker = new EventEmitter();
        worker.kill = signal => writeSync(1, signal);
        childProcess.fork = () => worker;
        syncBuiltinESMExports();
        process.connected = true;
        process.send = (record, done) => {
            const error = Object.assign(new Error("reply failed"), { code: ${JSON.stringify(code)} });
            process.nextTick(() => done ? done(error) : process.emit("error", error));
        };
        await import("${spawner.href}");
        process.emit("message", { fork: true, id: 1, modulePath: "worker", args: [] });
        worker.emit("spawn");
    `], { encoding: "utf8" });
}

test("a broken pipe replying to Vitest stops the workers as a disconnect does", () => {
    for (const code of ["EPIPE", "ERR_IPC_CHANNEL_CLOSED"]) {
        const child = replyAfterExit(code);
        assert.equal(child.status, 0, child.stderr);
        assert.equal(child.stdout, "SIGKILL");
    }
});

test("a spawner reply error unrelated to a disconnect is reported", () => {
    const child = replyAfterExit("EIO");
    assert.equal(child.status, 1);
    assert.match(child.stderr, /reply failed/);
});
