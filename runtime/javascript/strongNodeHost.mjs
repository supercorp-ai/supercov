// The coordinator of a bare node --test command. Node's runner starts a
// separate process for the file and waits for its exit. Only this parent
// lives across jobs. Each file gets its own test registry, globals, module
// graph, environment, evidence directory and active mutant from startup.
import { run } from "node:test";

async function runJob({ file, environment, mutant }) {
    Object.assign(process.env, environment, {
        SUPERCOV_ACTIVE_MUTANT: mutant ? `${mutant.file}#${mutant.index}` : "-",
    });
    let failed = false;
    for await (const event of run({ files: [file], isolation: "process" })) {
        if (event.type === "test:fail" && !event.data.todo && !event.data.skip)
            failed = true;
    }
    return failed;
}

process.on("message", (message) => {
    if (message?.type === "init")
        process.send({ type: "ready" });
    if (message?.type === "job") {
        const done = (result) => process.send({ type: "done", id: message.id, ...result });
        runJob(message).then(
            (failed) => done({ error: failed ? "node:test failed" : undefined }),
            (error) => done({ fallback: String(error?.stack ?? error), tainted: true }),
        );
    }
});
process.send({ type: "started" });
