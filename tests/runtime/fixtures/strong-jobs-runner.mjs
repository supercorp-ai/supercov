// A test runner for strong-jobs.test.mjs: it runs the tests a strong pass's
// job chooses, as an adapter would, and writes their outcomes where a job's
// adapter writes its evidence. What each test does is in the suite file
// beside the job (FAKE_SUITE): `files` lists each test file's tests in order,
// `rules` what a test does under a mutant (`-` for none), keyed by the
// mutant, then the test id:
//   "fail", "hang" (never ends), "loop" (passes its hit limit and says so),
//   "crash" (the process ends, nothing written), "subset-fail" (fails when
//   run without the tests before it in its file), "slow" (passes in 0.8 s),
//   "locked" (holds a lock every job shares, as each job that builds Rust
//   compiled to wasm holds Cargo's on its build directory: for 0.1 s
//   without a mutant, and with one for 0.8 s or 0.8 of the longest a
//   baseline took, so eight jobs side by side wait longer than the limit
//   their baseline sets, on a machine of any speed),
//   "loaded" (a machine other work made slower after the baseline ran, for
//   a pass of one job at a time: a mutant's first run is past the limit the
//   baseline set, however long that is, as it waits until it is stopped;
//   its control, and the mutant's run after that, take 2.5 s, or four times
//   the baseline and 1.5 s),
//   "stops" (marks the pass as told to stop, `stopped-at` beside its
//   results, and the process ends, nothing written: a job the stop ended),
//   "port" (holds its file's fixed port for 0.3 s, and fails where another
//   job of the file holds it: a server that cannot listen).
// A test id may also carry a second rule after a comma: "slow,subset-fail".
import { appendFileSync, existsSync, linkSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";

// What ends this runner before it has written its tests is kept beside the
// suite: the driver only sees a job that reported nothing.
process.on("uncaughtExceptionMonitor", (error) => appendFileSync(join(dirname(process.env.FAKE_SUITE), "errors"), `${error.stack}\n`));

const suite = JSON.parse(readFileSync(process.env.FAKE_SUITE, "utf8"));
const job = JSON.parse(readFileSync(process.env.SUPERCOV_STRONG_JOB, "utf8"));
const mutant = process.env.SUPERCOV_ACTIVE_MUTANT ?? "-";
const rules = { ...(suite.rules["*"] ?? {}), ...(suite.rules[mutant] ?? {}) };
const evidence = process.env.SUPERCOV_EVIDENCE_DIR;
// Each process a job starts, noted where FAKE_PIDS says.
if (process.env.FAKE_PIDS)
    appendFileSync(process.env.FAKE_PIDS, `${process.pid}\n`);
mkdirSync(evidence, { recursive: true });
// How long the runs before the first mutant's took, the longest of them, from
// when the driver wrote the job, as starting this process can take longer
// than all it does. The driver sets its limits from them: with fixed times
// below, a baseline on a slow machine set a limit nothing passed.
const [begun, baseline] = ["begun", "baseline"].map((name) => join(dirname(process.env.FAKE_SUITE), name));
if (mutant !== "-")
    writeFileSync(begun, "");
// A run without a mutant after the baseline is a control. The mutant's run
// after it takes the mark. Only in a suite with a "loaded" test, whose pass
// runs one job at a time: of jobs side by side two took it at once, which Windows
// refuses one of them, and that one ended before it had written its tests.
const loaded = Object.values(suite.rules).flatMap(Object.values).some((rule) => rule.split(",").includes("loaded"));
const controlled = join(dirname(process.env.FAKE_SUITE), "controlled");
const afterControl = loaded && mutant !== "-" && existsSync(controlled);
if (afterControl)
    rmSync(controlled, { force: true });
else if (loaded && mutant === "-" && existsSync(baseline))
    writeFileSync(controlled, "");
const longestBaseline = () => existsSync(baseline) ? Number(readFileSync(baseline, "utf8")) : 0;
// Windows refuses to remove a file that something else holds open, for as long
// as it does: a job that ended there had tested nothing.
const remove = async (path) => {
    for (let left = 100;; left -= 1) {
        try {
            rmSync(path, { force: true });
            return;
        }
        catch (error) {
            if (left === 0)
                throw error;
            await new Promise((done) => setTimeout(done, 10));
        }
    }
};
process.on("exit", () => {
    if (!existsSync(begun))
        writeFileSync(baseline, String(Math.max(longestBaseline(), Date.now() - statSync(process.env.SUPERCOV_STRONG_JOB).mtimeMs)));
});
const write = (testId, status) => appendFileSync(join(evidence, "fake.mcdc.jsonl"), `${JSON.stringify({ testId, status, retry: 0 })}\n`);
let failed = false;
for (const [file, chosen] of Object.entries(job.files)) {
    const all = suite.files[file] ?? [];
    const running = chosen === null ? all : all.filter((id) => chosen.includes(id));
    for (const [at, testId] of running.entries()) {
        if (job.bail && failed) {
            write(testId, "skipped");
            continue;
        }
        const [rule, also] = String(rules[testId] ?? "").split(",").reverse();
        if (also === "slow" || rule === "slow")
            await new Promise((done) => setTimeout(done, 800));
        if (also === "loaded" || rule === "loaded") {
            if (mutant !== "-" && !afterControl)
                await new Promise(() => setInterval(() => { }, 1000));
            if (existsSync(baseline))
                await new Promise((done) => setTimeout(done, Math.max(2_500, longestBaseline() * 4 + 1_500)));
        }
        if (also === "locked" || rule === "locked") {
            // Released when its holder ends, however it ends, as Cargo's is.
            // The lock is taken by linking a file that already holds this
            // process's pid, so it never exists without its holder's pid: a
            // lock created and then written, its holder stopped in between,
            // was an empty file whose holder read as pid 0 -- this process's
            // own group, always alive -- and every job after it waited on it
            // until its limit.
            const lock = join(dirname(process.env.FAKE_SUITE), "build.lock");
            const mine = `${lock}.${process.pid}`;
            writeFileSync(mine, String(process.pid));
            //
            // A lock is taken away only from a holder that ended (a job
            // stopped at its limit while it held it), and only while it is
            // still that holder's. Taking it away whenever its holder could
            // not be read (it had just released it) removed the next
            // holder's lock under it: that holder's own release then found
            // no lock and threw, its job ended without reporting its test,
            // and a survivor was `killed` ("the test file did not finish").
            const holderOf = () => {
                try {
                    return readFileSync(lock, "utf8");
                }
                catch {
                    return undefined;
                }
            };
            for (;;) {
                try {
                    linkSync(mine, lock);
                    break;
                }
                catch {
                    const holder = holderOf();
                    let ended = false;
                    if (holder !== undefined) {
                        try {
                            process.kill(Number(holder), 0);
                        }
                        catch (error) {
                            ended = error.code === "ESRCH";
                        }
                    }
                    if (ended && holderOf() === holder)
                        await remove(lock);
                    await new Promise((done) => setTimeout(done, 10));
                }
            }
            await remove(mine);
            // With a fixed 0.8 s, a baseline of 1.7 s on a busy Mac set a
            // limit that no job of the eight waited past.
            await new Promise((done) => setTimeout(done, mutant === "-" ? 100 : Math.max(800, longestBaseline() * 0.8)));
            if (holderOf() === String(process.pid))
                await remove(lock);
        }
        let portTaken = false;
        if (also === "port" || rule === "port") {
            const port = join(dirname(process.env.FAKE_SUITE), `${file.replaceAll("/", "_")}.port`);
            try {
                writeFileSync(port, String(process.pid), { flag: "wx" });
                await new Promise((done) => setTimeout(done, 300));
                await remove(port);
            }
            catch {
                portTaken = true;
            }
        }
        // The first one or two controls stall, then the isolated retry passes.
        const firstControls = rule.match(/^hang-first-([12])$/)?.[1];
        const controlNumber = Number(basename(dirname(process.env.SUPERCOV_STRONG_JOB)));
        if (rule === "hang" || (firstControls && mutant === "-" && controlNumber <= Number(firstControls)))
            await new Promise(() => setInterval(() => { }, 1000));
        if (rule === "crash")
            process.exit(3);
        if (rule === "stops") {
            writeFileSync(join(dirname(process.env.FAKE_SUITE), "stopped-at"), String(Date.now()));
            process.exit(3);
        }
        if (rule === "loop") {
            appendFileSync(`${process.env.SUPERCOV_STRONG_RESULTS}.timeouts.jsonl`, `${JSON.stringify({ mutant, attemptId: null, pass: "main" })}\n`);
            write(testId, "passed");
            continue;
        }
        // Fails where the test before it in the file did not run first.
        const alone = rule === "subset-fail" && all.indexOf(testId) > 0 && running[at - 1] !== all[all.indexOf(testId) - 1];
        const fails = rule === "fail" || alone || portTaken;
        if (fails)
            failed = true;
        write(testId, fails ? "failed" : "passed");
    }
}
