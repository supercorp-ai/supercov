"use strict";
// node:test counts a test file with no test() in it as a test of its own,
// passing or failing by what its top level asserts. What runs there is that
// test's. A file that names node:test keeps its top level counting for the
// run, as it always did.
const { readFileSync } = require("./processStart.cjs").files;
const { runnerExecutionScope, writeRunnerEvidence } = require("./runnerEvidence.cjs");
const { activateCoverageScope, beginBufferedServerEvidence, flushBufferedServerEvidence, takeNodeAssertionPhases, } = require("./runtime.mjs");

function sourceOf(file) {
    try {
        return readFileSync(file.startsWith("file:") ? new URL(file) : file, "utf8");
    }
    catch {
        return undefined;
    }
}

/**
 * `file` makes its first assertion outside any test: from here on, what runs
 * is the file's test. What ran before (loading its modules) counts for the
 * run, as in any file; a file that asserts nothing is no test. Returns what
 * is left to do when the process exits.
 */
function beginTopLevel(file) {
    const source = sourceOf(file);
    // A file that does not name node:test can register no test of its own.
    if (source === undefined || /\bnode:test\b|["']test["']/.test(source))
        return () => {};
    const identity = { runner: "node:test", file, name: "(top level)" };
    const scope = runnerExecutionScope(identity);
    beginBufferedServerEvidence(scope);
    activateCoverageScope(scope);
    return (code) => {
        const evidenceDirectory = process.env.SUPERCOV_EVIDENCE_DIR;
        writeRunnerEvidence(identity, code === 0 ? "passed" : "failed", scope, evidenceDirectory, takeNodeAssertionPhases(scope), flushBufferedServerEvidence(scope, Boolean(evidenceDirectory)));
    };
}

module.exports = { beginTopLevel };
