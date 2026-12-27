"use strict";
// The first Node process of a measured command starts while Supercov makes
// the copy the command runs in, and waits here, before any file of the
// project's is read, until the copy is there (early_start.rs). It is told its
// settings then: nothing but this file knows it started before them.
const { env } = process;
const gate = env.SUPERCOV_GATE;
// The process's own workers load this file too, once it has gone on.
if (gate !== undefined) {
    delete env.SUPERCOV_GATE;
    const { closeSync, readFileSync } = require("node:fs");
    const told = readFileSync(Number(gate), "utf8");
    closeSync(Number(gate));
    // Supercov ended, or starts the command another way.
    if (!told.endsWith("\n"))
        process.reallyExit(1);
    const { directory, set } = JSON.parse(told);
    Object.assign(env, set);
    process.chdir(directory);
    // The preloads after this one are the process's first (processStart.cjs),
    // and its test workers' flags are without this one (childProcesses.cjs).
    const [own, ...others] = process._preload_modules;
    Object.defineProperty(process, "_preload_modules", { configurable: true, enumerable: true, value: others });
    process[Symbol.for("supercov.wait")] = `--require=${own}`;
}
