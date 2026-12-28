import assert from "node:assert/strict";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import test from "node:test";
import { spawn, spawnSync } from "node:child_process";
import { readdirSync } from "node:fs";
import { delimiter } from "node:path";
import { WASM_OUT, avaArguments, buildOnce, commandFor, drive, nodeTestWords, shellQuoted, shellWords, jestArguments, mochaArguments, outcomes, packageIsCommonJs, slots, vitestArguments, windowsCommand, withoutNpx } from "../../runtime/javascript/strongJobs.mjs";
import { recordedTestId } from "../../runtime/javascript/runnerEvidence.cjs";

const runner = resolve(import.meta.dirname, "fixtures/strong-jobs-runner.mjs");

// A strong pass's driver over a runner whose tests do what `rules` says
// (fixtures/strong-jobs-runner.mjs), each mutant's verdict by id. The
// baselines' grace is long enough for a busy machine to start Node: with
// 1.5 s a test file that passes was one that "does not finish without a
// mutant", and its mutants' verdicts an error.
async function pass({ tests, mutants, listed, rules, files, workers = 4, aloneGraceMs, baselineGraceMs = 5_000, build, command = () => [process.execPath, runner] }) {
    const root = mkdtempSync(join(tmpdir(), "supercov-strong-jobs-"));
    try {
        mkdirSync(join(root, ".supercov/frontend-evidence"), { recursive: true });
        writeFileSync(join(root, ".supercov/frontend-evidence/mutants.json"), JSON.stringify({ files: { "src/a.js": listed } }));
        writeFileSync(join(root, "suite.json"), JSON.stringify({ files, rules }));
        const resultsPath = join(root, "results.jsonl");
        await drive({
            command: command(root),
            ...(build === undefined ? {} : { build: build(root) }),
            plan: { tests, mutants },
            resultsPath,
            root,
            workers,
            environment: { ...process.env, FAKE_SUITE: join(root, "suite.json") },
            graceMs: 1_500,
            baselineGraceMs,
            ...(aloneGraceMs === undefined ? {} : { aloneGraceMs }),
        });
        const records = readFileSync(resultsPath, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line));
        return {
            verdicts: Object.fromEntries(records.filter((record) => record.id).map((record) => [record.id, record])),
            summary: records.find((record) => record.summary),
            errors: existsSync(join(root, "errors")) ? readFileSync(join(root, "errors"), "utf8") : "",
        };
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
}

const test_ = (id, file, durationMs = 1, runner = "node:test") => ({ id, file, name: `${file} > ${id}`, runner, durationMs, runnable: true });
const tests = [
    test_("a1", "t/a.test.js"), test_("a2", "t/a.test.js"), test_("a3", "t/a.test.js"),
    test_("b1", "t/b.test.js", 2_000), test_("b2", "t/b.test.js", 2_000),
    test_("c1", "t/c.test.js"), test_("c2", "t/c.test.js"),
    test_("d1", "t/d.test.js"),
    test_("v1", "t/v.spec.js", 1, "playwright"),
];
const at = (id) => tests.findIndex((one) => one.id === id);
const mutant = (id, candidates, extra = {}) => ({ id, file: "src/a.js", candidates: candidates.map((name) => ({ test: at(name), reason: "infected" })), ...extra });
const files = {
    "t/a.test.js": ["a1", "a2", "a3"],
    "t/b.test.js": ["b1", "b2"],
    "t/c.test.js": ["c1", "c2"],
    "t/d.test.js": ["d1"],
};

test("each mutant runs against its candidates, file by file, and the first failure kills it", async () => {
    const mutants = [
        mutant("kill-a", ["a2"]),
        mutant("survive", ["a1"]),
        mutant("kill-b", ["b1"]),
        mutant("overturned", ["b2"]),
        mutant("hang", ["a3"]),
        mutant("loop", ["a3"]),
        mutant("crash", ["a1"]),
        mutant("c", ["c1"]),
        mutant("d", ["d1"]),
        mutant("whole", ["a1"], { wholeFiles: ["t/a.test.js", "t/gone.test.js"] }),
        mutant("second-file", ["a1", "c2"]),
        mutant("unplaceable", ["a1"]),
        mutant("elsewhere", ["v1"]),
        mutant("partly-elsewhere", ["a1", "v1"]),
        mutant("nothing", []),
        mutant("not-listed", ["a1"]),
        mutant("decided", [], { decided: "survived" }),
    ];
    const listed = mutants.filter((one) => one.id !== "not-listed").map((one) => ({ id: one.id, ...(one.id === "unplaceable" ? { unplaceable: "function-source" } : {}) }));
    const index = (id) => listed.findIndex((one) => one.id === id);
    const on = (id) => `src/a.js#${index(id)}`;
    const rules = {
        // Without any mutant: b2 fails unless b1 ran first, c1 fails, d1
        // never ends.
        // b's tests are slow: a job runs only its mutant's own.
        "*": { b1: "slow", b2: "slow,subset-fail", c1: "fail", d1: "hang" },
        [on("kill-a")]: { a2: "fail" },
        [on("kill-b")]: { b1: "slow,fail" },
        [on("hang")]: { a3: "hang" },
        [on("loop")]: { a3: "loop" },
        [on("crash")]: { a1: "crash" },
        [on("c")]: { c2: "fail" },
        [on("whole")]: { a3: "fail" },
        [on("second-file")]: { c2: "fail" },
    };
    const { verdicts, summary } = await pass({ tests, mutants, listed, rules, files });
    const status = Object.fromEntries(Object.entries(verdicts).map(([id, verdict]) => [id, verdict.status]));
    assert.deepEqual(status, {
        "kill-a": "killed",
        survive: "survived",
        "kill-b": "killed",
        overturned: "survived",
        hang: "timeout",
        loop: "timeout",
        crash: "killed",
        c: "killed",
        d: "error",
        whole: "killed",
        "second-file": "killed",
        unplaceable: "unplaceable",
        elsewhere: "error",
        "partly-elsewhere": "error",
        nothing: "survived",
        "not-listed": "error",
    });
    assert.equal(verdicts["kill-a"].killedBy, "t/a.test.js > a2");
    assert.equal(verdicts["kill-b"].killedBy, "t/b.test.js > b1");
    assert.equal(verdicts.crash.reason, "the test file did not finish");
    assert.equal(verdicts.c.killedBy, "t/c.test.js > c2");
    assert.equal(verdicts.whole.killedBy, "t/a.test.js > a3");
    assert.equal(verdicts["second-file"].killedBy, "t/c.test.js > c2");
    assert.match(verdicts.d.reason, /t\/d\.test\.js does not finish without a mutant/);
    assert.match(verdicts.unplaceable.reason, /function-source/);
    assert.match(verdicts.elsewhere.reason, /ran under playwright/);
    assert.match(verdicts["partly-elsewhere"].reason, /other candidates ran under playwright/);
    assert.equal(verdicts.nothing.reason, "no-runnable-candidate");
    // b2 alone fails without the mutant too: the kill was no kill, and the
    // whole file let the mutant live.
    assert.equal(summary.overturned, 1);
    assert.ok(summary.confirmations >= 2, JSON.stringify(summary));
    assert.ok(summary.stopped >= 2, JSON.stringify(summary));
});

// A mutant's next file is the one that killed most for its cost so far: once
// the costlier file kills the first mutants, the later ones run it first and
// never need the cheap one that kills nothing.
test("a mutant runs the file likeliest to kill it first, as the pass learns", async () => {
    const tests = [test_("a1", "t/a.test.js", 1), test_("b1", "t/b.test.js", 50)];
    const mutants = Array.from({ length: 20 }, (_, n) => ({ id: `m${n}`, file: "src/a.js", candidates: [{ test: 0, reason: "infected" }, { test: 1, reason: "infected" }] }));
    const listed = mutants.map(({ id }) => ({ id }));
    const rules = Object.fromEntries(listed.map((_, index) => [`src/a.js#${index}`, { b1: "fail" }]));
    const { verdicts, summary } = await pass({ tests, mutants, listed, rules, files: { "t/a.test.js": ["a1"], "t/b.test.js": ["b1"] }, workers: 1 });
    assert.ok(Object.values(verdicts).every((verdict) => verdict.status === "killed"), JSON.stringify(verdicts));
    // Two baselines; the first eight mutants (under way at once) run both
    // files, the twelve after them the killing one alone.
    assert.equal(summary.jobs, 2 + 8 * 2 + 12, JSON.stringify(summary));
});

test("a kill in the same function can put its file first without deciding the next mutant", async () => {
    // One worker starts eight mutants before it knows which files kill.
    // The next eight keep it busy while the first group finishes.
    const mutants = [
        ...Array.from({ length: 3 }, (_, i) => mutant("parse" + i, ["c1"], { function: "parse" })),
        ...Array.from({ length: 5 }, (_, i) => mutant("format" + i, ["a1"], { function: "format" })),
        ...Array.from({ length: 8 }, (_, i) => mutant("slow" + i, ["b1"], { function: "parse" })),
        mutant("local", ["a1", "c1"], { function: "parse" }),
        mutant("different", ["a1", "c1"], { function: "format" }),
        mutant("previous", ["a1", "c1"], { function: "parse", previousKiller: "a1" }),
        mutant("miss", ["a1", "c1"], { function: "parse" }),
        mutant("alive", ["a1", "c1"], { function: "parse" }),
        mutant("cost", ["a1", "b1"], { function: "parse" }),
    ];
    const { verdicts, summary } = await pass({
        tests: tests.map((t) => t.id === "b1" ? { ...t, durationMs: 900 } : t),
        mutants, files, workers: 1,
        listed: mutants.map(({ id }) => ({ id })),
        rules: Object.fromEntries(mutants.map(({ id }, index) => [
            "src/a.js#" + index,
            id === "alive" ? {} : id === "miss" ? { a1: "fail" } : { a1: "fail", b1: "fail", c1: "fail" },
        ])),
    });
    assert.equal(verdicts.local.killedBy, "t/c.test.js > c1");
    assert.equal(verdicts.different.killedBy, "t/a.test.js > a1");
    assert.equal(verdicts.previous.killedBy, "t/a.test.js > a1");
    assert.equal(verdicts.miss.killedBy, "t/a.test.js > a1");
    assert.equal(verdicts.miss.tests, 2);
    assert.equal(verdicts.alive.status, "survived");
    assert.equal(verdicts.alive.tests, 2);
    // Even many kills cannot make a much slower file a better first try.
    assert.equal(verdicts.cost.killedBy, "t/a.test.js > a1");
    assert.equal(summary.baselines, 3);
});

test("a previous killer orders only a current file and a miss leaves every other file to run", async () => {
    const mutants = ["again", "changed", "survives", "gone"].map(id => mutant(id, ["a1", "b1"], { previousKiller: id === "gone" ? "c1" : "b1" }));
    const { verdicts, summary } = await pass({
        tests, mutants, files, workers: 1,
        listed: mutants.map(({ id }) => ({ id })),
        rules: {
            "src/a.js#0": { a1: "fail", b1: "fail" },
            "src/a.js#1": { a1: "fail" },
            "src/a.js#3": { a1: "fail", c1: "fail" },
        },
    });
    assert.equal(verdicts.again.killedBy, "t/b.test.js > b1");
    assert.equal(verdicts.again.tests, 1);
    assert.equal(verdicts.changed.killedBy, "t/a.test.js > a1");
    assert.equal(verdicts.changed.tests, 2);
    assert.equal(verdicts.survives.status, "survived");
    assert.equal(verdicts.survives.tests, 2);
    assert.equal(verdicts.gone.killedBy, "t/a.test.js > a1");
    assert.equal(verdicts.gone.tests, 1);
    assert.equal(summary.baselines, 2);
});

test("a later batch stops at a kill but a timeout leaves the rest of the batch to decide", async () => {
    const mutants = [mutant("m", ["a1", "c1", "d1", "b1"])];
    const run = (workers, rules) => pass({ tests, mutants, listed: [{ id: "m" }], rules: { "src/a.js#0": rules }, files, workers });
    // The first file passes. The next batch is c, d, b in that order.
    const first = await run(1, { c1: "fail", d1: "fail" });
    assert.equal(first.verdicts.m.killedBy, "t/c.test.js > c1");
    assert.equal(first.summary.baselines, 2);
    const timeout = await run(1, { c1: "loop", d1: "fail" });
    assert.equal(timeout.verdicts.m.killedBy, "t/d.test.js > d1");
    assert.equal(timeout.summary.baselines, 3);
    const parallel = await run(2, { c1: "slow,fail", d1: "fail" });
    assert.equal(parallel.verdicts.m.killedBy, "t/c.test.js > c1");
    assert.equal(parallel.verdicts.m.tests, 3);
    const survivor = await run(1, {});
    assert.equal(survivor.verdicts.m.status, "survived");
    assert.equal(survivor.verdicts.m.tests, 4);
});

// A job of a mutant's later batch waits behind every first file's.
test("jobs wait their turn by priority, first come first served among equals", async () => {
    const run = slots(1);
    const order = [];
    let release;
    const first = run(() => new Promise((done) => { release = done; }));
    const queued = [["b", 2], ["c", 0], ["d", 1], ["e", 0]].map(([name, priority]) => run(async () => order.push(name), priority));
    release();
    await Promise.all([first, ...queued]);
    assert.deepEqual(order, ["c", "e", "d", "b"]);
    assert.equal(run.peak, 1);
});

test("the spare CPU admits one job, then only long jobs allow more with memory to spare", async (t) => {
    let now = 0, idle = 0, elapsed = 0, spare = 0;
    let tick, polls = 0;
    t.mock.method(performance, "now", () => now);
    t.mock.method(globalThis, "setInterval", (callback, ms) => {
        assert.equal(ms, 250);
        tick = callback;
        return { unref() {} };
    });
    t.mock.method(globalThis, "clearInterval", () => { tick = undefined; });
    const run = slots(2, () => {
        polls++;
        return { elapsed, idle, spare };
    });
    const step = async (ms, free) => {
        now += ms;
        elapsed += 100;
        idle += free;
        tick();
        await Promise.resolve();
    };
    const seen = [], finish = [];
    const tasks = [0, 1, 2, 3, 4, 5, 6, 7].map(n => run(() => {
        seen.push(n);
        return new Promise(resolve => { finish[n] = resolve; });
    }, n === 5 ? 0 : 1));
    await step(250, 12);
    assert.deepEqual(seen, [0, 1]);
    spare = -1;
    await step(250, 80);
    spare = 0;
    await step(250, 15);
    await step(249, 80);
    assert.deepEqual(seen, [0, 1, 5]);
    await step(250, 20);
    assert.deepEqual(seen, [0, 1, 5]);
    await step(250, 50);
    await step(1000, 75);
    assert.deepEqual(seen, [0, 1, 5, 2]);
    // With four still running the next job must wait for two to finish.
    await step(250, 1);
    finish[2]();
    await tasks[2];
    assert.deepEqual(seen, [0, 1, 5, 2]);
    finish[5]();
    await tasks[5];
    assert.deepEqual(seen, [0, 1, 5, 2, 3]);
    spare = -1;
    await step(250, 95);
    finish[3]();
    await tasks[3];
    assert.equal(seen.length, 5);
    finish[0]();
    finish[1]();
    await Promise.all([tasks[0], tasks[1]]);
    assert.deepEqual(seen, [0, 1, 5, 2, 3, 4, 6]);
    finish[4]();
    await tasks[4];
    finish[6]();
    finish[7]();
    await Promise.all(tasks);
    assert.equal(tick, undefined);
    assert.equal(run.peak, 4);
    const before = polls;
    await assert.rejects(run(() => { throw Error("failed"); }), /failed/);
    assert.equal(tick, undefined);
    assert.equal(polls, before + 1);
});

test("long jobs can overlap only within the CPU, memory and extra job limits", async (t) => {
    let now = 0, tick;
    t.mock.method(performance, "now", () => now);
    t.mock.method(globalThis, "setInterval", (callback) => {
        tick = callback;
        return { unref() {} };
    });
    t.mock.method(globalThis, "clearInterval", () => { tick = undefined; });
    for (const [size, gib, peak] of [[3, 0.9, 6], [3, 2, 8], [2, 16, 8], [8, 32, 22]]) {
        const run = slots(size, () => ({ elapsed: now, idle: now, spare: gib * 2 ** 30 }));
        let release;
        const held = new Promise(resolve => { release = resolve; });
        const tasks = Array.from({ length: 24 }, () => run(() => held));
        for (let i = 0; i < 32; ++i) {
            now += 250;
            tick();
            await Promise.resolve();
            assert.ok(run.peak <= size + i + 1);
        }
        assert.equal(run.peak, peak);
        release();
        await Promise.all(tasks);
        assert.equal(tick, undefined);
    }
});

// Every job holds a lock the others wait on (Cargo's on the build directory
// where each job builds Rust compiled to wasm): side by side, the last jobs
// wait past a limit set by a baseline that ran alone. Each runs again after
// its tests ran without the mutant beside the same jobs (a control), its
// limit from that run, and the verdicts are the ones a pass that ran them one
// at a time reaches. Side by side, the limit's grace is short, so the waits
// pass it; after a control, it is the pass's own 10 s: with every test file
// of the suite running at once, a 1 s run alone took more than 3 x 1 s +
// 1.5 s, and four survivors were timeouts. The baseline's grace lets its two
// copies wait on each other's lock: the file runs beside itself.
test("a job past its limit beside others runs again after a control before it is a timeout", async () => {
    const tests = [test_("w1", "t/w.test.js"), test_("w2", "t/w.test.js")];
    const mutants = Array.from({ length: 8 }, (_, n) => ({ id: `m${n}`, file: "src/a.js", candidates: [{ test: 0, reason: "infected" }] }));
    const listed = mutants.map(({ id }) => ({ id }));
    const rules = { "*": { w1: "locked" }, "src/a.js#0": { w1: "locked,fail" }, "src/a.js#7": { w1: "locked,fail" } };
    const { verdicts, summary, errors } = await pass({ tests, mutants, listed, rules, files: { "t/w.test.js": ["w1", "w2"] }, workers: 8, aloneGraceMs: 10_000 });
    const status = Object.fromEntries(Object.entries(verdicts).map(([id, verdict]) => [id, verdict.status]));
    assert.deepEqual(status, { m0: "killed", m1: "survived", m2: "survived", m3: "survived", m4: "survived", m5: "survived", m6: "survived", m7: "killed" }, `${JSON.stringify({ summary, verdicts })}\n${errors}`);
    assert.ok(summary.controls >= 1, JSON.stringify(summary));
});

test("timed-out controls are retried and two timed-out copies switch to serial jobs", async () => {
    const mutants = [mutant("survivor", ["a1"])];
    const listed = [{ id: "survivor" }];
    for (const workers of [1, 2]) {
        const { verdicts, summary } = await pass({
            tests, mutants, listed, workers, baselineGraceMs: 3_000,
            rules: { "*": { a1: `hang-first-${workers}` } },
            files: { "t/a.test.js": ["a1"] },
        });
        assert.equal(verdicts.survivor.status, "survived", JSON.stringify({ verdicts, summary }));
        assert.deepEqual(summary.oneAtATime, workers === 2 ? ["t/a.test.js"] : []);
    }
});

// The machine slows down once the baselines have run (other work on it):
// every job then takes 2.5 s, past the limit their 1 ms baselines set. One
// job at a time, so none waited on another: each runs again, its limit
// from its tests run again without the mutant, and the verdicts are the ones
// a machine as slow throughout reaches. Before, every one was a timeout.
test("a job past its limit on a machine slower than at its baseline is judged at the machine's speed now", async () => {
    const tests = [test_("w1", "t/w.test.js"), test_("w2", "t/w.test.js")];
    const mutants = Array.from({ length: 3 }, (_, n) => ({ id: `m${n}`, file: "src/a.js", candidates: [{ test: 0, reason: "infected" }] }));
    const listed = mutants.map(({ id }) => ({ id }));
    const rules = { "*": { w1: "loaded" }, "src/a.js#0": { w1: "loaded,fail" }, "src/a.js#2": { w1: "hang" } };
    const { verdicts, summary } = await pass({ tests, mutants, listed, rules, files: { "t/w.test.js": ["w1", "w2"] }, workers: 1 });
    const status = Object.fromEntries(Object.entries(verdicts).map(([id, verdict]) => [id, verdict.status]));
    assert.deepEqual(status, { m0: "killed", m1: "survived", m2: "timeout" }, JSON.stringify(summary));
    assert.equal(summary.controls, 3, JSON.stringify(summary));
});

// A job past its limit runs again beside its control, with the longest limit
// the control could set (its tests' measured 5 s make that about 50 s) until
// the control ends: then the limit is the control's, 3x its 0.8 s and the
// grace. A mutant that hangs is a timeout seconds after its control ended,
// not at the longest limit.
test("a job beside its control takes the limit the control sets once it ends", async () => {
    const tests = [test_("s1", "t/s.test.js", 5_000)];
    const mutants = [{ id: "m0", file: "src/a.js", candidates: [{ test: 0, reason: "infected" }] }];
    const rules = { "*": { s1: "slow" }, "src/a.js#0": { s1: "hang" } };
    const { verdicts, summary } = await pass({ tests, mutants, listed: [{ id: "m0" }], rules, files: { "t/s.test.js": ["s1"] }, workers: 4 });
    assert.equal(verdicts.m0.status, "timeout", JSON.stringify({ summary, verdicts }));
    assert.equal(summary.controls, 1, JSON.stringify(summary));
    assert.ok(verdicts.m0.durationMs < 20_000, JSON.stringify(verdicts.m0));
});

// A test file that binds a fixed port: a job of it beside another job of it
// fails, as the second server cannot listen, or its client reaches the first
// job's server, which runs another mutant or none. Side by side, a survivor
// was killed and a kill could be no kill. Its first baseline, two copies at
// once, shows it: its jobs run one at a time, the pass says so, and every
// verdict is the one a pass that ran them one at a time reaches. A mutant
// that hangs there is a timeout after its control, which ran just before it.
test("a test file that fails beside a copy of itself runs one job at a time", async () => {
    const tests = [test_("p1", "t/p.test.js"), test_("p2", "t/p.test.js"), test_("q1", "t/q.test.js")];
    const mutants = Array.from({ length: 6 }, (_, n) => ({ id: `m${n}`, file: "src/a.js", candidates: [{ test: n % 2 === 0 ? 0 : 2, reason: "infected" }] }));
    const listed = mutants.map(({ id }) => ({ id }));
    const rules = { "*": { p1: "port", q1: "slow" }, "src/a.js#0": { p1: "port,fail" }, "src/a.js#2": { p1: "hang" } };
    const { verdicts, summary } = await pass({ tests, mutants, listed, rules, files: { "t/p.test.js": ["p1", "p2"], "t/q.test.js": ["q1"] }, workers: 6 });
    const status = Object.fromEntries(Object.entries(verdicts).map(([id, verdict]) => [id, verdict.status]));
    assert.deepEqual(status, { m0: "killed", m1: "survived", m2: "timeout", m3: "survived", m4: "survived", m5: "survived" }, JSON.stringify({ summary, verdicts }));
    assert.deepEqual(summary.oneAtATime, ["t/p.test.js"]);
    assert.equal(summary.controls, 1, JSON.stringify(summary));
});

// A file that runs beside a copy of itself as it does alone keeps running
// side by side, its first baseline ran twice.
test("a test file that runs beside a copy of itself keeps its jobs side by side", async () => {
    const tests = [test_("q1", "t/q.test.js")];
    const mutants = Array.from({ length: 3 }, (_, n) => ({ id: `m${n}`, file: "src/a.js", candidates: [{ test: 0, reason: "infected" }] }));
    const { verdicts, summary } = await pass({ tests, mutants, listed: mutants.map(({ id }) => ({ id })), rules: { "*": { q1: "slow" }, "src/a.js#1": { q1: "fail" } }, files: { "t/q.test.js": ["q1"] }, workers: 4 });
    assert.deepEqual(Object.fromEntries(Object.entries(verdicts).map(([id, verdict]) => [id, verdict.status])), { m0: "survived", m1: "killed", m2: "survived" });
    assert.deepEqual(summary.oneAtATime, []);
    assert.equal(summary.jobs, 5, JSON.stringify(summary));
});

// Once the pass is told to stop, its jobs are stopped under their tests: a
// job that ends then (here, one that marks the stop and exits, as a job the
// stop reached first) did not finish its file, and was taken for a kill.
// Now nothing is judged from then on, and the mutant is left for the next
// pass.
test("a job that ends once the pass is told to stop decides nothing", async () => {
    const tests = [test_("w1", "t/w.test.js")];
    const mutants = [{ id: "m0", file: "src/a.js", candidates: [{ test: 0, reason: "infected" }] }];
    const rules = { "src/a.js#0": { w1: "stops" } };
    const { verdicts, summary } = await pass({ tests, mutants, listed: [{ id: "m0" }], rules, files: { "t/w.test.js": ["w1"] }, workers: 1 });
    assert.deepEqual(verdicts, {}, JSON.stringify(summary));
    assert.ok(summary, "the pass still says what it did");
});

// Ctrl-C reaches the driver, not its jobs, which run in process groups of
// their own: they stop with it. And a finished job leaves nothing on disk.
// On Windows no process can send another a signal it could act on.
for (const signal of ["SIGINT", "SIGTERM"]) {
    test(`every job stops when the pass gets ${signal}`, { skip: process.platform === "win32" }, async (t) => {
        const root = mkdtempSync(join(tmpdir(), "supercov-strong-jobs-"));
        t.after(() => rmSync(root, { recursive: true, force: true }));
        mkdirSync(join(root, ".supercov/frontend-evidence"), { recursive: true });
        writeFileSync(join(root, ".supercov/frontend-evidence/mutants.json"), JSON.stringify({ files: { "src/a.js": [{ id: "hang" }] } }));
        writeFileSync(join(root, "suite.json"), JSON.stringify({ files: { "t/a.test.js": ["a1"] }, rules: { "src/a.js#0": { a1: "hang" } } }));
        writeFileSync(join(root, "plan.json"), JSON.stringify({ tests: [test_("a1", "t/a.test.js")], mutants: [{ id: "hang", file: "src/a.js", candidates: [{ test: 0, reason: "infected" }] }] }));
        const pids = join(root, "pids");
        const driver = spawn(process.execPath, [resolve(import.meta.dirname, "../../runtime/javascript/strongJobs.mjs"), "--", process.execPath, runner], {
            cwd: root,
            env: { ...process.env, FAKE_SUITE: join(root, "suite.json"), FAKE_PIDS: pids, SUPERCOV_STRONG_PLAN: join(root, "plan.json"), SUPERCOV_STRONG_RESULTS: join(root, "results.jsonl") },
            stdio: "ignore",
        });
        const ended = new Promise((done) => driver.once("exit", (code) => done(code)));
        const started = () => (existsSync(pids) ? readFileSync(pids, "utf8").split("\n").filter(Boolean).map(Number) : []);
        // The baseline's two processes (the file beside a copy of itself),
        // then the mutant's, which never ends.
        while (started().length < 3)
            await new Promise((done) => setTimeout(done, 50));
        await new Promise((done) => setTimeout(done, 200));
        // The baseline's jobs are over: their directories are gone.
        assert.deepEqual(readdirSync(join(root, "results.jsonl.jobs")).filter((name) => /^\d+$/.test(name)), ["3"]);
        driver.kill(signal);
        assert.equal(await ended, signal === "SIGINT" ? 130 : 143);
        const alive = (pid) => {
            try {
                process.kill(pid, 0);
                return true;
            }
            catch {
                return false;
            }
        };
        for (let wait = 0; wait < 40 && started().some(alive); wait += 1)
            await new Promise((done) => setTimeout(done, 50));
        assert.deepEqual(started().filter(alive), []);
    });
}

test("a test's outcome is its last attempt's that says one", () => {
    const directory = mkdtempSync(join(tmpdir(), "supercov-outcomes-"));
    try {
        mkdirSync(join(directory, "attempt-x"));
        writeFileSync(join(directory, "a.mcdc.jsonl"), [
            { testId: "jest", status: "unknown" },
            { testId: "jest", status: "passed" },
            { testId: "retried", status: "failed", retry: 0 },
            { testId: "retried", status: "passed", retry: 1 },
            { testId: "late", status: "passed", retry: 1 },
            { testId: "late", status: "failed", retry: 0 },
            { testId: "evidence-only", status: "unknown" },
            { testId: "setup", status: "failed", role: "setup" },
            { registration: { line: 1 }, test: "node", testFile: "a.test.js", provenance: { runner: "node:test" }, status: "passed" },
            { noId: true },
        ].map((record) => JSON.stringify(record)).join("\n") + "\n{cut short");
        writeFileSync(join(directory, "attempt-x/mcdc.json"), JSON.stringify({ testId: "bun", status: "failed" }));
        writeFileSync(join(directory, "other.txt"), "not evidence");
        assert.deepEqual(Object.fromEntries(outcomes(directory)), {
            jest: "passed", retried: "passed", late: "passed", "evidence-only": "unknown", bun: "failed",
            [recordedTestId({ registration: { line: 1 }, test: "node", testFile: "a.test.js", provenance: { runner: "node:test" } })]: "passed",
        });
        assert.deepEqual([...outcomes(join(directory, "missing"))], []);
    }
    finally {
        rmSync(directory, { recursive: true, force: true });
    }
});

test("a job's command names its file where the runner takes one, and runs a project's tool without npx", () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-command-"));
    try {
        mkdirSync(join(root, "node_modules/.bin"), { recursive: true });
        writeFileSync(join(root, "node_modules/.bin/mocha"), "");
        assert.deepEqual(commandFor(["bun", "test"], "t/a.test.ts", root), ["bun", "test", "./t/a.test.ts"]);
        assert.deepEqual(commandFor(["/usr/bin/bun", "test", "--bail"], "t/a.test.ts", root), ["/usr/bin/bun", "test", "--bail", "./t/a.test.ts"]);
        assert.deepEqual(commandFor(["bun", "run", "test"], "t/a.test.ts", root), ["bun", "run", "test"]);
        // A tap test file in JavaScript runs by itself, as tap's runner runs it.
        assert.deepEqual(commandFor(["npx", "tap"], "test/a.js", root, "tap"), [process.execPath, "test/a.js"]);
        assert.deepEqual(commandFor(["npx", "tap"], "test/a.ts", root, "tap"), ["npx", "tap"]);
        const tool = join(root, "node_modules/.bin/mocha");
        if (process.platform !== "win32") {
            assert.deepEqual(withoutNpx(["npx", "mocha", "--check-leaks"], root), [tool, "--check-leaks"]);
            assert.deepEqual(withoutNpx(["npx", "-y", "mocha"], root), [tool]);
        }
        for (const command of [["npx", "jest"], ["npx", "mocha@10"], ["npx", "@scope/tool"], ["npx", "--package", "x"], ["npx"], ["node", "mocha"], ["npx", "-y"]])
            assert.deepEqual(withoutNpx(command, root), command);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});

test("a command that starts Jest or Mocha itself names its arguments to them", () => {
    assert.deepEqual(jestArguments(["/p/node_modules/.bin/jest", "--env", "node"]), ["--env", "node"]);
    assert.deepEqual(jestArguments(["node", "node_modules/jest-cli/bin/jest.js", "-c", "x.js"]), ["-c", "x.js"]);
    assert.equal(jestArguments(["npm", "test"]), undefined);
    assert.deepEqual(mochaArguments(["/p/node_modules/.bin/mocha", "--check-leaks"]), ["--check-leaks"]);
    assert.deepEqual(mochaArguments(["node", "node_modules/mocha/bin/_mocha"]), []);
    assert.equal(mochaArguments(["npm", "test"]), undefined);
    assert.deepEqual(vitestArguments(["/p/node_modules/.bin/vitest", "run", "--project", "browser"]), ["run", "--project", "browser"]);
    assert.deepEqual(vitestArguments(["node", "node_modules/vitest/vitest.mjs", "run"]), ["run"]);
    assert.equal(vitestArguments(["npm", "test"]), undefined);
    assert.deepEqual(avaArguments(["/p/node_modules/.bin/ava", "--serial"]), ["--serial"]);
    assert.deepEqual(avaArguments(["node", "node_modules/ava/entrypoints/cli.mjs"]), []);
    assert.equal(avaArguments(["npm", "test"]), undefined);
    assert.equal(avaArguments(["node", "java.js"]), undefined);
    const root = mkdtempSync(join(tmpdir(), "supercov-package-"));
    try {
        assert.equal(packageIsCommonJs(root), true);
        writeFileSync(join(root, "package.json"), '{"type":"module"}');
        assert.equal(packageIsCommonJs(root), false);
        writeFileSync(join(root, "package.json"), '{"type":"commonjs"}');
        assert.equal(packageIsCommonJs(root), true);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});

// The wasm output wrapper (strongWasmOut.cjs, embedded in strongJobs.mjs):
// the tool writes elsewhere, each file is renamed into place only where it
// changed, and the wrapper notes that it ran.
test("a rebuild of the same wasm glue changes nothing in place", { skip: process.platform === "win32" && "the tool's stand-in is a shell script" }, () => {
  assert.equal(WASM_OUT, readFileSync(resolve(import.meta.dirname, "../../runtime/javascript/strongWasmOut.cjs"), "utf8"));
  const root = mkdtempSync(join(tmpdir(), "supercov-wasm-out-"));
  try {
    const real = join(root, "real");
    const wrappers = join(root, "wrappers");
    mkdirSync(real);
    mkdirSync(wrappers);
    // A stand-in wasm-bindgen: writes its glue, and a snippet, into --out-dir.
    writeFileSync(join(real, "wasm-bindgen"), `#!/bin/sh\nwhile [ "$1" != "--out-dir" ]; do shift; done\nmkdir -p "$2/snippets"\nprintf "glue $GLUE" > "$2/glue.js"\nprintf snippet > "$2/snippets/a.js"\n`, { mode: 0o755 });
    writeFileSync(join(wrappers, "wasm-bindgen"), WASM_OUT, { mode: 0o755 });
    const build = (glue) => spawnSync(join(wrappers, "wasm-bindgen"), ["--target", "nodejs", "--out-dir", "pkg", "a.wasm"], {
      cwd: root,
      env: { ...process.env, GLUE: glue, PATH: `${wrappers}${delimiter}${real}${delimiter}${process.env.PATH}` },
      encoding: "utf8",
    });
    assert.equal(build("one").status, 0);
    assert.equal(readFileSync(join(root, "pkg/glue.js"), "utf8"), "glue one");
    assert.equal(readFileSync(join(root, "pkg/snippets/a.js"), "utf8"), "snippet");
    assert.ok(existsSync(join(wrappers, "used")));
    const before = statSync(join(root, "pkg/glue.js")).ino;
    // The same glue again: the file in place is the one there before.
    assert.equal(build("one").status, 0);
    assert.equal(statSync(join(root, "pkg/glue.js")).ino, before);
    // Other glue: renamed into place.
    assert.equal(build("two").status, 0);
    assert.equal(readFileSync(join(root, "pkg/glue.js"), "utf8"), "glue two");
    assert.deepEqual(spawnSync("ls", [root], { encoding: "utf8" }).stdout.split("\n").filter((name) => name.includes("supercov")), []);
  }
  finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// A build that notes, in `builds` beside the suite, the mutant on while it
// ran; `exit` is its exit code.
const noting = (exit = 0) => (root) => [process.execPath, "-e", `require("node:fs").appendFileSync(${JSON.stringify(join(root, "builds"))}, (process.env.SUPERCOV_ACTIVE_MUTANT ?? "unset") + "\\n"); console.error("broken here"); process.exit(${exit})`];

test("a command's build runs once, with no mutant on, before every job", async () => {
    const outside = mkdtempSync(join(tmpdir(), "supercov-strong-builds-"));
    try {
        const listed = [{ id: "kill-a" }, { id: "survive" }];
        const mutants = [mutant("kill-a", ["a2"]), mutant("survive", ["a1"])];
        const { verdicts, summary } = await pass({
            tests, mutants, listed, files, rules: { "src/a.js#0": { a2: "fail" } },
            build: () => noting()(outside),
        });
        assert.equal(verdicts["kill-a"].status, "killed");
        assert.equal(verdicts.survive.status, "survived");
        assert.ok(summary.jobs >= 2, JSON.stringify(summary));
        assert.equal(readFileSync(join(outside, "builds"), "utf8"), "-\n");
    }
    finally {
        rmSync(outside, { recursive: true, force: true });
    }
});

test("a command's build runs once: what it noted", async () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-strong-build-"));
    try {
        const log = join(root, "build.log");
        const passed = await buildOnce(noting()(root), { root, environment: { ...process.env, SUPERCOV_ACTIVE_MUTANT: "src/a.js#3" }, log });
        assert.deepEqual(passed, { passed: true });
        assert.equal(readFileSync(join(root, "builds"), "utf8"), "-\n");
        assert.match(readFileSync(log, "utf8"), /broken here/);
        const failed = await buildOnce(noting(3)(root), { root, environment: process.env, log: join(root, "failed.log") });
        assert.deepEqual(failed, { passed: false, said: "exited 3: broken here" });
        // Nothing printed, nothing said but the code.
        const silent = await buildOnce([process.execPath, "-e", "process.exit(4)"], { root, environment: process.env, log: join(root, "silent.log") });
        assert.deepEqual(silent, { passed: false, said: "exited 4" });
        // A program that does not start, and one that cannot be named.
        const missing = await buildOnce([join(root, "no-such-build")], { root, environment: process.env, log: join(root, "missing.log") });
        assert.equal(missing.passed, false);
        assert.match(missing.said, /ENOENT/);
        const unnamed = await buildOnce([], { root, environment: process.env, log: join(root, "unnamed.log") });
        assert.equal(unnamed.passed, false);
        assert.match(unnamed.said, /file/);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});

// Windows starts an .exe itself, and what npm installs, .cmd files, through
// cmd.exe, which reads a line: each word is escaped so it stays one.
test("a command on Windows is started with the words it was given", () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-windows-command-"));
    try {
        for (const file of ["with space/node.exe", "with space/npx.cmd", "node_modules/.bin/tool.cmd", "own.bat", "later/node.cmd"]) {
            mkdirSync(dirname(join(root, file)), { recursive: true });
            writeFileSync(join(root, file), "");
        }
        const environment = { Path: `${join(root, "with space")};;${join(root, "later")}`, PathExt: ".exe;.bat;.cmd", ComSpec: "shell" };
        const command = (...words) => windowsCommand(words, root, environment);
        const words = ["--test", "t/a b.js", 'say "hi" & go', "%PATH%", "ends\\", 'a\\"b'];
        assert.deepEqual(command("node", ...words), { program: join(root, "with space/node.exe"), args: words, options: {} });
        const { program, args, options } = command("npx", ...words);
        assert.deepEqual([program, args.slice(0, 3), options], ["shell", ["/d", "/s", "/c"], { windowsVerbatimArguments: true }]);
        // What cmd.exe hands on: the line without its carets, its words quoted.
        const unescaped = (line) => line.replace(/\^(.)/g, "$1");
        assert.equal(unescaped(args[3]), `"${join(root, "with space/npx.cmd")} "--test" "t/a b.js" "say \\"hi\\" & go" "%PATH%" "ends\\\\" "a\\\\\\"b""`);
        // cmd.exe itself reads nothing in it but the spaces between them.
        const read = args[3].slice(1, -1).replace(/\^./g, "");
        assert.doesNotMatch(read, /[()\][%!"`<>&|;,*?]/);
        assert.equal(read.split(" ").length, words.length + 1);
        // A package's own tool hands its arguments on to a second reading.
        const own = command("node_modules/.bin/tool", "a&b").args[3];
        assert.ok(own.endsWith('^^^"a^^^&b^^^""'), own);
        assert.equal(command("./own", "x").program, "shell");
        // Nowhere to be found, or no program at all: left as given.
        assert.deepEqual(command("missing", "x"), { program: "missing", args: ["x"], options: {} });
        assert.deepEqual(windowsCommand([], root, {}), { program: undefined, args: [], options: {} });
        assert.deepEqual(windowsCommand(["node"], root, {}), { program: "node", args: [], options: {} });
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});

test("a command with a space in one of its words runs its jobs", async () => {
    const { verdicts } = await pass({
        tests, listed: [{ id: "kill-a" }, { id: "survive" }], files, rules: { "src/a.js#0": { a2: "fail" } },
        mutants: [mutant("kill-a", ["a2"]), mutant("survive", ["a1"])],
        command: (root) => {
            const copy = join(root, "a runner & more.mjs");
            copyFileSync(runner, copy);
            return [process.execPath, copy];
        },
    });
    assert.deepEqual([verdicts["kill-a"].status, verdicts.survive.status], ["killed", "survived"]);
});

test("a build that fails makes each mutant left to run an error that says so, and no job runs", async () => {
    const listed = [{ id: "kill-a" }, { id: "survive" }];
    const mutants = [mutant("kill-a", ["a2"]), mutant("survive", ["a1"]), mutant("decided", [], { decided: "survived" })];
    const { verdicts, summary } = await pass({ tests, mutants, listed, files, rules: { "kill-a": ["a2"] }, build: noting(3) });
    for (const id of ["kill-a", "survive"]) {
        assert.equal(verdicts[id].status, "error");
        assert.match(verdicts[id].reason, /^the command's build, `require\("node:fs"\)[^`]*process\.exit\(3\)`, did not pass without a mutant \(exited 3: broken here\), so it could not test this one$/);
    }
    assert.equal(verdicts.decided, undefined);
    assert.equal(summary.jobs, 0);
});

test("a pass with no mutant left to run does not build", async () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-strong-unbuilt-"));
    try {
        const { verdicts } = await pass({
            tests, listed: [], files, rules: {},
            mutants: [mutant("decided", [], { decided: "survived" })],
            build: () => noting()(root),
        });
        assert.deepEqual(verdicts, {});
        assert.equal(existsSync(join(root, "builds")), false);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});

test("a node:test job starts node with its own file in place of the command's patterns", () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-node-test-"));
    try {
        mkdirSync(join(root, "tests"));
        const file = "tests/a.test.ts";
        const job = (command) => commandFor(command, file, root, "node:test");
        assert.deepEqual(job(["node", "--import", "tsx", "--test", "--test-concurrency=1", "tests/**/*.test.ts"]), ["node", "--import", "tsx", "--test", "--test-concurrency=1", "./tests/a.test.ts"]);
        assert.deepEqual(job(["/usr/bin/node", "--test"]), ["/usr/bin/node", "--test", "./tests/a.test.ts"]);
        assert.deepEqual(job(["node", "--test", "tests", "x.test.mjs", "y.cts"]), ["node", "--test", "./tests/a.test.ts"]);
        assert.deepEqual(job(["NODE_ENV=test", "node", "-r", "x", "--test", "t/**"]), ["NODE_ENV=test", "node", "-r", "x", "--test", "./tests/a.test.ts"]);
        // In a shell's script, the one command of its tests' steps.
        assert.deepEqual(
            job(["sh", "-c", "node --import tsx --test --test-concurrency=1 --experimental-test-module-mocks 'tests/**/*.test.ts'"]),
            ["sh", "-c", "node --import tsx --test --test-concurrency=1 --experimental-test-module-mocks ./tests/a.test.ts"]);
        assert.deepEqual(job(["bash", "-c", "node --test --test-name-pattern 'a b' \"t/*\""]), ["bash", "-c", "node --test --test-name-pattern 'a b' ./tests/a.test.ts"]);
        // Anything else is started as it is.
        for (const command of [
            ["node", "--test", "--some-option", "value"],
            ["node", "--import"],
            ["node", "--test", "--", "a.test.js"],
            ["node", "a.test.js"],
            ["npm", "test"],
            ["sh", "-c", "node --test && echo done"],
            ["sh", "-c", "npm test"],
            ["sh", "-c", "node --test", "extra"],
            ["sh", "-e", "node --test"],
        ])
            assert.deepEqual(job(command), command, JSON.stringify(command));
        // Other runners are not narrowed.
        assert.deepEqual(commandFor(["node", "--test", "t/*"], file, root, "mocha"), ["node", "--test", "t/*"]);
        assert.equal(nodeTestWords([], file, root), undefined);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});

test("a pass whose node:test jobs cannot be narrowed to their file says so, once", async () => {
    const said = [];
    const error = console.error;
    console.error = (line) => said.push(String(line));
    try {
        const mutants = [mutant("kill-a", ["a2"]), mutant("c", ["c1"])];
        await pass({ tests, mutants, listed: mutants.map(({ id }) => ({ id })), rules: {}, files });
    }
    finally {
        console.error = error;
    }
    const whole = said.filter((line) => line.includes("each node:test job runs the whole command"));
    assert.equal(whole.length, 1, said.join("\n"));
    assert.match(whole[0], /no `\$`, `&&`/);
});

test("a shell script's words are read only where it is one simple command, and quoted back", () => {
    assert.deepEqual(shellWords("node --test 'a b' \"c d\" e\\ f"), ["node", "--test", "a b", "c d", "e f"]);
    assert.deepEqual(shellWords("a \"x\\\"y\\$z\\q\" '' \"\""), ["a", "x\"y$z\\q", "", ""]);
    assert.deepEqual(shellWords("  a\tb  "), ["a", "b"]);
    for (const script of ["a | b", "a && b", "a; b", "a > f", "a $B", "a \"$B\"", "a `b`", "a \"`b`\"", "(a)", "a\nb", "a #c", "~/a", "'a", "\"a", "a \\", "a \\\nb", "", "   "])
        assert.equal(shellWords(script), undefined, JSON.stringify(script));
    for (const word of ["plain", "./t/a.test.ts", "--x=1", "a b", "it's", "", "*"]) {
        const quoted = shellQuoted(word);
        assert.deepEqual(shellWords(`x ${quoted}`), ["x", word], quoted);
    }
    assert.equal(shellQuoted("--test-concurrency=1"), "--test-concurrency=1");
    assert.equal(shellQuoted("it's"), "'it'\\''s'");
});

test("AVA's own timeout reaches the verdict even before the job deadline", async () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-ava-limit-"));
    try {
        symlinkSync(resolve(import.meta.dirname, "../../node_modules"), join(root, "node_modules"), "junction");
        writeFileSync(join(root, "package.json"), '{"type":"module"}');
        mkdirSync(join(root, ".supercov/frontend-evidence"), { recursive: true });
        writeFileSync(join(root, ".supercov/frontend-evidence/mutants.json"), JSON.stringify({ files: { "src/a.js": [{ id: "hang" }] } }));
        writeFileSync(join(root, "a.test.js"), `
            import test from "ava";
            import { writeFileSync } from "node:fs";
            import { join } from "node:path";
            test("a1", async t => {
                if (process.env.SUPERCOV_ACTIVE_MUTANT !== "-")
                    await new Promise(() => setInterval(() => {}, 1000));
                writeFileSync(join(process.env.SUPERCOV_EVIDENCE_DIR, "a.mcdc.jsonl"), JSON.stringify({ testId: "a1", status: "passed", retry: 0 }));
                t.pass();
            });
        `);
        const resultsPath = join(root, "results.jsonl");
        await drive({
            root, resultsPath, workers: 1,
            command: ["npx", "ava", "--no-worker-threads", "--timeout=5s"],
            plan: { tests: [test_("a1", "a.test.js", 1, "ava")], mutants: [mutant("hang", ["a1"])] },
        });
        const records = readFileSync(resultsPath, "utf8").trim().split("\n").map(line => JSON.parse(line));
        assert.equal(records.find(record => record.id === "hang")?.status, "timeout", JSON.stringify(records));
        const summary = records.find(record => record.summary);
        assert.equal(summary.controls, 1);
        assert.equal(summary.residentJobs, summary.jobs);
    }
    finally {
        // Windows keeps the directory until the stopped AVA process has ended.
        // (Node 22's `rmSync` retries at once.)
        await rm(root, { recursive: true, force: true, maxRetries: 20 });
    }
});

test("node:test runs native TypeScript jobs in fresh processes with the command's flags", {
    skip: !process.allowedNodeEnvironmentFlags.has("--experimental-transform-types"),
}, async () => {
    const root = mkdtempSync(join(tmpdir(), "supercov-native-ts-"));
    try {
        mkdirSync(join(root, ".supercov/frontend-evidence"), { recursive: true });
        writeFileSync(join(root, ".supercov/frontend-evidence/mutants.json"), JSON.stringify({
            files: { "src/a.js": [{ id: "kill" }, { id: "live" }] },
        }));
        writeFileSync(join(root, "a.test.mts"), `
            import test from "node:test";
            import { appendFileSync, writeFileSync } from "node:fs";
            import { join } from "node:path";
            enum Value { First, Second }
            test("a1", () => {
                const status = process.env.SUPERCOV_ACTIVE_MUTANT === "src/a.js#" + Value.First ? "failed" : "passed";
                appendFileSync("jobs.jsonl", JSON.stringify([process.pid, process.execArgv]) + "\\n");
                writeFileSync(join(process.env.SUPERCOV_EVIDENCE_DIR, "a.mcdc.jsonl"), JSON.stringify({ testId: "a1", status }));
                if (status === "failed") throw Error("changed");
            });
        `);
        const environment = { ...process.env };
        delete environment.NODE_TEST_CONTEXT;
        delete environment.NODE_OPTIONS;
        delete environment.NODE_V8_COVERAGE;
        const resultsPath = join(root, "results.jsonl");
        const flags = ["--no-warnings", "--experimental-transform-types"];
        const plan = join(root, "plan.json");
        writeFileSync(plan, JSON.stringify({
            tests: [test_("a1", "a.test.mts")], mutants: [mutant("kill", ["a1"]), mutant("live", ["a1"])],
        }));
        const driver = resolve(import.meta.dirname, "../../runtime/javascript/strongJobs.mjs");
        const result = spawnSync(process.execPath, [driver, "--", "node", ...flags, "--test", "a.test.mts"], {
            cwd: root, encoding: "utf8", timeout: 30000,
            env: { ...environment, SUPERCOV_STRONG_PLAN: plan, SUPERCOV_STRONG_RESULTS: resultsPath },
        });
        assert.equal(result.status, 0, result.stderr);
        const lines = name => readFileSync(join(root, name), "utf8").trim().split("\n").map(line => JSON.parse(line));
        const records = lines("results.jsonl");
        const summary = records.find(record => record.summary);
        assert.equal(summary.residentJobs, summary.jobs);
        assert.equal(records.find(record => record.id === "kill")?.killedBy, "a.test.mts > a1");
        assert.equal(records.find(record => record.id === "live")?.status, "survived");
        const jobs = lines("jobs.jsonl");
        assert.equal(new Set(jobs.map(([pid]) => pid)).size, summary.jobs);
        for (const [, args] of jobs) assert.deepEqual(args.filter(arg => flags.includes(arg)).sort(), [...flags].sort());
    } finally {
        rmSync(root, { recursive: true, force: true });
    }
});
