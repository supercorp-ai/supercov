// The strong pass's driver for the runners whose processes are started with
// a mutant on (docs/design/strong-mutation.md): Jest, node:test, Mocha, AVA,
// node-tap, bun:test and Vitest Browser Mode. The engine starts it in place of
// the run's command, `node strongJobs.mjs -- <command>`, in the instrumented
// copy, with the plan (SUPERCOV_STRONG_PLAN) and where the verdicts go
// (SUPERCOV_STRONG_RESULTS).
//
// A command that builds and then tests (`sh -c "<build> && <tests>"`) is
// split by the engine: the driver runs the build once, before any job, and
// each job starts the tests' steps (`buildOnce`).
//
// Each job is one start of the command for one test file: the mutant on in
// every process from its start (SUPERCOV_ACTIVE_MUTANT), only the job's tests
// run (SUPERCOV_STRONG_JOB, read by the runner's adapter through
// strongJob.cjs), and the first failure stops it. The tests' outcomes are the
// adapter's own evidence records, in the job's own evidence directory. A
// fresh process per job is how these runners isolate a test file anyway: no
// mutant's module state, timers or process-wide changes reach another's.
//
// For each mutant: its candidate tests by test file, the cheapest first; the
// next file only while it lives. Each file runs first without a mutant (its
// baseline), with every test a mutant will run there; a test that fails there
// is no kill, and a file whose baseline fails or leaves a test out (a subtest
// whose parent was not chosen) runs whole from then on. A kill by a job that
// ran other tests than its baseline did is confirmed by running the job's
// tests again without the mutant. A job past 3x its baseline and 10 s is
// stopped: a timeout, unless a test had already failed. A stopped job may
// only have waited: on the jobs beside it (the CPU; Cargo's lock on a build
// directory, where each job builds Rust compiled to wasm), or on a machine
// busier than when its baseline ran (other work on it, beyond the pass's
// own). So its tests run again without the mutant, beside the same jobs
// (a control), and the mutant again after them, its limit 3x the slower of
// that run and its baseline, and 10 s: only a job past that is a timeout.
// Nothing waits for the machine to empty. A test file runs beside a copy of
// itself, as a pass runs many mutants against one file at once; one whose
// first baseline does not do there what it does alone (a fixed port, a fixed
// path) runs one job at a time from then on, and the pass says so.
import { fork, spawn } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { availableParallelism, constants, cpus, freemem, totalmem } from "node:os";
import { basename, delimiter, dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { recordedTestId } from "./runnerEvidence.cjs";

// A file whose baseline job took at most this long, the start of the command
// included, runs all its baseline's tests beside a mutant's own candidates
// rather than confirm a kill apart (`tryFile`).
const UNION_MS = 1_500;
// What a job costs beyond its tests' own time, in the order a mutant's
// files run: a start of the runner, or a resident runner's file setup.
const JOB_START_MS = 300;
// Vitest's node tests run here where the run also had browser tests, which
// Vitest's own driver cannot run beside them.
const RUNNERS = new Set(["jest", "mocha", "node:test", "ava", "tap", "bun:test", "vitest-browser", "vitest"]);

// The wasm output wrapper's source (strongWasmOut.cjs), written beside a
// pass's jobs as `wasm-bindgen` and `wasm-pack` where the pass switches Rust
// compiled to wasm.
export const WASM_OUT = "#!/usr/bin/env node\n// A strong pass over Rust compiled to wasm (strongJobs.mjs): each job that\n// starts the command builds the wasm again, and wasm-bindgen (or wasm-pack\n// build) writes its glue where every other job's tests load it. This stands\n// in for the tool on the jobs' PATH: the tool writes into a fresh directory\n// beside its output directory, and each file is then renamed into place, and\n// only where its bytes changed. A rebuild of the same wasm changes nothing,\n// and a test never reads a file half written. It notes that it ran (`used`\n// beside it), so the driver knows the wasm is built this way.\n// CommonJS, as Node loads a file without an extension.\nconst { spawnSync } = require(\"node:child_process\");\nconst { accessSync, constants, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } = require(\"node:fs\");\nconst { basename, delimiter, dirname, join, resolve } = require(\"node:path\");\n\nconst here = dirname(process.argv[1]);\nconst tool = basename(process.argv[1]);\nconst real = (process.env.PATH ?? \"\")\n    .split(delimiter)\n    .filter((directory) => directory && resolve(directory) !== here)\n    .map((directory) => join(directory, tool))\n    .find((candidate) => {\n        try {\n            accessSync(candidate, constants.X_OK);\n            return true;\n        }\n        catch {\n            return false;\n        }\n    });\nif (!real) {\n    console.error(`supercov: no ${tool} on PATH`);\n    process.exit(127);\n}\nconst args = process.argv.slice(2);\nconst passThrough = () => process.exit(spawnSync(real, args, { stdio: \"inherit\" }).status ?? 1);\n\n// The output directory the tool was asked for, and where it is in `args`.\nlet output;\nlet at = -1;\nfor (let index = 0; index < args.length; index += 1) {\n    const argument = args[index];\n    if (argument === \"--out-dir\" || (tool === \"wasm-pack\" && argument === \"-d\")) {\n        output = args[index + 1];\n        at = index + 1;\n        break;\n    }\n    if (argument.startsWith(\"--out-dir=\")) {\n        output = argument.slice(\"--out-dir=\".length);\n        at = index;\n        break;\n    }\n}\nlet base = process.cwd();\nif (tool === \"wasm-pack\") {\n    if (args[0] !== \"build\")\n        passThrough();\n    // wasm-pack reads its output directory against the crate's, `pkg`\n    // where none is given.\n    const crate = args.slice(1).find((argument, index, rest) => !argument.startsWith(\"-\") && ![\"-d\", \"--out-dir\", \"-t\", \"--target\", \"--scope\", \"--mode\", \"--out-name\", \"--profile\"].includes(rest[index - 1]));\n    base = resolve(crate ?? \".\");\n    output ??= \"pkg\";\n}\nif (output === undefined)\n    passThrough();\nconst target = resolve(base, output);\nconst fresh = `${target}.supercov-${process.pid}`;\nrmSync(fresh, { recursive: true, force: true });\nconst changed = [...args];\nif (at < 0)\n    changed.push(\"--out-dir\", fresh);\nelse if (changed[at].startsWith(\"--out-dir=\"))\n    changed[at] = `--out-dir=${fresh}`;\nelse\n    changed[at] = fresh;\nconst ran = spawnSync(real, changed, { stdio: \"inherit\" });\nif (ran.status === 0) {\n    const move = (from, to) => {\n        for (const name of readdirSync(from)) {\n            const source = join(from, name);\n            const destination = join(to, name);\n            if (statSync(source).isDirectory()) {\n                mkdirSync(destination, { recursive: true });\n                move(source, destination);\n                continue;\n            }\n            const same = existsSync(destination) && readFileSync(destination).equals(readFileSync(source));\n            if (!same)\n                renameSync(source, destination);\n        }\n    };\n    mkdirSync(target, { recursive: true });\n    move(fresh, target);\n    writeFileSync(join(here, \"used\"), \"\");\n}\nrmSync(fresh, { recursive: true, force: true });\nprocess.exit(ran.status ?? 1);\n";

// Every process the pass started that may still run: each job's command and
// each resident runner, in a process group of its own. They are stopped with
// the pass, which a terminal's Ctrl-C does not reach them through.
const started = new Set();

function track(child) {
    started.add(child);
    child.once("exit", () => started.delete(child));
    return child;
}

// Stops every process the pass started.
export function stopStarted() {
    for (const child of started)
        stop(child);
}

function parallelism(environment) {
    const given = Number(environment.SUPERCOV_STRONG_WORKERS);
    if (Number.isSafeInteger(given) && given > 0)
        return given;
    const available = typeof availableParallelism === "function" ? availableParallelism() : cpus().length;
    return Math.max(1, available - 1);
}

// A smaller CPU set than the host's makes its idle time unreliable.
// Keep at least a GiB or a quarter of the machine's memory free.
function availableCapacity(size) {
    const processors = cpus();
    let elapsed = 0, idle = 0;
    for (const { times } of processors) {
        elapsed += times.user + times.nice + times.sys + times.idle + times.irq;
        idle += times.idle;
    }
    const room = Math.min(process.availableMemory(), freemem());
    const spare = processors.length === size + 1 ? room - Math.max(2 ** 30, totalmem() / 4) : -1;
    return { elapsed, idle, spare };
}

// Lowest priority number first, first come first served among equals.
// Without load samples the limit stays fixed, including for serial jobs.
export function slots(size, sample) {
    let limit = size;
    const active = new Set();
    const waiting = [];
    let timer, previous;
    function activate(job) {
        job.begun = performance.now();
        active.add(job);
        run.peak = Math.max(run.peak, active.size);
    }
    function admit() {
        while (waiting.length && active.size < limit) {
            const job = waiting.shift();
            activate(job);
            job.resolve();
        }
    }
    function adjust() {
        const next = sample(size);
        const idle = (next.idle - previous.idle) / (next.elapsed - previous.elapsed);
        previous = next;
        const now = performance.now();
        let slow = 0;
        for (const job of active)
            if (now - job.begun >= 1000)
                slow += 1;
        if (!(next.spare >= 0) || !waiting.length)
            limit = size;
        else {
            // Try the CPU normally left for the coordinator first. Beyond
            // that, admit one extra job per long job, at most one per poll.
            // Up to six slots beyond twice the default can use a GiB each.
            const step = idle > (limit === size ? 0.12 : 0.2) ? 1 : idle < 0.04 ? -1 : 0;
            const extra = Math.min(6, size * 2, Math.floor(next.spare / 2 ** 30));
            limit = Math.max(size, Math.min(size * 2 + extra, size + 1 + slow, limit + step));
        }
        // Never interrupt a running test when the limit drops.
        admit();
    }
    async function run(work, priority = 0) {
        const job = { priority };
        if (sample && !timer) {
            previous = sample(size);
            timer = setInterval(adjust, 250);
            timer.unref();
        }
        if (active.size < limit)
            activate(job);
        else {
            await new Promise((resolve) => {
                job.resolve = resolve;
                const at = waiting.findIndex(other => other.priority > priority);
                waiting.splice(at < 0 ? waiting.length : at, 0, job);
            });
        }
        try {
            return await work();
        }
        finally {
            active.delete(job);
            admit();
            if (timer && !active.size) {
                clearInterval(timer);
                timer = undefined;
                limit = size;
            }
        }
    }
    run.peak = 0;
    return run;
}

// Every file under `directory`, recursively.
function filesUnder(directory) {
    let entries;
    try {
        entries = readdirSync(directory, { withFileTypes: true });
    }
    catch {
        return [];
    }
    return entries.flatMap((entry) => entry.isDirectory()
        ? filesUnder(join(directory, entry.name))
        : [join(directory, entry.name)]);
}

// Each test's outcome in a job's evidence: the last attempt's, where any
// record says more than `unknown` (Jest writes coverage and outcome apart),
// in the order the tests ended.
export function outcomes(directory) {
    const records = [];
    for (const path of filesUnder(directory)) {
        let text;
        try {
            text = readFileSync(path, "utf8");
        }
        catch {
            continue;
        }
        const lines = path.endsWith(".jsonl") ? text.split("\n") : path.endsWith(".json") ? [text] : [];
        for (const line of lines) {
            if (!line.trim())
                continue;
            try {
                records.push(JSON.parse(line));
            }
            catch {
                // A line cut short by a stopped process says nothing.
            }
        }
    }
    const tests = new Map();
    for (const record of records) {
        if (!(record?.testId || record?.registration) || (record.role && record.role !== "test"))
            continue;
        const testId = recordedTestId(record);
        const seen = tests.get(testId);
        const retry = record.retry ?? 0;
        const status = record.status ?? "unknown";
        if (!seen) {
            tests.set(testId, { status, retry });
            continue;
        }
        if (status === "unknown" && seen.status !== "unknown")
            continue;
        if (retry >= seen.retry || seen.status === "unknown")
            tests.set(testId, { status, retry: Math.max(retry, seen.retry) });
    }
    return new Map([...tests].map(([id, { status }]) => [id, status]));
}

// The command for one job: Bun's runner takes the file as an argument, as it
// loads every test file into one process; the other runners' adapters keep
// their runner from loading another file.
export function commandFor(command, file, root = process.cwd(), runner = undefined) {
    const [program, first] = command;
    // A tap test file is a program of its own, as tap's runner runs it (and
    // StrykerJS's tap runner): run by itself, beside other jobs, it shares
    // none of the working files tap's command keeps in the project.
    if (runner === "tap" && /\.[cm]?js$/.test(file))
        return [process.execPath, file];
    if (program && /^bun(?:\.exe)?$/.test(basename(program)) && first === "test")
        return [...command, `./${file}`];
    if (runner === "node:test") {
        const narrowed = nodeTestFor(command, file, root);
        if (narrowed)
            return narrowed;
    }
    return withoutNpx(command, root);
}

// Node's options that take a value as the next word (`--import tsx`); one
// written `--name=value` takes none.
const NODE_VALUE_OPTIONS = new Set([
    "--import", "--require", "-r", "--loader", "--experimental-loader", "--conditions", "-C",
    "--env-file", "--env-file-if-exists", "--input-type", "--title", "--inspect-port",
    "--test-reporter", "--test-reporter-destination", "--test-concurrency", "--test-timeout",
    "--test-name-pattern", "--test-skip-pattern", "--test-shard", "--test-isolation",
    "--test-coverage-include", "--test-coverage-exclude", "--test-coverage-branches",
    "--test-coverage-functions", "--test-coverage-lines", "--test-global-setup", "--watch-path",
]);

// `node [options] --test [patterns]` with the patterns replaced by the job's
// file, as words, or undefined where `words` is not such a command. Node
// starts a process for each test file its patterns name, and a file the job
// does not run still costs that process its start and its loaders: a job
// on supergateway, whose 227 files each load tsx, took 45 s to run one
// file's tests, and its baseline passed its limit beside the jobs next to it.
// A word that may be the value of an option this does not know (one that is
// no test file, directory or glob) leaves the command as it is.
export function nodeTestWords(words, file, root) {
    let at = 0;
    while (at < words.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(words[at]))
        at += 1;
    if (!/^node(?:\.exe)?$/.test(basename(words[at] ?? "")))
        return undefined;
    const kept = words.slice(0, at + 1);
    let test = false;
    for (let index = at + 1; index < words.length; index += 1) {
        const word = words[index];
        if (word === "--")
            return undefined;
        if (word === "--test") {
            test = true;
            kept.push(word);
            continue;
        }
        if (word.startsWith("-")) {
            kept.push(word);
            if (!word.includes("=") && NODE_VALUE_OPTIONS.has(word)) {
                if (index + 1 >= words.length)
                    return undefined;
                kept.push(words[++index]);
            }
            continue;
        }
        const names = /[*?[{]/.test(word) || /\.[cm]?[jt]sx?$/.test(word) || isDirectory(join(root, word));
        if (!names)
            return undefined;
    }
    return test ? [...kept, `./${file}`] : undefined;
}

function isDirectory(path) {
    try {
        return statSync(path).isDirectory();
    }
    catch {
        return false;
    }
}

// The command for a node:test job: `node ... --test` with only the job's
// file (`nodeTestWords`), itself or as the one command of a shell's `-c`
// script (the tests' steps of a command that builds first).
function nodeTestFor(command, file, root) {
    const [program, flag, script, ...rest] = command;
    if (/^(?:sh|bash|dash|zsh)$/.test(basename(program ?? "")) && flag === "-c" && typeof script === "string" && rest.length === 0) {
        const words = shellWords(script);
        const narrowed = words && nodeTestWords(words, file, root);
        return narrowed && [program, flag, narrowed.map(shellQuoted).join(" ")];
    }
    return nodeTestWords(command, file, root);
}

// A shell script's words, unquoted, where it is one simple command: no
// operator, substitution, expansion, redirection or line break outside
// single quotes. Undefined for any other script.
export function shellWords(script) {
    const words = [];
    let word;
    let single = false;
    let double = false;
    for (let index = 0; index < script.length; index += 1) {
        const c = script[index];
        if (single) {
            if (c === "'")
                single = false;
            else
                word += c;
            continue;
        }
        if (c === "\\") {
            const next = script[index + 1];
            if (next === undefined || next === "\n")
                return undefined;
            if (double && !"$`\"\\".includes(next))
                word = (word ?? "") + c;
            word = (word ?? "") + next;
            index += 1;
            continue;
        }
        if (double) {
            if (c === "\"")
                double = false;
            else if (c === "$" || c === "`")
                return undefined;
            else
                word += c;
            continue;
        }
        if (c === "'") {
            single = true;
            word ??= "";
            continue;
        }
        if (c === "\"") {
            double = true;
            word ??= "";
            continue;
        }
        if (c === " " || c === "\t") {
            if (word !== undefined)
                words.push(word);
            word = undefined;
            continue;
        }
        if ("|&;()<>$`\n\r#~".includes(c))
            return undefined;
        word = (word ?? "") + c;
    }
    if (single || double)
        return undefined;
    if (word !== undefined)
        words.push(word);
    return words.length ? words : undefined;
}

// A word as a POSIX shell reads it back: as it is where nothing in it is
// special, else in single quotes.
export function shellQuoted(word) {
    return /^[A-Za-z0-9_@%+=:,./-]+$/.test(word) ? word : `'${word.replaceAll("'", "'\\''")}'`;
}

// `npx <tool> ...` where the project has the tool: the tool itself. npx
// costs a start of npm's CLI before each job's, a third of a small suite's
// job.
export function withoutNpx(command, root) {
    const [program, ...rest] = command;
    if (!program || !/^npx(?:\.cmd)?$/.test(basename(program)) || process.platform === "win32")
        return command;
    const at = rest.findIndex((word) => !/^(?:-y|--yes|--no-install|--offline)$/.test(word));
    const tool = rest[at];
    if (at < 0 || !tool || tool.startsWith("-") || tool.includes("@") || tool.includes("/"))
        return command;
    const binary = join(root, "node_modules", ".bin", tool);
    return existsSync(binary) ? [binary, ...rest.slice(at + 1)] : command;
}

// The arguments a command gives Jest, where it starts Jest itself (`jest`,
// `npx jest`, `node_modules/.bin/jest`): a resident Jest parses them as
// Jest's CLI would.
export function jestArguments(command) {
    const at = command.findIndex((word) => /(?:^|[\\/])jest(?:\.js)?$/.test(word) || /jest-cli[\\/]bin[\\/]jest\.js$/.test(word));
    return at < 0 ? undefined : command.slice(at + 1);
}

// The arguments a command gives Mocha, where it starts Mocha itself.
export function mochaArguments(command) {
    const at = command.findIndex((word) => /(?:^|[\\/])_?mocha(?:\.js)?$/.test(word));
    return at < 0 ? undefined : command.slice(at + 1);
}

// The arguments a command gives AVA, where it starts AVA itself (`ava`,
// `npx ava`, `node_modules/.bin/ava`, AVA's `entrypoints/cli.mjs`).
export function avaArguments(command) {
    const at = command.findIndex((word) => /(?:^|[\\/])ava$/.test(word) || /ava[\\/]entrypoints[\\/]cli\.mjs$/.test(word));
    return at < 0 ? undefined : command.slice(at + 1);
}

// The arguments a command gives Vitest, where it starts Vitest itself
// (`vitest run`, `npx vitest`, `node_modules/.bin/vitest`).
export function vitestArguments(command) {
    const at = command.findIndex((word) => /(?:^|[\\/])vitest(?:\.m?js)?$/.test(word));
    return at < 0 ? undefined : command.slice(at + 1);
}

// Whether a project's .js files are CommonJS (its package.json has no
// `"type": "module"`).
export function packageIsCommonJs(root) {
    try {
        return JSON.parse(readFileSync(join(root, "package.json"), "utf8")).type !== "module";
    }
    catch {
        return true;
    }
}

// Resident runners (strongJestHost.mjs, strongMochaHost.mjs), each running one
// job at a time. A host whose job passes its limit is stopped, and the next
// job starts another.
function residentHosts({ script, args, root, environment, log, asCommand = false, execArgv }) {
    const idle = [];
    const all = new Set();
    const host = () => new Promise((resolveHost, rejectHost) => {
        const child = fork(fileURLToPath(new URL(`./${script}`, import.meta.url)), [], {
            cwd: root,
            env: environment,
            execArgv,
            stdio: ["ignore", "pipe", "pipe", "ipc"],
            detached: process.platform !== "win32",
        });
        // Its output is drained, and kept for whoever reads why a job failed.
        const keep = (chunk) => {
            try {
                appendFileSync(log, chunk);
            }
            catch {
                // The log is for reading only.
            }
        };
        child.stdout.on("data", keep);
        child.stderr.on("data", keep);
        track(child);
        all.add(child);
        child.once("exit", () => {
            all.delete(child);
            rejectHost(new Error("the resident runner ended before it was ready"));
        });
        child.on("message", function started(message) {
            if (message?.type === "started")
                child.send({ type: "init", args: args ?? [] });
            else if (message?.type === "ready") {
                child.off("message", started);
                if (message.error) {
                    stop(child);
                    rejectHost(new Error(message.error));
                }
                else
                    resolveHost(child);
            }
        });
        child.once("error", rejectHost);
    });
    let number = 0;
    return {
        async run(job, limitMs) {
            let child;
            try {
                child = idle.pop() ?? await host();
            }
            catch (error) {
                try {
                    appendFileSync(log, `[supercov] the resident runner did not start: ${error?.stack ?? error}\n`);
                }
                catch {
                    // The log is for reading only.
                }
                return { timedOut: false, error, notStarted: true };
            }
            const id = ++number;
            return new Promise((resolveRun) => {
                let settled = false;
                const settle = (outcome) => {
                    if (settled)
                        return;
                    settled = true;
                    clearTimeout(timer);
                    child.off("message", answered);
                    child.off("exit", exited);
                    resolveRun(outcome);
                };
                const answered = (message) => {
                    if (message?.type === "done" && message.id === id) {
                        // A host that can run no further job is stopped.
                        if (message.tainted)
                            stop(child);
                        else
                            idle.push(child);
                        settle({ timedOut: message.runnerTimedOut === true, error: message.error, fallback: message.fallback, tainted: message.tainted });
                    }
                };
                const exited = () => settle({ timedOut: false, error: "the resident runner ended" });
                const timer = setTimeout(() => {
                    stop(child);
                    settle({ timedOut: true });
                }, limitMs);
                child.on("message", answered);
                child.once("exit", exited);
                child.send({ type: "job", id, ...job });
            });
        },
        close() {
            for (const child of all)
                stop(child);
        },
        // Whether a job it stops at its limit, and a baseline that does not
        // pass in it, run again as commands (the runners whose jobs used to
        // start the command, and whose limits came from such a start).
        asCommand,
    };
}

function readTimeouts(path) {
    try {
        return readFileSync(path, "utf8").split("\n").filter(Boolean).map((line) => {
            try {
                return JSON.parse(line).mutant;
            }
            catch {
                return undefined;
            }
        });
    }
    catch {
        return [];
    }
}

function stop(child) {
    if (child.exitCode !== null || child.signalCode !== null)
        return;
    try {
        if (process.platform === "win32")
            spawn("taskkill", ["/pid", String(child.pid), "/T", "/F"], { stdio: "ignore" });
        else
            process.kill(-child.pid, "SIGKILL");
    }
    catch {
        try {
            child.kill("SIGKILL");
        }
        catch {
            // Already gone.
        }
    }
}

// A command as Windows starts it: an `.exe` by itself, and a `.cmd` or `.bat`
// file, which npm's tools are there, through cmd.exe with every word escaped
// (as cross-spawn does: twice for a package's own, which hands its arguments
// on). Handed over as one line (`shell: true`), a path with a space in it
// (`C:\Program Files\nodejs\node.exe`) was two words, and a quote or an `&`
// in an argument cmd.exe's own. The program is found as the engine finds one
// (process_supervision.rs, `find_program_with`); one that is nowhere is left
// for the system to say so.
export function windowsCommand([program, ...args], root, environment) {
    const variable = (name) => environment[Object.keys(environment).find((key) => key.toUpperCase() === name)];
    const extensions = (variable("PATHEXT") || ".COM;.EXE;.BAT;.CMD").split(";").filter(Boolean);
    const directories = !program ? [] : /[\\/]/.test(program) ? [root] : (variable("PATH") ?? "").split(";").filter(Boolean);
    const isFile = (path) => statSync(path, { throwIfNoEntry: false })?.isFile() ?? false;
    const found = directories
        .map((directory) => resolve(root, directory, program))
        .flatMap((path) => [...extensions.map((extension) => path + extension), ...(extname(path) ? [path] : [])])
        .find(isFile) ?? program;
    if (!/\.(?:bat|cmd)$/i.test(found))
        return { program: found, args, options: {} };
    const special = (text) => text.replace(/[()\][%!^"`<>&|;, *?]/g, "^$&");
    const word = (text) => {
        const once = special(`"${text.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\*)$/, "$1$1")}"`);
        return /node_modules[\\/]\.bin[\\/][^\\/]+$/i.test(found) ? special(once) : once;
    };
    return {
        program: variable("COMSPEC") || "cmd.exe",
        args: ["/d", "/s", "/c", `"${[special(found), ...args.map(word)].join(" ")}"`],
        options: { windowsVerbatimArguments: true },
    };
}

// Starts a command in a process group of its own, its output to be read.
function startCommand(command, root, environment) {
    const windows = process.platform === "win32";
    const [program, ...args] = command;
    const given = windows ? windowsCommand(command, root, environment) : { program, args };
    return track(spawn(given.program, given.args, {
        cwd: root,
        env: environment,
        stdio: ["ignore", "pipe", "pipe"],
        detached: !windows,
        windowsHide: true,
        ...given.options,
    }));
}

// Runs a command's build once, before any job (`--build`, where the engine
// split `sh -c "<build> && <tests>"`): its output goes to `log`. Whether it
// passed, and if not, what it said last.
export function buildOnce(build, { root, environment, log }) {
    return new Promise((resolveBuild) => {
        let child;
        try {
            // No mutant is on in the build: the switches are read while the
            // tests run, and the build is the same for every one.
            child = startCommand(build, root, { ...environment, SUPERCOV_ACTIVE_MUTANT: "-", SUPERCOV_STRONG_PLAN: "" });
        }
        catch (error) {
            resolveBuild({ passed: false, said: String(error?.message ?? error) });
            return;
        }
        const keep = (chunk) => {
            try {
                appendFileSync(log, chunk);
            }
            catch {
                // The log is for reading only.
            }
        };
        child.stdout.on("data", keep);
        child.stderr.on("data", keep);
        const done = (code, error) => {
            if (code === 0) {
                resolveBuild({ passed: true });
                return;
            }
            let output = "";
            try {
                output = readFileSync(log, "utf8");
            }
            catch {
                // Nothing was written.
            }
            const last = output.trim().split("\n").slice(-5).join("\n");
            resolveBuild({ passed: false, said: error ? String(error.message ?? error) : `exited ${code}${last ? `: ${last}` : ""}` });
        };
        child.once("error", (error) => done(null, error));
        child.once("close", (code) => done(code));
    });
}

export async function drive({ command, build, plan, resultsPath, root = process.cwd(), workers: requested, environment = process.env, graceMs = 10_000, baselineGraceMs = 60_000, aloneGraceMs = graceMs }) {
    const workers = requested ?? parallelism(environment);
    const started = Date.now();
    // Once the pass is told to stop (`stopped-at` beside the results), its
    // jobs are stopped under their tests: one that ends then says nothing of
    // its mutant, and no verdict is written (vitestStrongReporter.mjs).
    const stopping = join(dirname(resultsPath), "stopped-at");
    const write = (record) => {
        if (record.status !== undefined && existsSync(stopping))
            return;
        appendFileSync(resultsPath, `${JSON.stringify(record)}\n`);
    };
    const work = `${resultsPath}.jobs`;
    mkdirSync(work, { recursive: true });
    const tests = plan.tests;
    const byId = new Map(tests.map((test) => [test.id, test]));
    const handled = (test) => RUNNERS.has(test?.runner);
    // Every test file of the run under these runners: a job's adapter runs
    // none of their tests but the job's.
    const known = [...new Set(tests.filter(handled).map((test) => test.file).filter(Boolean))].sort();
    const testsOf = new Map();
    const runnerOf = new Map(tests.filter(handled).map((test) => [test.file, test.runner]));
    for (const test of tests) {
        if (!handled(test) || !test.file)
            continue;
        if (!testsOf.has(test.file))
            testsOf.set(test.file, []);
        testsOf.get(test.file).push(test);
    }
    // A node:test job runs only its file where the command can be told so;
    // where it cannot, every job runs the whole suite, and the pass says why.
    const nodeTestFile = [...runnerOf].find(([, runner]) => runner === "node:test")?.[0];
    if (nodeTestFile !== undefined && !nodeTestFor(command, nodeTestFile, root))
        console.error(`[supercov] each node:test job runs the whole command, \`${command.join(" ")}\`: only \`node [options] --test [files, directories or globs]\`, itself or as the one command of \`sh -c\` with no \`$\`, \`&&\`, \`|\`, \`;\` or redirection, can be narrowed to one test file. Name the test files in the command (\`node --test test/\`), or build before it in a step of its own`);

    // The copy's own list: the mutant at each index must be the run's, and
    // one the instrumenter could not place has no switch to turn on.
    let listed = {};
    try {
        listed = JSON.parse(readFileSync(join(root, ".supercov/frontend-evidence/mutants.json"), "utf8")).files ?? {};
    }
    catch {
        listed = {};
    }
    const idOf = (file, entry) => entry.id ||
        `${file}:${entry.start?.[0]}:${entry.start?.[1]}-${entry.end?.[0]}:${entry.end?.[1]}:${entry.mutator}:${entry.replacement}`;
    const indexes = new Map();
    for (const [file, entries] of Object.entries(listed))
        entries.forEach((entry, index) => indexes.set(idOf(file, entry), { index, entry }));

    // A command that starts Jest or Mocha itself: its jobs run in resident
    // runners, one per worker, rather than start the command each.
    const residentAllowed = environment.SUPERCOV_STRONG_RESIDENT !== "0";
    const jestArgs = residentAllowed ? jestArguments(withoutNpx(command, root)) : undefined;
    const mochaArgs = residentAllowed ? mochaArguments(withoutNpx(command, root)) : undefined;
    const jestHosts = residentHosts({ script: "strongJestHost.mjs", args: jestArgs, root, environment, log: join(work, "jest-hosts.log") });
    const mochaHosts = residentHosts({ script: "strongMochaHost.mjs", args: mochaArgs, root, environment, log: join(work, "mocha-hosts.log") });
    // A suite of ES modules, which cannot be loaded again in one thread,
    // runs each job in a fresh thread of a resident Mocha
    // (SUPERCOV_STRONG_MOCHA_ESM=process: a process per job instead).
    const esmHosts = residentHosts({ script: "strongMochaHost.mjs", args: mochaArgs, root, environment: { ...environment, SUPERCOV_MOCHA_FRESH_WORKERS: "1" }, log: join(work, "mocha-esm-hosts.log") });
    const esmResident = process.env.SUPERCOV_STRONG_MOCHA_ESM !== "process";
    // Vitest Browser Mode: a resident Vitest, its Vite server and its
    // browser kept for job after job, each job in fresh browser contexts
    // (strongVitestHost.mjs). A file it cannot run as a command would runs
    // as a command from then on (`commandOnly`).
    const vitestArgs = residentAllowed ? vitestArguments(withoutNpx(command, root)) : undefined;
    const vitestHosts = residentHosts({ script: "strongVitestHost.mjs", args: vitestArgs, root, environment: { ...environment, SUPERCOV_STRONG_PLAN: "" }, log: join(work, "vitest-hosts.log"), asCommand: true });
    const commandOnly = new Set();
    // AVA: a resident AVA, its command's options worked out once, each job's
    // test files in fresh workers as the command's own run makes them
    // (strongAvaHost.mjs).
    const avaArgs = residentAllowed ? avaArguments(withoutNpx(command, root)) : undefined;
    const avaHosts = residentHosts({ script: "strongAvaHost.mjs", args: avaArgs, root, environment: { ...environment, SUPERCOV_STRONG_PLAN: "" }, log: join(work, "ava-hosts.log"), asCommand: true });
    // A native TypeScript flag applies both to the coordinator and to
    // every isolated test child. Keep the original order of those flags.
    // Loaders, test options, wrappers and rebuilds still need the command.
    const nodeArgs = nodeTestFile && nodeTestWords(command, nodeTestFile, root);
    const flags = nodeArgs?.slice(1, -1).filter(word => word !== "--test");
    const nodeResident = residentAllowed && !environment.SUPERCOV_WASM_STRONG && nodeArgs?.[0] === "node" &&
        flags.length === nodeArgs.length - 3 && flags.every(word =>
            word === "--experimental-transform-types" || word === "--experimental-strip-types" ||
            word === "--no-warnings" || word === "--enable-source-maps") &&
        !process.execArgv.length && !environment.NODE_TEST_CONTEXT && !environment.NODE_V8_COVERAGE &&
        (!environment.NODE_OPTIONS || environment.NODE_OPTIONS.startsWith("--enable-source-maps --import=" + new URL("./register.mjs", import.meta.url).href + " --require="));
    const nodeHosts = residentHosts({ script: "strongNodeHost.mjs", root, environment, execArgv: flags, log: join(work, "node-test-hosts.log"), asCommand: true });
    const commonJs = packageIsCommonJs(root);
    const broken = new Set();
    const residentFor = (file) => {
        const runner = runnerOf.get(file);
        if (broken.has(runner))
            return undefined;
        if (runner === "node:test" && nodeResident && !commandOnly.has(file))
            return nodeHosts;
        if (runner === "jest" && jestArgs)
            return jestHosts;
        if (runner === "mocha" && mochaArgs && (/\.cjs$/.test(file) || (commonJs && /\.js$/.test(file))))
            return mochaHosts;
        if (runner === "mocha" && mochaArgs && esmResident)
            return esmHosts;
        if (runner === "vitest-browser" && vitestArgs && !commandOnly.has(file))
            return vitestHosts;
        if (runner === "ava" && avaArgs && !commandOnly.has(file))
            return avaHosts;
        return undefined;
    };
    // Rust compiled to wasm (SUPERCOV_WASM_STRONG): a job that starts the
    // command builds the wasm again, writing it where every other job's
    // tests load it, so where any file's jobs start the command, one job
    // runs at a time.
    const rebuilds = Boolean(process.env.SUPERCOV_WASM_STRONG) && known.some((file) => !residentFor(file));
    // wasm-bindgen and wasm-pack build, first on the jobs' PATH, write the
    // glue so that a rebuild of the same wasm changes nothing in place
    // (strongWasmOut.cjs). Jobs start one at a time until one of them ran
    // (it notes that it did): a build that writes its wasm another way
    // keeps them so.
    const wasmTools = join(work, "wasm-tools");
    if (rebuilds) {
        mkdirSync(wasmTools, { recursive: true });
        for (const name of ["wasm-bindgen", "wasm-pack"])
            writeFileSync(join(wasmTools, name), WASM_OUT, { mode: 0o755 });
    }
    const wasmOutUsed = () => existsSync(join(wasmTools, "used"));
    const adaptive = nodeResident && !rebuilds && workers > 1 && requested === undefined &&
        !environment.SUPERCOV_STRONG_WORKERS && typeof process.availableMemory === "function" &&
        known.every(file => residentFor(file) === nodeHosts);
    const parallel = slots(workers, adaptive ? availableCapacity : undefined);
    const serial = slots(1);
    const run = !rebuilds ? parallel : async (work, priority) => {
        if (wasmOutUsed())
            return parallel(work, priority);
        let handed = false;
        const result = await serial(async () => {
            if (wasmOutUsed()) {
                handed = true;
                return undefined;
            }
            return work();
        });
        return handed ? parallel(work, priority) : result;
    };
    const profile = { jobs: 0, baselines: 0, confirmations: 0, overturned: 0, stopped: 0, controls: 0, jobMs: 0, residentJobs: 0, residentFallbacks: 0, oneAtATime: [] };
    // Test files that do not run as they should beside a copy of
    // themselves: one job of each at a time, in turn.
    const oneAtATime = new Map();
    let jobNumber = 0;

    // One start of the command: `tests` of `file` (null: all of them), with
    // `mutant` on (null: none), stopped at `limitMs`. A job of a mutant's
    // later batch (`priority` 1, 2, ...) waits behind every first file's,
    // so that the kills most mutants get at once come first, and a
    // survivor's many files fill what is left. A job of a file that runs one
    // at a time waits for the file's job before it, then for a slot.
    function job({ mutant, file, tests: chosen, bail, limitMs, priority = 0, command: asCommand = false, handle }) {
        const start = (work) => {
            const before = oneAtATime.get(file);
            if (before === undefined)
                return run(work, priority);
            const mine = before.then(() => run(work, priority));
            oneAtATime.set(file, mine.catch(() => undefined));
            return mine;
        };
        return start(() => new Promise((resolveJob) => {
            const number = ++jobNumber;
            profile.jobs += 1;
            const directory = join(work, String(number));
            const evidence = join(directory, "evidence");
            mkdirSync(evidence, { recursive: true });
            const spec = join(directory, "job.json");
            writeFileSync(spec, JSON.stringify({ files: { [file]: chosen === null ? null : [...chosen] }, known, bail, mutant: mutant ? `${mutant.file}#${mutant.index}` : null }));
            const results = join(directory, "results.jsonl");
            const begun = Date.now();
            const resident = asCommand ? undefined : residentFor(file);
            // A job's outcome, read from its evidence; then its directory is
            // removed, as nothing after reads it (a job's evidence ran to
            // 24 MB on nanoid, a gigabyte a pass).
            const read = (outcome) => {
                const statuses = outcomes(evidence);
                if (environment.SUPERCOV_STRONG_KEEP !== "1")
                    rmSync(directory, { recursive: true, force: true });
                return { ...outcome, statuses };
            };
            // A runner's own command, started for this job alone.
            const spawnJob = () => {
                try {
                    const overrides = {
                        // What tap's runner gives each test file it starts.
                        ...(runnerOf.get(file) === "tap" ? { TAP_CHILD_ID: String(number) } : {}),
                        SUPERCOV_EVIDENCE_DIR: evidence,
                        SUPERCOV_STRONG_JOB: spec,
                        SUPERCOV_ACTIVE_MUTANT: mutant ? `${mutant.file}#${mutant.index}` : "-",
                        SUPERCOV_STRONG_RESULTS: results,
                        // Only this driver reads the plan: Vitest's and
                        // Playwright's configurations would drive their own.
                        SUPERCOV_STRONG_PLAN: "",
                        ...(rebuilds ? { PATH: `${wasmTools}${delimiter}${environment.PATH ?? ""}` } : {}),
                    };
                    // Supercov's preload, in this process too, gives every child
                    // this process's own Supercov settings over the ones it is
                    // given: the job's are this process's while it starts.
                    const saved = Object.fromEntries(Object.keys(overrides).map((name) => [name, process.env[name]]));
                    Object.assign(process.env, overrides);
                    let child;
                    try {
                        child = startCommand(commandFor(command, file, root, runnerOf.get(file)), root, { ...environment, ...overrides });
                    }
                    finally {
                        for (const [name, value] of Object.entries(saved)) {
                            if (value === undefined)
                                delete process.env[name];
                            else
                                process.env[name] = value;
                        }
                    }
                    // Its output is read by no one: drained, so the job never
                    // waits on a full pipe.
                    child.stdout.resume();
                    child.stderr.resume();
                    let timedOut = false;
                    const expire = () => {
                        timedOut = true;
                        profile.stopped += 1;
                        stop(child);
                    };
                    let timer = setTimeout(expire, Math.min(2_147_483_647, handle?.limitMs ?? limitMs));
                    // A job started beside its control is given its limit
                    // once the control ends, or starts with it.
                    if (handle)
                        handle.setLimit = (ms) => {
                            clearTimeout(timer);
                            timer = setTimeout(expire, Math.min(2_147_483_647, Math.max(0, begun + ms - Date.now())));
                        };
                    const finish = (code, error) => {
                        clearTimeout(timer);
                        profile.jobMs += Date.now() - begun;
                        const mutantKey = mutant ? `${mutant.file}#${mutant.index}` : undefined;
                        resolveJob(read({
                            timedOut,
                            mutantTimedOut: mutantKey !== undefined && readTimeouts(`${results}.timeouts.jsonl`).includes(mutantKey),
                            exitCode: code,
                            error,
                            durationMs: Date.now() - begun,
                        }));
                    };
                    child.on("error", (error) => finish(null, error));
                    child.on("close", (code) => finish(code));
                }
                catch (error) {
                    resolveJob(read({ timedOut: false, mutantTimedOut: false, exitCode: null, error, durationMs: 0 }));
                }
            };
            if (!resident) {
                spawnJob();
                return;
            }
            // A resident runner runs the job (strongJestHost.mjs,
            // strongMochaHost.mjs); one that cannot start leaves its runner's
            // jobs to the command.
            const environmentOfJob = {
                SUPERCOV_EVIDENCE_DIR: evidence,
                SUPERCOV_STRONG_JOB: spec,
                SUPERCOV_STRONG_RESULTS: results,
                SUPERCOV_STRONG_PLAN: "",
            };
            resident.run({ file: join(root, file), mutant: mutant ? { file: mutant.file, index: mutant.index } : null, environment: environmentOfJob }, limitMs).then(({ timedOut, error, notStarted, fallback, tainted }) => {
                if (notStarted) {
                    broken.add(runnerOf.get(file));
                    spawnJob();
                    return;
                }
                // The resident runner did not run the job as the command
                // would have: the command runs it, from a clean slate.
                if (fallback !== undefined) {
                    profile.residentFallbacks += 1;
                    try {
                        appendFileSync(join(work, "resident-fallbacks.log"), `${file}: ${fallback}\n`);
                    }
                    catch {
                        // The log is for reading only.
                    }
                    if (tainted)
                        broken.add(runnerOf.get(file));
                    else
                        commandOnly.add(file);
                    rmSync(evidence, { recursive: true, force: true });
                    mkdirSync(evidence, { recursive: true });
                    rmSync(`${results}.timeouts.jsonl`, { force: true });
                    spawnJob();
                    return;
                }
                if (tainted)
                    broken.add(runnerOf.get(file));
                profile.residentJobs += 1;
                if (timedOut)
                    profile.stopped += 1;
                profile.jobMs += Date.now() - begun;
                const mutantKey = mutant ? `${mutant.file}#${mutant.index}` : undefined;
                resolveJob(read({
                    timedOut,
                    resident: resident.asCommand,
                    mutantTimedOut: mutantKey !== undefined && readTimeouts(`${results}.timeouts.jsonl`).includes(mutantKey),
                    exitCode: error ? 1 : 0,
                    error,
                    durationMs: Date.now() - begun,
                }));
            });
        }));
    }

    // What a file does without a mutant: once with every test a mutant will
    // run there, and, where that cannot stand for the file, once whole.
    const files = new Map();
    const fileState = (file) => {
        if (!files.has(file))
            files.set(file, { union: new Set(), wholeNeeded: false, subset: undefined, whole: undefined });
        return files.get(file);
    };
    const confirmations = new Map();
    const cost = (file, chosen) => (chosen ? [...chosen] : (testsOf.get(file) ?? []).map((test) => test.id))
        .reduce((sum, id) => sum + (byId.get(id)?.durationMs ?? 1_000), 0);
    const baselineLimit = (file, chosen) => 3 * Math.max(cost(file, chosen), plan.fileWallMs?.[file] ?? 0) + baselineGraceMs;
    const passedAll = (result, chosen) => !result.timedOut && [...chosen].every((id) => result.statuses.get(id) === "passed");
    // A file's first baseline: two copies at once, where the pass runs jobs
    // side by side. Where the copies end alike, the file runs beside itself
    // as it does alone; where they do not, its jobs run one at a time from
    // then on, and its baseline runs again so.
    const probed = new Set();
    const alike = (one, other) => one.timedOut === other.timedOut
        && one.statuses.size === other.statuses.size
        && [...one.statuses].every(([id, status]) => other.statuses.get(id) === status);
    async function baselineJob(spec) {
        if (workers < 2 || probed.has(spec.file) || oneAtATime.has(spec.file)) {
            const result = await job(spec);
            return result.timedOut && !result.resident ? job(spec) : result;
        }
        probed.add(spec.file);
        const [one, other] = await Promise.all([job(spec), job(spec)]);
        if (!one.timedOut && alike(one, other))
            return one;
        oneAtATime.set(spec.file, Promise.resolve());
        profile.oneAtATime.push(spec.file);
        const reason = one.timedOut && other.timedOut
            ? "timed out in both parallel baselines"
            : "does not run beside a copy of itself as it runs alone (a fixed port or path?)";
        console.error(`[supercov] ${spec.file} ${reason}: its jobs run one at a time`);
        return job(spec);
    }
    async function wholeBaseline(file) {
        const state = fileState(file);
        state.whole ??= (async () => {
            const once = async () => {
                profile.baselines += 1;
                const result = await baselineJob({ mutant: null, file, tests: null, bail: false, limitMs: baselineLimit(file, null) });
                const passing = new Set([...result.statuses].filter(([, status]) => status === "passed").map(([id]) => id));
                return { ...result, passing, finished: !result.timedOut && passing.size > 0 };
            };
            return commandWhereResidentFails(file, once, (result) => result.finished && [...result.statuses.values()].every((status) => status === "passed" || status === "skipped"));
        })();
        return state.whole;
    }
    // A baseline the resident runner ran that did not pass as it should is
    // run again as a command, and the file's jobs are the command's from
    // then on: what a test does without a mutant is the command's to say.
    async function commandWhereResidentFails(file, once, clean) {
        const result = await once();
        if (!result.resident || clean(result))
            return result;
        commandOnly.add(file);
        return once();
    }
    // The baseline a mutant's job in `file` is judged by: the subset's where
    // it stood for the file, else the whole file's.
    async function baselineFor(file) {
        const state = fileState(file);
        if (!state.wholeNeeded && state.union.size > 0) {
            state.subset ??= (async () => {
                const once = async () => {
                    profile.baselines += 1;
                    const chosen = new Set(state.union);
                    const result = await baselineJob({ mutant: null, file, tests: chosen, bail: false, limitMs: baselineLimit(file, chosen) });
                    return { ...result, chosen, finished: passedAll(result, chosen) };
                };
                return commandWhereResidentFails(file, once, (result) => result.finished);
            })();
            const subset = await state.subset;
            if (subset.finished)
                return subset;
            state.wholeNeeded = true;
        }
        return { ...(await wholeBaseline(file)), chosen: null };
    }
    // The tests a kill ran, again without the mutant: whether the killing
    // test fails without it too.
    async function failsWithout(file, chosen, killer, limitMs) {
        const key = `${file}\0${[...chosen].sort().join("\0")}`;
        if (!confirmations.has(key)) {
            profile.confirmations += 1;
            confirmations.set(key, job({ mutant: null, file, tests: chosen, bail: false, limitMs }));
        }
        const result = await confirmations.get(key);
        return result.timedOut || result.statuses.get(killer) !== "passed";
    }

    // A mutant against one file's tests: killed, timeout, or alive.
    async function tryFile(mutant, group, priority) {
        let baseline = group.whole ? { ...(await wholeBaseline(group.file)), chosen: null } : await baselineFor(group.file);
        if (!baseline.finished)
            return { status: "error", reason: `${group.file} does not finish without a mutant, so it could not test this one`, tests: 0 };
        let whole = group.whole || baseline.chosen === null;
        for (;;) {
            // Where the baseline's tests take little time beside a start of
            // the command, the job runs them all: a kill is then judged by a
            // baseline that ran the same tests, and needs no confirmation.
            const cheap = !whole && baseline.chosen && baseline.durationMs <= UNION_MS;
            const chosen = whole ? null : new Set(cheap ? [...baseline.chosen, ...group.tests] : group.tests);
            const excluded = whole ? (testId) => !baseline.passing.has(testId) : () => false;
            const limitMs = 3 * baseline.durationMs + graceMs;
            // A test that fails without the mutant must not stop the job.
            const bail = !whole || [...baseline.statuses.values()].every((status) => status === "passed");
            let result = await job({ mutant, file: group.file, tests: chosen, bail, limitMs, priority });
            const killerIn = (outcome) => [...outcome.statuses].find(([id, status]) => status === "failed" && (chosen === null || chosen.has(id)) && !excluded(id))?.[0];
            // Past its limit with nothing failed: it may only have waited, on
            // the jobs beside it or on a machine busier than when its
            // baseline ran. It runs again beside the same tests without the
            // mutant (a control), under the same load, and its limit is 3x
            // the slower of the control and its baseline, and the grace: at
            // the machine's speed now. Neither waits for the machine to
            // empty, which, with long jobs, kept it half idle.
            if (result.timedOut && !result.mutantTimedOut && killerIn(result) === undefined) {
                profile.controls += 1;
                // A resident runner's limit is tighter than a command's, which
                // starts the runner and the browser within it: the job runs
                // again as a command, with a command's limit.
                // Only AVA's API reports its own inactivity timeout. Keep that
                // signal on the retry rather than losing it in a command exit.
                const asCommand = result.resident && runnerOf.get(group.file) !== "ava";
                const controlLimit = baselineLimit(group.file, chosen);
                const limitAfter = (control) => 3 * Math.max(baseline.durationMs, control.durationMs) + aloneGraceMs;
                const control = { mutant: null, file: group.file, tests: chosen, bail: false, limitMs: controlLimit, priority: -1, command: asCommand };
                // A resident runner cannot change a job's limit once it
                // runs: the control first, then the mutant. (A file that
                // runs one job at a time runs them so anyway, its control
                // queued first.)
                if (!asCommand && residentFor(group.file)) {
                    const now = await job(control);
                    result = await job({ mutant, file: group.file, tests: chosen, bail, limitMs: limitAfter(now), priority: -1, command: asCommand });
                }
                else {
                    // Its limit is the longest the control could set, until
                    // the control ends and sets it. The control is queued
                    // first: with one slot, it runs first.
                    const handle = { limitMs: limitAfter({ durationMs: controlLimit }) };
                    const controlled = job(control);
                    const pending = job({ mutant, file: group.file, tests: chosen, bail, limitMs: handle.limitMs, priority: -1, command: asCommand, handle });
                    const now = await controlled;
                    handle.limitMs = limitAfter(now);
                    handle.setLimit?.(handle.limitMs);
                    result = await pending;
                }
            }
            const ran = [...result.statuses].filter(([id, status]) => status !== "skipped" && (chosen === null || chosen.has(id)));
            const killer = killerIn(result);
            if (result.mutantTimedOut)
                return { status: "timeout", reason: "the mutant's evaluations passed its limit", tests: ran.length };
            if (killer === undefined) {
                if (result.timedOut)
                    return { status: "timeout", reason: `${group.file} did not finish within its limit`, tests: ran.length };
                // A test the baseline ran that this job never reported: the
                // test file stopped short.
                const expected = whole ? [...baseline.passing] : [...chosen];
                if (expected.some((id) => !result.statuses.has(id)))
                    return { status: "killed", killedBy: group.file, reason: "the test file did not finish", tests: ran.length };
                return { status: "alive", tests: ran.length };
            }
            const name = byId.get(killer)?.name ?? killer;
            // Judged by a baseline that ran the same tests: certain.
            const same = whole || (baseline.chosen !== null && baseline.chosen.size === chosen.size && [...chosen].every((id) => baseline.chosen.has(id)));
            if (same || !(await failsWithout(group.file, chosen, killer, baselineLimit(group.file, chosen))))
                return { status: "killed", killedBy: name, tests: ran.length };
            // The killing test fails without the mutant too, with only these
            // tests before it: the mutant runs again with its file whole.
            profile.overturned += 1;
            baseline = { ...(await wholeBaseline(group.file)), chosen: null };
            if (!baseline.finished)
                return { status: "error", reason: `${group.file} does not finish without a mutant, so it could not test this one`, tests: 0 };
            whole = true;
        }
    }

    // Each test file's kills over the mutants it ran so far in the pass: a
    // mutant's next file is the one likeliest to kill it for its cost, as the
    // Vitest driver orders its copies. Most killed mutants die in their first
    // file, and the cheapest file is often not the one that kills.
    const killsOf = new Map();
    const localKills = new Map();
    async function runMutant(mutant, groups, elsewhere) {
        const begun = Date.now();
        let ran = 0;
        let unjudged;
        const left = [...groups];
        // A file that caught other changes in this function gets an
        // earlier turn. Only a fresh kill counts. A timeout or an earlier
        // run's verdict tells us nothing about the next mutant here.
        const key = mutant.function && `${mutant.file}\0${mutant.function}`;
        const nearby = key ? localKills.get(key) ?? new Map() : undefined;
        if (nearby)
            localKills.set(key, nearby);
        // Give nearby kills a discount on the fixed job startup estimate.
        // Never discount the file's measured test time. A slow integration
        // test can otherwise crowd out a fast unit test after enough kills.
        const score = (group) => {
            const seen = killsOf.get(group.file) ?? { ran: 0, kills: 0 };
            const chance = (seen.kills + 1) / (seen.ran + 2);
            const startup = JOB_START_MS / (1 + (nearby?.get(group.file) ?? 0));
            return chance / (group.cost + startup);
        };

        // An earlier killer only orders a file this pass will already
        // run. A miss continues the same batches and controls.
        const hinted = mutant.previousKiller;
        const first = hinted === undefined ? -1 : left.findIndex(group => group.tests.includes(hinted));
        // Its first file alone, as most killed mutants die in it; then the
        // rest in batches of 4, 16, ... side by side, the likeliest first: a
        // survivor needs them all, and one after another its files were the
        // pass's longest wait (luxon: a module-level mutant's 58 test files).
        for (let size = 1, stage = 0; left.length > 0; size *= 4, stage += 1) {
            const batch = [];
            while (batch.length < size && left.length > 0) {
                // Ties go to the cheapest, as the groups are sorted by cost.
                const at = stage === 0 && first >= 0
                    ? first
                    : left.reduce((best, group, index) => (score(group) > score(left[best]) ? index : best), 0);
                batch.push(...left.splice(at, 1));
            }
            // Keep the workers busy across mutants. For a wide batch, stop
            // handing out files after a kill. Finish all earlier files so
            // the first kill in batch order still wins, even on a timeout.
            const verdicts = [];
            const queue = batch.entries();
            let killed = false;
            const width = Math.min(batch.length, Math.ceil(workers / remaining));
            await Promise.all(Array.from({ length: width }, async () => {
                for (const [index, group] of queue) {
                    if (killed)
                        break;
                    const verdict = await tryFile(mutant, group, stage);
                    const seen = killsOf.get(group.file) ?? { ran: 0, kills: 0 };
                    seen.ran += 1;
                    if (verdict.status === "killed" || verdict.status === "timeout")
                        seen.kills += 1;
                    killsOf.set(group.file, seen);
                    if (nearby && verdict.status === "killed")
                        nearby.set(group.file, (nearby.get(group.file) ?? 0) + 1);
                    verdicts[index] = verdict;
                    if (verdict.status === "killed")
                        killed = true;
                }
            }));
            ran += verdicts.reduce((sum, verdict) => sum + verdict.tests, 0);
            // A kill decides it, then a timeout. A file that could not test
            // it decides nothing while another may kill it: it is an error
            // only once every file has run and none did.
            const verdict = ["killed", "timeout"]
                .map((status) => verdicts.find((one) => one.status === status))
                .find(Boolean);
            if (verdict) {
                write({ id: mutant.id, status: verdict.status, ...(verdict.killedBy ? { killedBy: verdict.killedBy } : {}), tests: ran, durationMs: Date.now() - begun, ...(verdict.reason ? { reason: verdict.reason } : {}) });
                return;
            }
            unjudged ??= verdicts.find((one) => one.status === "error");
        }
        if (unjudged) {
            write({ id: mutant.id, status: "error", tests: ran, durationMs: Date.now() - begun, reason: unjudged.reason });
            return;
        }
        // A mutant that candidates under another runner may still kill is
        // not a survivor this pass can tell.
        if (elsewhere.size > 0) {
            write({ id: mutant.id, status: "error", tests: ran, durationMs: Date.now() - begun, reason: `its other candidates ran under ${[...elsewhere].sort().join(", ")}, which this pass does not run` });
            return;
        }
        write({ id: mutant.id, status: "survived", tests: ran, durationMs: Date.now() - begun });
    }

    // The command's build, once: every job runs the tests' steps alone. A
    // build that fails leaves no mutant a job could test.
    let unbuilt;
    if (build && plan.mutants.some((planned) => !planned.decided)) {
        const built = await buildOnce(build, { root, environment, log: join(work, "build.log") });
        if (!built.passed)
            unbuilt = `the command's build, \`${build.at(-1)}\`, did not pass without a mutant (${built.said}), so it could not test this one`;
    }
    const pending = [];
    for (const planned of plan.mutants) {
        if (planned.decided)
            continue;
        if (unbuilt !== undefined) {
            write({ id: planned.id, status: "error", reason: unbuilt, tests: 0, durationMs: 0 });
            continue;
        }
        // A Rust mutant (Rust compiled to wasm) is switched by its index in
        // its file's list, as the pass's build placed it.
        const found = planned.language === "rust" ? { index: planned.index, entry: {} } : indexes.get(planned.id);
        if (!found) {
            write({ id: planned.id, status: "error", reason: "the copy lists no such mutant: the source changed since the run", tests: 0, durationMs: 0 });
            continue;
        }
        if (found.entry.unplaceable) {
            write({ id: planned.id, status: "unplaceable", reason: `no switch could be placed (${found.entry.unplaceable})`, tests: 0, durationMs: 0 });
            continue;
        }
        const mutant = { ...planned, index: found.index };
        const byFile = new Map();
        const elsewhere = new Set();
        for (const candidate of planned.candidates) {
            const test = tests[candidate.test];
            if (!handled(test) || !test.file) {
                elsewhere.add(test?.runner ?? "an unknown runner");
                continue;
            }
            if (!byFile.has(test.file))
                byFile.set(test.file, { file: test.file, tests: [], cost: 0, whole: false });
            const group = byFile.get(test.file);
            group.tests.push(test.id);
            group.cost += test.durationMs ?? 1_000;
        }
        for (const file of planned.wholeFiles ?? []) {
            if (!testsOf.has(file))
                continue;
            if (!byFile.has(file))
                byFile.set(file, { file, tests: [], cost: cost(file, null), whole: true });
            byFile.get(file).whole = true;
        }
        const groups = [...byFile.values()].sort((a, b) => a.cost - b.cost);
        if (!groups.length) {
            write(elsewhere.size
                ? { id: planned.id, status: "error", tests: 0, durationMs: 0, reason: `its candidates ran under ${[...elsewhere].sort().join(", ")}, which this pass does not run` }
                : { id: planned.id, status: "survived", reason: "no-runnable-candidate", tests: 0, durationMs: 0 });
            continue;
        }
        for (const group of groups) {
            const state = fileState(group.file);
            if (!group.whole)
                group.tests.forEach((id) => state.union.add(id));
        }
        pending.push([mutant, groups, elsewhere]);
    }
    // Every file's baseline runs the tests of all its mutants: none starts
    // before all are known. Eight times as many mutants as workers are under
    // way at once, enough to keep every worker busy while some wait on a
    // file's baseline; a mutant that starts later picks its first file from
    // what the pass learned.
    let remaining = pending.length;
    const queue = pending.values();
    await Promise.all(Array.from({ length: Math.min(pending.length, 8 * workers) }, async () => {
        for (const task of queue) {
            await runMutant(...task);
            remaining -= 1;
        }
    }));
    jestHosts.close();
    mochaHosts.close();
    esmHosts.close();
    vitestHosts.close();
    avaHosts.close();
    nodeHosts.close();
    write({ summary: true, driver: "jobs", workers, peakWorkers: Math.max(parallel.peak, serial.peak), ...profile, durationMs: Date.now() - started });
    return 0;
}

// `node strongJobs.mjs [--build=<words as JSON>] -- <command>`
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
    let first = 2;
    let build;
    if (process.argv[first]?.startsWith("--build=")) {
        build = JSON.parse(process.argv[first].slice("--build=".length));
        first += 1;
    }
    // Bun leaves the `--` out of process.argv.
    const at = process.argv.indexOf("--", first);
    const command = process.argv.slice(at < 0 ? first : at + 1);
    const planPath = process.env.SUPERCOV_STRONG_PLAN;
    const resultsPath = process.env.SUPERCOV_STRONG_RESULTS;
    if (!command.length || !planPath || !resultsPath) {
        console.error("[supercov] strongJobs.mjs: a strong pass starts it with its plan, its results and -- <command>");
        process.exit(2);
    }
    // Ctrl-C reaches this process alone: the jobs' process groups are their
    // own. They stop with it, and so does it.
    for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
        process.on(signal, () => {
            stopStarted();
            process.exit(128 + constants.signals[signal]);
        });
    }
    process.on("exit", stopStarted);
    const plan = JSON.parse(readFileSync(planPath, "utf8"));
    const grace = (name, fallback) => {
        const value = process.env[name];
        if (value === undefined)
            return fallback;
        const ms = Number(value);
        if (!/^\d+$/.test(value) || !Number.isSafeInteger(ms) || ms > 2_147_483_647)
            throw new Error(`${name} must be a whole number of milliseconds from 0 to 2147483647`);
        return ms;
    };
    process.exitCode = await drive({
        command, build, plan, resultsPath,
        baselineGraceMs: grace("SUPERCOV_STRONG_BASELINE_GRACE_MS", 60_000),
        graceMs: grace("SUPERCOV_STRONG_GRACE_MS", 10_000),
    });
}
