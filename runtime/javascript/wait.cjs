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
    const { directory, set, unset } = JSON.parse(told);
    for (const name of unset)
        delete env[name];
    Object.assign(env, set);
    process.chdir(directory);
}
