"use strict";
// A project's own coverage tool measures what runs, and under Supercov that is
// the instrumented copy, whose probes are branches no test was written to
// cover: c8, Jest and Vitest each failed a 100% gate on a suite that covers
// every branch (80%, 83.33%, 87.5%). The tool still runs and reports; its
// thresholds are not checked, and the run says so once.
const Module = require("node:module");
const { resolve } = require("node:path");
const { files } = require("./processStart.cjs");

function noteSkippedCoverageThresholds(tool) {
    if (process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS_NOTED__)
        return;
    process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS_NOTED__ = true;
    console.error(`[supercov] ${tool}'s coverage thresholds were not checked: under Supercov, ${tool} measures the instrumented copy, probes included. Supercov's own report has this run's coverage.`);
}

// karma-coverage checks `coverageReporter.check` in the reporter karma builds
// from its plugin, which the karma process requires by name from the project.
// Loaded first, the plugin's constructor is replaced by one that leaves the
// check out of the configuration it is given.
function skipKarmaCoverageCheck() {
    try {
        const plugin = Module.createRequire(resolve(process.cwd(), "package.json"))("karma-coverage");
        const entry = plugin?.["reporter:coverage"];
        if (!Array.isArray(entry) || typeof entry[1] !== "function")
            return;
        const Reporter = entry[1];
        function CoverageReporter(rootConfig, ...rest) {
            const options = rootConfig?.coverageReporter;
            if (options && Object.prototype.hasOwnProperty.call(options, "check")) {
                delete options.check;
                process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__("karma-coverage");
            }
            return Reflect.construct(Reporter, [rootConfig, ...rest], new.target);
        }
        CoverageReporter.$inject = Reporter.$inject;
        CoverageReporter.prototype = Reporter.prototype;
        plugin["reporter:coverage"] = [entry[0], CoverageReporter];
    }
    catch (error) {
        if (process.env.SUPERCOV_DEBUG === "1")
            console.error("[supercov] karma-coverage's check stays as configured", error);
    }
}
// nyc (through 18) remaps with istanbul-lib-source-maps 4, which drops an
// `if`'s implicit else from any file with a source map: it has no location to
// map. The instrumented copy has one, so nyc read one branch fewer for every
// `if` without an `else` than it reads without Supercov. Version 5 keeps the
// location in the file of the branch's other one; so does this, loaded before
// nyc's remapping captures the function.
function keepImplicitElse(toolRequire) {
    try {
        const path = toolRequire.resolve("istanbul-lib-source-maps/lib/get-mapping.js");
        const getMapping = toolRequire(path);
        const cached = Module._cache[path];
        if (typeof getMapping !== "function" || !cached)
            return;
        let lastSource;
        cached.exports = function getMappingKeepingImplicitElse(sourceMap, location, originalFile) {
            const mapping = getMapping(sourceMap, location, originalFile);
            if (mapping) {
                lastSource = mapping.source;
                return mapping;
            }
            const implicit = location?.start?.line === undefined && location?.end?.line === undefined;
            const source = lastSource;
            lastSource = undefined;
            return implicit && source !== undefined ? { source, loc: location } : mapping;
        };
    }
    catch (error) {
        if (process.env.SUPERCOV_DEBUG === "1")
            console.error("[supercov] nyc keeps its own remapping", error);
    }
}
function skipCoverageThresholds(tool) {
    const skipped = async function skippedCoverageThresholds() {
        process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__(tool);
    };
    try {
        // Resolved from the tool's own bin, so the module patched is the one
        // its CLI loads next (npm links .bin/c8 to c8/bin/c8.js).
        const toolRequire = Module.createRequire(files.realpathSync(process.argv[1]));
        if (tool === "c8") {
            // Every c8 threshold -- --check-coverage, --100, .c8rc, .nycrc,
            // package.json, `c8 check-coverage` -- is checked here, and
            // report.js takes this export when it loads.
            toolRequire("../lib/commands/check-coverage.js").checkCoverages = skipped;
        }
        else {
            keepImplicitElse(toolRequire);
            // A gated nyc run, `nyc report --check-coverage` and
            // `nyc check-coverage` all check through this method.
            const NYC = toolRequire("../index.js");
            NYC.prototype.checkCoverage = skipped;
            // The instrumented copy's source map leads to the project's own
            // file, outside the isolated workspace nyc runs in, and
            // excluding after remapping (nyc's default) dropped it: nyc
            // reported "All files 0". The project's excludes still apply,
            // to the copies, before remapping.
            const collect = NYC.prototype.getCoverageMapFromAllCoverageFiles;
            if (typeof collect === "function") {
                NYC.prototype.getCoverageMapFromAllCoverageFiles = function getCoverageMapFromAllCoverageFiles(...args) {
                    this.config.excludeAfterRemap = false;
                    return Reflect.apply(collect, this, args);
                };
            }
        }
    }
    catch (error) {
        if (process.env.SUPERCOV_DEBUG === "1")
            console.error(`[supercov] ${tool}'s coverage thresholds stay as configured`, error);
    }
}
/** The coverage tool this process is, by its entry point: its thresholds are left out. */
function adaptCoverageTool(entrypoint) {
    const tool = /\/node_modules\/(?:\.bin\/(c8|nyc)|(c8|nyc)\/bin\/(?:c8|nyc)\.js)$/.exec(entrypoint);
    if (tool)
        skipCoverageThresholds(tool[1] ?? tool[2]);
    if (/\/node_modules\/(?:\.bin\/karma|karma\/bin\/karma)$/.test(entrypoint))
        skipKarmaCoverageCheck();
}

module.exports = { adaptCoverageTool, noteSkippedCoverageThresholds };
