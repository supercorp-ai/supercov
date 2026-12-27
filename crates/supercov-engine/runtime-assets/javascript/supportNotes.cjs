"use strict";
// The tests a process serves reach the project files it loaded and read: a
// mock server a suite starts, the app server. Where SUPERCOV_SUPPORT_DIR is
// set this process notes them in a file of its own, which the module hooks
// add its modules to and the runtime the tests the process served; a change to
// one of those files then affects those tests alone (`tests affected`,
// `merge`).
const Module = require("node:module");
const fs = require("node:fs");
const path = require("node:path");
const { fileURLToPath } = require("node:url");
const { resolve, sep } = path;
const { files: { appendFileSync, mkdirSync }, isURL } = require("./processStart.cjs");

/** Notes what this process reads from here on; the file it notes that in. */
function noteSupport(supportDirectory) {
    const supportFile = path.join(supportDirectory, `${process.pid}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}.jsonl`);
    // This process's own, not a parent's it inherited.
    process.env.__SUPERCOV_SUPPORT_FILE = supportFile;
    try {
        mkdirSync(supportDirectory, { recursive: true });
    }
    catch {
        // Then nothing is noted, and every test counts as before.
    }
    const projectRoot = process.env.SUPERCOV_PROJECT_ROOT;
    const INSTALLED = /[\\/]node_modules[\\/]/;
    const DOTTED = /(?:^|[\\/])\.{1,2}(?:[\\/]|$)/;
    const modulesOutside = Boolean(projectRoot) && !INSTALLED.test(`${projectRoot}${sep}`);
    const read = new Set();
    const noteRead = (target) => {
        try {
            // An installed package's file, told from the path as it is: an
            // absolute path through a `node_modules` directory, with no `.`
            // or `..` to resolve, under a project that is in none itself.
            if (modulesOutside && typeof target === "string" && target.startsWith(sep) && INSTALLED.test(target) && !DOTTED.test(target))
                return;
            const file = typeof target === "string"
                ? resolve(target)
                : isURL(target) && target.protocol === "file:"
                    ? fileURLToPath(target)
                    : undefined;
            // The copy lives under `.supercov/`: what is the project's is
            // decided by the project root.
            const inside = file && projectRoot && file.startsWith(projectRoot + sep) ? file.slice(projectRoot.length + 1) : undefined;
            if (!inside || inside.startsWith(`.supercov${sep}`) || inside.split(sep).includes("node_modules") || read.has(file))
                return;
            read.add(file);
            appendFileSync(supportFile, `${JSON.stringify({ read: file })}\n`);
        }
        catch {
            // A read not noted counts for every test, as before.
        }
    };
    for (const name of ["readFileSync", "readFile"]) {
        const original = fs[name];
        fs[name] = function supercovNotedRead(target, ...rest) {
            noteRead(target);
            return original.call(this, target, ...rest);
        };
    }
    const readPromised = fs.promises.readFile;
    fs.promises.readFile = function supercovNotedRead(target, ...rest) {
        noteRead(target);
        return readPromised.call(this, target, ...rest);
    };
    Module.syncBuiltinESMExports();
    return supportFile;
}

module.exports = { noteSupport };
