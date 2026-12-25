// Supercov's Jest configuration, handed to Jest through `--config` by the
// preload (register.mjs) in place of the user's. It reads the user's own
// configuration the way Jest reads it -- a jest.config.* file in any format
// Jest accepts, or the "jest" key of package.json -- and adds the adapter
// (jest.cjs) and the reporter (jestReporter.mjs). Nothing of the user's is
// replaced: their setup files and reporters keep running.
import { existsSync, readFileSync, realpathSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, isAbsolute, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = (name) => fileURLToPath(new URL(`./${name}`, import.meta.url));
const asList = (value) => (value === undefined ? [] : Array.isArray(value) ? value : [value]);

// The jest-config of the Jest that is running, so version and resolution
// match Jest's. npm may leave it only under jest-cli or @jest/core
// (node_modules/jest-cli/node_modules/jest-config), where the project root
// does not see it: from the root, then from the running Jest's own packages.
function jestConfig() {
    const fromRoot = createRequire(resolve(process.cwd(), "package.json"));
    const bases = [fromRoot];
    try {
        bases.push(createRequire(realpathSync(process.argv[1])));
    } catch {}
    for (const base of [...bases]) {
        for (const owner of ["jest-cli/package.json", "@jest/core/package.json", "jest/package.json"]) {
            try {
                bases.push(createRequire(base.resolve(owner)));
            } catch {}
        }
    }
    let first;
    for (const base of bases) {
        try {
            const path = base.resolve("jest-config");
            return { module: base(path), path };
        } catch (error) {
            first ??= error;
        }
    }
    throw first;
}

// The project's own options, unnormalized, as Jest 29.3 and later read them
// (`readInitialOptions`). Earlier Jest (27, 28) has the same two steps as
// modules of its build, which its package's exports hide from a require by
// name: they are required beside its entry.
async function readProjectOptions(original) {
    const { module, path } = jestConfig();
    if (typeof module.readInitialOptions === "function")
        return module.readInitialOptions(original, { skipMultipleConfigError: true });
    if (original && module.isJSONString?.(original))
        return { config: JSON.parse(original), configPath: null };
    const internal = createRequire(path);
    const step = (name) => {
        const loaded = internal(`./${name}`);
        return loaded.default ?? loaded;
    };
    const configPath = step("resolveConfigPath")(original ?? process.cwd(), process.cwd(), true);
    const config = await step("readConfigFileAndSetRootDir")(configPath);
    return { config, configPath };
}

// The options of the project's preset (`preset: "ts-jest"`), found and loaded
// by the running Jest's own modules. Jest merges a preset only after it has
// this configuration, and what is set here wins: every option set here that a
// preset can have is worked out with the preset's. A preset that does not
// load is left for Jest to report.
async function readPreset(config) {
    const argument = process.argv.findIndex((value) => /^--preset(?:=|$)/.test(value));
    const named = argument < 0
        ? config.preset
        : process.argv[argument].slice("--preset=".length) || process.argv[argument + 1];
    if (typeof named !== "string")
        return {};
    try {
        const internal = createRequire(jestConfig().path);
        const { default: Resolver } = internal("jest-resolve");
        const path = named.replace(/^<rootDir>/, () => config.rootDir);
        const file = Resolver.findNodeModule(
            path.startsWith(".") || isAbsolute(path) ? path : `${path}/jest-preset`,
            { basedir: config.rootDir, extensions: [".json", ".js", ".cjs", ".mjs"] },
        );
        return (await internal("jest-util").requireOrImportModule(file)) ?? {};
    } catch {
        return {};
    }
}

// A strong pass's job (strongJob.cjs) runs one of the run's test files: the
// run's others are left out as Jest finds them.
function strongJobFiles(config) {
    const path = process.env["SUPERCOV_STRONG_JOB"];
    if (!path)
        return {};
    let spec;
    try {
        spec = JSON.parse(readFileSync(path, "utf8"));
    } catch {
        return {};
    }
    const running = new Set(Object.keys(spec.files ?? {}));
    const escape = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const left = (spec.known ?? []).filter((file) => !running.has(file))
        .map((file) => `^${escape(resolve(process.cwd(), file))}$`);
    return { testPathIgnorePatterns: [...asList(config.testPathIgnorePatterns ?? "/node_modules/"), ...left] };
}

// Each of the project's transformers, with Supercov's in front (jestTransform.cjs):
// it gives Jest's coverage a map of the copy with each line's end, which only
// Jest reads that way. The project's and its preset's, in the order Jest merges
// them, for a file is transformed by the first pattern that matches it. Jest's
// own default only when neither names any: a preset's was hidden behind it.
function transforms(config, preset) {
    let jestConfigPath;
    try {
        jestConfigPath = jestConfig().path;
    } catch {}
    const rootDir = config.rootDir ?? process.cwd();
    const own = config.transform || preset.transform
        ? { ...config.transform, ...preset.transform, ...config.transform }
        : { "\\.[jt]sx?$": "babel-jest" };
    return Object.fromEntries(Object.entries(own).map(([pattern, entry]) => {
        const [delegate, options] = Array.isArray(entry) ? entry : [entry, {}];
        return [pattern, [here("jestTransform.cjs"), {
            delegate: String(delegate).replaceAll("<rootDir>", rootDir),
            options,
            rootDir,
            jestConfigPath,
        }]];
    }));
}

// What every project of the run needs of its own, beside its own options:
// Jest reads these from the project a test is in, not from the configuration
// that lists the projects.
function withAdapter(config, preset) {
    return {
        ...config,
        ...strongJobFiles({ ...preset, ...config }),
        transform: transforms(config, preset),
        setupFiles: [here("jestRuntime.cjs"), ...asList(config.setupFiles)],
        // Babel-based presets (including React Native) lower the runtime
        // side-effect import in instrumented tests to require(). Jest cannot
        // require our ESM shim. Its environment already owns the runtime, so
        // resolve only our generated import to a CommonJS bridge instead.
        moduleNameMapper: {
            "(?:^|/)\\.supercov/node_modules/runtime\\.mjs$": here("jestRuntime.cjs"),
            ...config.moduleNameMapper,
        },
        setupFilesAfterEnv: [here("jest.cjs"), ...asList(config.setupFilesAfterEnv)],
    };
}

// The projects a `projects` list names, as Jest finds them: a pattern is each
// path it matches, and a file Jest cannot read as a configuration is none.
function projectPaths(listed, rootDir) {
    let glob;
    try {
        glob = createRequire(jestConfig().path)("glob");
    } catch {}
    const find = glob?.sync ?? glob?.glob?.sync;
    return listed.flatMap((project) => {
        if (typeof project !== "string")
            return [project];
        const path = project.replace(/^<rootDir>/, () => rootDir);
        const matches = find?.(path, { windowsPathsNoEscape: true }) ?? [];
        return matches.length > 0 ? matches : [path];
    }).filter((project) => typeof project !== "string" || !existsSync(project) ||
        statSync(project).isDirectory() || /\.(?:[cm]?[jt]s|json)$/.test(project));
}

// The options that are a run's and never a project's (Jest 30.5's own list,
// which it does not export): it warns of one in a project, but not where the
// project is the configuration that lists the projects.
const RUN_OPTIONS = new Set([
    "bail", "changedFilesWithAncestor", "changedSince", "ci", "collectTests", "coverageReporters",
    "coverageThreshold", "expand", "findRelatedTests", "forceExit", "json", "lastCommit",
    "listTests", "logHeapUsage", "maxConcurrency", "maxWorkers", "noStackTrace", "notify",
    "notifyMode", "onlyChanged", "onlyFailures", "outputFile", "passWithNoTests", "projects",
    "randomize", "replname", "reporters", "runTestsByPath", "showSeed", "testFailureExitCode",
    "testNamePattern", "testResultsProcessor", "testSequencer", "updateSnapshot", "useStderr",
    "watch", "watchAll", "watchPlugins", "watchman", "workerGracefulExitTimeout",
    "workerIdleMemoryLimit", "workerThreads",
]);

// Each project's configuration, read here and handed to Jest inline: Jest
// reads a project without `--config`, so Supercov's would not be in it. One
// that does not read, or two that are the same file, are left for Jest to
// report. An inline project's folder is its list's, not Supercov's own.
async function readProjects(listed, rootDir, listFile) {
    const listFolder = listFile ? dirname(listFile) : process.cwd();
    const paths = projectPaths(listed, rootDir);
    const read = [];
    try {
        for (const project of paths) {
            if (typeof project === "string") {
                const { config, configPath } = await readProjectOptions(resolve(process.cwd(), project));
                const own = configPath === listFile
                    ? Object.fromEntries(Object.entries(config).filter(([option]) => !RUN_OPTIONS.has(option)))
                    : config;
                read.push({ configPath, config: { ...own, rootDir: config.rootDir ?? dirname(configPath) } });
            } else {
                const own = (project.rootDir ?? "<rootDir>").replace(/^<rootDir>/, () => listFolder);
                read.push({ config: { ...project, rootDir: resolve(process.cwd(), own) } });
            }
        }
    } catch {
        return paths;
    }
    const files = read.flatMap(({ configPath }) => configPath ?? []);
    if (new Set(files).size < files.length)
        return paths;
    // One file can be in several projects: a test is told apart by its
    // project's name, or its place in the list where that names no one.
    const names = read.map(({ config }) => config.displayName?.name ?? config.displayName);
    return Promise.all(read.map(async ({ config: { projects, ...config } }, index) => {
        const name = names[index];
        const alone = name !== undefined && names.indexOf(name) === names.lastIndexOf(name);
        const label = alone ? name : `${name ?? "project"} ${index + 1}`;
        return {
            ...withAdapter(config, await readPreset(config)),
            ...(read.length > 1 ? { globals: { ...config.globals, __SUPERCOV_JEST_PROJECT__: label } } : {}),
        };
    }));
}

export default async function supercovJestConfig() {
    let config = { rootDir: process.cwd() };
    let configPath;
    // `--projects`, which the preload takes off the command line: with no
    // `--config` the first one's configuration is the run's.
    const asked = JSON.parse(process.env["SUPERCOV_ORIGINAL_JEST_PROJECTS"] ?? "[]");
    const original = process.env["SUPERCOV_ORIGINAL_JEST_CONFIG"] || undefined;
    try {
        const read = await readProjectOptions(original ?? (asked[0] && resolve(process.cwd(), asked[0])));
        config = read.config ?? config;
        configPath = read.configPath;
        config.rootDir ??= configPath ? dirname(configPath) : process.cwd();
    } catch (error) {
        // A configuration Jest itself could not read either, or a Jest
        // whose jest-config is not where Jest 27-30 keep it.
        process.emitWarning(`[supercov] the project's Jest configuration was not read (${error?.message ?? error}); Jest's defaults apply`);
    }
    const named = asList(config.projects);
    const listed = asked.length > 1 ? asked : named.length > 0 ? named : original ? asked : [];
    // Jest's coverage measures the instrumented copy, probes included, and a
    // suite at 100% read 83.33% of branches: its coverageThreshold failed
    // passing runs. Jest still collects and reports coverage.
    const preset = await readPreset(config);
    const { coverageThreshold, projects, ...own } = config;
    const merged = { ...preset, ...config };
    const collecting = merged.collectCoverage === true ||
        process.argv.some((argument) => /^--(?:coverage|collectCoverage|collect-coverage)(?:=true)?$/.test(argument));
    if (merged.coverageThreshold && collecting)
        process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__?.("Jest");
    return {
        ...withAdapter(own, preset),
        // Set, for a preset's to be left out too.
        ...(preset.coverageThreshold ? { coverageThreshold: undefined } : {}),
        ...(listed.length > 0
            ? { projects: await readProjects(listed, config.rootDir, configPath) }
            : {}),
        // Concurrent tests in one file would share the worker's scope.
        maxConcurrency: 1,
        reporters: [
            ...(merged.reporters === undefined ? ["default"] : asList(merged.reporters)),
            here("jestReporter.mjs"),
        ],
    };
}
