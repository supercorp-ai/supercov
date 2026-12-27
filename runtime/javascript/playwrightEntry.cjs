"use strict";
// Playwright's command, and what a CommonJS file of a Playwright process gets
// for Playwright's own `test`. An ES module gets it in the module hooks.
const { relative, resolve } = require("node:path");
const { modules } = require("./processStart.cjs");
const { takeOperands } = require("./runnerEntry.cjs");
const projectRoot = process.env.SUPERCOV_PROJECT_ROOT?.replaceAll("\\", "/").replace(/\/$/, "");

/** Point Playwright's command at the run's generated config. */
async function useGeneratedPlaywrightConfig(generatedPlaywrightConfig) {
    const operands = takeOperands();
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (argument === "--config" || argument === "-c") {
            process.argv.splice(index, process.argv[index + 1] ? 2 : 1);
            index -= 1;
        }
        else if (argument?.startsWith("--config=")) {
            process.argv.splice(index, 1);
            index -= 1;
        }
    }
    if (process.argv[2] === "test")
        keepReporter();
    process.argv.push("--config", generatedPlaywrightConfig, ...operands);
    // A strong pass spreads its serial spec files over every invocation of
    // Playwright that names spec files (playwrightStrong.mjs).
    if (process.env.SUPERCOV_STRONG_PLAN) {
        const strong = await modules.import("./playwrightStrong.mjs");
        const spread = strong.spreadSerialFiles(process.argv, projectRoot ?? process.cwd());
        if (spread.length)
            console.log(`[supercov] strong pass: ${spread.length} spec file(s) with a serial describe run in this invocation too, each taking its own mutants of them: ${spread.join(", ")}`);
    }
}

/**
 * Reporters named on the command line take the place of all a configuration
 * has: Supercov's joins them. A strong pass has its own alone. A list of the
 * tests is for whoever asked for it, in the form its reporter gives.
 */
function keepReporter() {
    if (process.argv.includes("--list"))
        return;
    let named;
    for (let index = 3; index < process.argv.length; index += 1) {
        const [option, ...value] = process.argv[index].split("=");
        if (option !== "--reporter")
            continue;
        named = value.length > 0 ? value.join("=") : process.argv[index + 1];
        process.argv.splice(index, value.length > 0 ? 1 : 2);
        index -= 1;
    }
    // The list is split at its commas, which the path to the project can have.
    if (named && !process.env.SUPERCOV_STRONG_PLAN)
        process.argv.push("--reporter", `${named},${relative(process.cwd(), resolve(__dirname, "playwrightReporter.mjs"))}`);
}

/** The name a file asks for Playwright by, and what one gets for it: nothing, for Playwright's own. */
async function playwrightWrapper() {
    const target = process.env.SUPERCOV_PLAYWRIGHT_MODULE ?? "@playwright/test";
    const originalPlaywrightConfig = process.env.SUPERCOV_ORIGINAL_PLAYWRIGHT_CONFIG
        ?.replaceAll("\\", "/");
    const wrapper = await modules.import("./playwright.mjs");
    // A spec transpiled from `import test from "@playwright/test"` reads the
    // module's `default` when it says it is an ES module, and the module
    // itself otherwise: the wrapper's namespace says nothing and is no
    // function, and a Next.js app's spec failed with `(0 , _test.default) is not
    // a function`. Its exports, marked as an ES module's, with `test` itself
    // as the default. Not a function that calls `test` (Playwright names a
    // test by where it was declared, read from the stack, and an extra frame
    // moved it), nor the exports assigned onto the wrapper's `test` (its
    // fixtures then differed between the runner and a worker).
    const commonjsWrapper = { ...wrapper, __esModule: true, default: wrapper.test };
    // A dependency that registers tests or builds a `test` of its own, as
    // moduleHooks.cjs tells it for an ES module.
    const fromDependency = (parentFile) => target === "@playwright/test" &&
        parentFile.includes("/node_modules/") && !parentFile.includes("/.supercov/node_modules/") &&
        !/\/node_modules\/(?:@playwright\/[^/]+|playwright|playwright-core)\//.test(parentFile);
    const generatedRoot = projectRoot ? `${projectRoot}/.supercov/` : undefined;
    return {
        target,
        forFile(parent) {
            const parentFile = parent?.filename?.replaceAll("\\", "/");
            const belongsToProject = Boolean(parentFile) &&
                (!parentFile.includes("/node_modules/") || fromDependency(parentFile)) &&
                parentFile !== originalPlaywrightConfig &&
                (!generatedRoot || !parentFile.startsWith(generatedRoot)) &&
                (fromDependency(parentFile) || (projectRoot
                    ? parentFile.startsWith(`${projectRoot}/`)
                    : parentFile.includes("/tests/")));
            return belongsToProject ? commonjsWrapper : undefined;
        },
    };
}

module.exports = { playwrightWrapper, useGeneratedPlaywrightConfig };
