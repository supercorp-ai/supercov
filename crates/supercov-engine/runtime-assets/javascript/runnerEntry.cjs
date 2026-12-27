"use strict";
// A runner started by its own entry point -- Vitest, Mocha, an AVA worker, a
// tap child -- is adapted as it starts: Vitest takes the run's generated
// config, the others' runners are patched before they load. Without it every
// probe a test reaches is counted as background. Node runs this from
// register.mjs before the CLI parses argv; Bun loads no Node preload, so its
// adapter does instead.
const { dirname, relative, resolve, sep } = require("node:path");
const { files, installRuntime, modules } = require("./processStart.cjs");
const { existsSync, readFileSync, realpathSync } = files;

/**
 * Take the command line's `--` and what follows off it, and return them: no
 * runner reads an option there, so the run's own go before it. `pnpm run test
 * -- <file>` hands its `--` on to the runner.
 */
function takeOperands() {
    const at = process.argv.indexOf("--", 2);
    return at < 0 ? [] : process.argv.splice(at);
}

/** The directory a Vitest command runs in: `--root`'s, or its own. */
function vitestRoot(args) {
    for (const [index, argument] of args.entries()) {
        const [, value] = /^(?:--root|-r)(?:=(.*))?$/.exec(argument) ?? [undefined, undefined];
        if (value !== undefined || argument === "--root" || argument === "-r")
            return resolve(value ?? args[index + 1] ?? "");
    }
    return process.cwd();
}

/**
 * Vitest started in `root`, a directory of the project: the package's own
 * tests, by its own configuration. Tests' ids say the package
 * (provenance.cjs), and the generated config loads the configuration Vitest
 * finds there: `false` for none, and nothing said where it is the project's.
 */
function enterVitestPackage(root, project, entrypoint) {
    const inside = relative(project, root).split(sep).join("/");
    process.__SUPERCOV_VITEST_PACKAGE_CONFIG__ = undefined;
    delete process.env.SUPERCOV_VITEST_PACKAGE;
    if (!inside || inside === ".." || inside.startsWith("../") || resolve(root) !== resolve(project, inside))
        return;
    process.env.SUPERCOV_VITEST_PACKAGE = inside;
    // Someone's own choice for the run.
    if (process.env.SUPERCOV_VITEST_CONFIG)
        return;
    // From 5 on Vitest looks nowhere else; before, in each directory above.
    let above = true;
    try {
        const { version } = JSON.parse(readFileSync(resolve(dirname(realpathSync(entrypoint)), "package.json"), "utf8"));
        above = Number(version.split(".")[0]) < 5;
    }
    catch {
        // One of another layout.
    }
    for (let directory = root; directory !== project; directory = dirname(directory)) {
        for (const name of ["vitest.config", "vite.config"]) {
            for (const extension of ["ts", "mts", "cts", "js", "mjs", "cjs"]) {
                const config = resolve(directory, `${name}.${extension}`);
                if (existsSync(config)) {
                    process.__SUPERCOV_VITEST_PACKAGE_CONFIG__ = config;
                    return;
                }
            }
        }
        if (!above) {
            process.__SUPERCOV_VITEST_PACKAGE_CONFIG__ = false;
            return;
        }
    }
}

/** Point a Vitest process at the run's generated config. */
function useGeneratedVitestConfig(entrypoint) {
    const generatedVitestConfig = process.env.SUPERCOV_GENERATED_VITEST_CONFIG;
    if (!generatedVitestConfig || !/\/vitest(?:\.m?js)?$/.test(entrypoint))
        return;
    // Worker processes inherit this marker. In particular, do not eagerly load
    // Playwright's expect implementation in a Vitest worker: both runners use
    // the Jest matcher registry symbol and intentionally cannot coexist there.
    process.env.SUPERCOV_INSIDE_VITEST = "1";
    const operands = takeOperands();
    const root = vitestRoot(process.argv.slice(2));
    const project = dirname(dirname(resolve(generatedVitestConfig)));
    enterVitestPackage(root, project, entrypoint);
    let originalConfig;
    // Started again with this run's configuration, it keeps the one it named.
    let named = false;
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (argument === "--config" || argument === "-c") {
            const configured = process.argv[index + 1];
            const resolvedConfig = configured
                ? resolve(root, configured)
                : undefined;
            named = true;
            if (resolvedConfig && resolvedConfig !== resolve(generatedVitestConfig)) {
                originalConfig = resolvedConfig;
            }
            process.argv.splice(index, configured ? 2 : 1);
            index -= 1;
        }
        else if (argument?.startsWith("--config=")) {
            const resolvedConfig = resolve(root, argument.slice("--config=".length));
            named = true;
            if (resolvedConfig !== resolve(generatedVitestConfig)) {
                originalConfig = resolvedConfig;
            }
            process.argv.splice(index, 1);
            index -= 1;
        }
        else if (/^--config(?:L|-l)oader(?:=|$)/.test(argument ?? "")) {
            // The generated config loads the project's own by it too.
            process.__SUPERCOV_VITEST_CONFIG_LOADER__ = argument.split("=")[1] ?? process.argv[index + 1];
        }
    }
    // Thresholds on the command line override the configuration's, which the
    // generated config leaves out (coverageTools.cjs says why). Vitest 0.x
    // took them directly under --coverage.
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (!/^--coverage\.(?:thresholds(?:\.[^=]+)?|lines|functions|branches|statements|perFile|100|thresholdAutoUpdate)(?:=|$)/.test(argument))
            continue;
        const valued = !argument.includes("=") && /^(?:\d+(?:\.\d+)?|true|false)$/.test(process.argv[index + 1] ?? "");
        process.argv.splice(index, valued ? 2 : 1);
        index -= 1;
        require("./coverageTools.cjs").noteSkippedCoverageThresholds("Vitest");
    }
    if (originalConfig) {
        process.env.SUPERCOV_ORIGINAL_VITEST_CONFIG = originalConfig;
    }
    else if (!named) {
        // The command that started this one may have named one of its own.
        delete process.env.SUPERCOV_ORIGINAL_VITEST_CONFIG;
    }
    process.argv.push("--config", generatedVitestConfig);
    // Reporters named here take the place of all a config has, and with them
    // went Supercov's own, which sets up the projects a config lists, says how
    // each test ended and runs a strong pass: nothing else prints in that one.
    const strong = Boolean(process.env.SUPERCOV_STRONG_PLAN);
    let reporters = 0;
    for (let index = 2; index < process.argv.length; index += 1) {
        const [option, value] = process.argv[index].split("=", 2);
        if (option !== "--reporter")
            continue;
        reporters += 1;
        if (strong) {
            process.argv.splice(index, value === undefined ? 2 : 1);
            index -= 1;
        }
    }
    if (reporters > 0 && !strong)
        process.argv.push("--reporter", resolve(__dirname, "vitestReporter.mjs"));
    // A strong pass's job runs one test file: Vitest's file filter keeps it
    // from collecting the others (its adapter would skip their tests).
    const job = process.env.SUPERCOV_STRONG_JOB;
    if (job) {
        let files;
        try {
            files = Object.keys(JSON.parse(readFileSync(job, "utf8")).files ?? {});
        }
        catch {
            // Without its job the adapter runs every test.
        }
        const here = files?.map((file) => relative(root, resolve(project, file)).split(sep).join("/")).filter((file) => !file.startsWith("../"));
        // Another package's: nothing of this one's runs.
        if (files?.length && !here.length)
            process.exit(0);
        process.argv.push(...here ?? []);
    }
    process.argv.push(...operands);
    if (process.env.SUPERCOV_DEBUG === "1") {
        console.error("[supercov] Vitest argv configured", {
            entrypoint,
            originalConfig,
            generatedVitestConfig,
            argv: process.argv.slice(2),
        });
    }
}

/** The version of TypeScript whose own command `entrypoint` is, under any name it is published by. */
function typescriptOf(entrypoint) {
    if (!/(?:^|\/)(?:_?tsc|tsc6|tsgo)(?:\.[cm]?js)?$/.test(entrypoint))
        return undefined;
    try {
        const compiler = realpathSync(entrypoint).replaceAll("\\", "/");
        if (!/\/(?:bin\/(?:tsc6?|tsgo)|lib\/(?:_?tsc|tsgo)\.js)$/.test(compiler))
            return undefined;
        const { name, version } = JSON.parse(readFileSync(resolve(dirname(compiler), "..", "package.json"), "utf8"));
        return ["typescript", "@typescript/native-preview", "@typescript/typescript6"].includes(name)
            ? String(version).split(".").map(Number)
            : undefined;
    }
    catch {
        return undefined;
    }
}

function adaptTypeScript(entrypoint) {
    const [major, minor] = typescriptOf(entrypoint) ?? [];
    // Type narrowing can depend on the exact shape of a condition or of an
    // assignment. Even a switch whose inactive arms are `never` can change
    // inferred types in other files. The measured build checks the project's
    // code. The switched build only needs to emit the program the tests run.
    // --noCheck became a public CLI option in 5.6.
    if (process.env.SUPERCOV_STRONG === "1" && (major > 5 || (major === 5 && minor >= 6)) &&
        !process.argv.slice(2).some((arg) => /^--nocheck(?:=|$)/i.test(arg)))
        process.argv.push("--noCheck");
    // From 7 on the command only starts a native program, which Supercov
    // starts for it (native_typescript.rs) wherever its own can run: not in a
    // container, which may be of another system and have the copy alone.
    const supercov = process.env.SUPERCOV_EXECUTABLE;
    if (!(major >= 7) || !supercov || process.env.SUPERCOV_CONTAINER === "1" || !existsSync(supercov))
        return;
    const child = require("node:child_process");
    const { execFileSync } = child;
    const { execve } = process;
    child.execFileSync = (file, args, options) => execFileSync(supercov, ["__typescript", file, ...args], options);
    // Node has this from 22.15 on: the program takes the process over.
    if (execve)
        process.execve = (file, [, ...args], ...rest) => execve.call(process, supercov, [supercov, "__typescript", file, ...args], ...rest);
    require("node:module").syncBuiltinESMExports();
}

/** Adapt the runner whose entry point `entrypoint` is, if any. */
async function adaptRunnerEntry(entrypoint) {
    adaptTypeScript(entrypoint);
    // A strong pass's job runs one test file: node:test and tap start a
    // process for each of the run's, and those of the others end here,
    // before they load anything.
    if ((process.env.NODE_TEST_CONTEXT || process.env.TAP_CHILD_ID) && process.env.SUPERCOV_STRONG_JOB && entrypoint) {
        if (require("./strongJob.cjs").strongJob()?.runsFile(entrypoint) === false)
            process.exit(0);
    }
    useGeneratedVitestConfig(entrypoint);
    // The Mocha CLI, the child it forks for Node options, and each --parallel
    // worker run tests through Mocha's Runner, which the adapter patches before
    // Mocha loads it.
    const isMochaEntrypoint = /\/node_modules\/(?:\.bin\/_?mocha|mocha\/(?:bin\/_?mocha(?:\.js)?|lib\/cli\/cli\.js|lib\/nodejs\/worker\.c?js))$/.test(entrypoint);
    if (isMochaEntrypoint && process.env.SUPERCOV_EVIDENCE_DIR) {
        installRuntime();
        const { adaptMocha } = await modules.import("./mocha.mjs");
        await adaptMocha(entrypoint);
    }
    // An AVA worker, a thread or a child process, runs one test file through
    // AVA's Runner, which the adapter patches before the worker loads it.
    if (/\/node_modules\/ava\/lib\/worker\/base\.js$/.test(entrypoint) && process.env.SUPERCOV_EVIDENCE_DIR) {
        installRuntime();
        const { adaptAva } = await modules.import("./ava.mjs");
        await adaptAva(entrypoint);
    }
    // The tap CLI runs each test file as a process of its own, marked with
    // TAP_CHILD_ID; the adapter patches tap's TestBase before the file loads it.
    if (process.env.TAP_CHILD_ID && process.env.SUPERCOV_EVIDENCE_DIR && entrypoint) {
        installRuntime();
        const { adaptTap } = await modules.import("./tap.mjs");
        await adaptTap(entrypoint);
    }
}

/** Point Jest's command at the run's generated config. */
function useGeneratedJestConfig() {
    // Jest reads one configuration. Ours (jest.config.mjs) reads the user's
    // the way Jest would and adds the adapter and reporter; an explicit
    // --config on the command line reaches it through the environment.
    const generatedJestConfig = resolve(__dirname, "jest.config.mjs");
    const operands = takeOperands();
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (argument === "--config" || argument === "-c") {
            const value = process.argv[index + 1];
            // Expo's Jest executable forwards argv to the real Jest process.
            // Preserve the original config across that second preload; reading
            // our own config as the user's would recurse until the heap fills.
            if (value && resolve(value) !== resolve(generatedJestConfig))
                process.env.SUPERCOV_ORIGINAL_JEST_CONFIG = resolve(value);
            process.argv.splice(index, value ? 2 : 1);
            index -= 1;
        }
        else if (argument?.startsWith("--config=")) {
            const value = resolve(argument.slice("--config=".length));
            if (value !== resolve(generatedJestConfig))
                process.env.SUPERCOV_ORIGINAL_JEST_CONFIG = value;
            process.argv.splice(index, 1);
            index -= 1;
        }
        else if (/^--projects(?:=|$)/.test(argument ?? "")) {
            // Jest reads these projects without `--config`: ours reads them.
            // Like Jest's parser, up to the next option.
            let end = index + 1;
            while (end < process.argv.length && !process.argv[end].startsWith("-"))
                end += 1;
            const [first, ...others] = process.argv.splice(index, end - index);
            const values = [...(first.includes("=") ? [first.slice("--projects=".length)] : []), ...others];
            const before = JSON.parse(process.env.SUPERCOV_ORIGINAL_JEST_PROJECTS ?? "[]");
            process.env.SUPERCOV_ORIGINAL_JEST_PROJECTS = JSON.stringify([...before, ...values]);
            index -= 1;
        }
        else if (/^--coverage-?[Tt]hreshold(?:=|$)/.test(argument ?? "")) {
            // Overrides the configuration's coverageThreshold, which
            // jest.config.mjs leaves out (coverageTools.cjs says why).
            const valued = !argument.includes("=") && process.argv[index + 1]?.startsWith("{");
            process.argv.splice(index, valued ? 2 : 1);
            index -= 1;
            require("./coverageTools.cjs").noteSkippedCoverageThresholds("Jest");
        }
    }
    // Those named here take the place of all a configuration has.
    if (process.argv.some((argument) => /^--reporters(?:=|$)/.test(argument)))
        process.argv.push("--reporters", resolve(__dirname, "jestReporter.mjs"));
    process.argv.push("--config", generatedJestConfig, ...operands);
}

module.exports = { adaptRunnerEntry, enterVitestPackage, takeOperands, useGeneratedJestConfig, vitestRoot };
