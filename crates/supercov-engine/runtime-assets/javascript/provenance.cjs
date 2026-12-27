"use strict";
const { isAbsolute, relative, sep } = require("node:path");
// As the run names it: a test can change its environment.
const PROJECT = process.env.SUPERCOV_PROJECT_ROOT;
/** `file` from `directory`, where it is in it. */
function within(directory, file) {
    const path = directory ? relative(directory, file) : "..";
    return path === ".." || path.startsWith(`..${sep}`) || isAbsolute(path) ? undefined : path;
}
/**
 * A test file as records name it: from the project's root, wherever its
 * runner was started. The packages of a repository each run their own from
 * their own directory, and two can both have a `test/index.test.js`.
 */
function testFileName(file) {
    return (within(PROJECT, file) ?? relative(process.cwd(), file)).split(sep).join("/");
}
/**
 * The package a Vitest started in, from the project's root, before a test's
 * id: Vitest makes its own from the file's path in the package.
 */
function vitestId(id) {
    const directory = process.env.SUPERCOV_VITEST_PACKAGE;
    return directory ? `vitest:${directory}:${id}` : `vitest:${id}`;
}
// The words of a path that say what kind of tests are in it.
const KINDS = new Map(Object.entries({
    unit: "unit",
    component: "component",
    components: "component",
    ct: "component",
    integration: "integration",
    int: "integration",
    e2e: "e2e",
    "end-to-end": "e2e",
    offline: "e2e",
    online: "e2e",
}));
const KIND_WORDS = /(?:^|[/_.-])(unit|components?|ct|integration|int|e2e|end-to-end|offline|online)(?=[/_.-]|$)/gi;
// A path with none of these has no such word, and most have none. Each process
// that runs tests asks of its file, and makes its patterns anew.
const HINTS = ["unit", "comp", "ct", "int", "e2e", "end", "line"];
// A runner that can only drive the whole system through its external interface
// is evidence, not a guess. Nothing else here is: a token in a filename is a
// convention someone may not have followed.
const STRONG_RUNNER_KINDS = { playwright: "e2e" };
// The most specific token in a segment wins, not the first one this list
// happens to hold. `checkout-integration-e2e` is an e2e spec whose name notes
// what it integrates; ordering by array position called it an integration.
function segmentKind(segment) {
    const lower = segment?.toLowerCase() ?? "";
    if (!HINTS.some((hint) => lower.includes(hint)))
        return undefined;
    // gatewayE2e.test.ts and responseIntegration.test.ts are conventional
    // camel-case paths too. Do not infer kinds from test titles or API usage.
    const words = segment.replace(/([a-z0-9])([A-Z])/g, "$1-$2");
    // Each kind is where its first word is.
    const found = new Set();
    for (const [, word] of words.matchAll(KIND_WORDS))
        found.add(KINDS.get(word.toLowerCase()));
    return [...found].at(-1);
}
function classifiedKind(value) {
    if (!value)
        return undefined;
    return segmentKind(value);
}
// A directory is a deliberate choice about where a suite lives; a filename is
// often just a description of the thing under test. Read directories from the
// deepest inwards, so the nearest enclosing suite wins.
function directoryKind(file) {
    if (!file)
        return undefined;
    const segments = file.replaceAll("\\", "/").split("/").slice(0, -1);
    for (let index = segments.length - 1; index >= 0; index -= 1) {
        const kind = segmentKind(segments[index]);
        if (kind)
            return kind;
    }
    return undefined;
}
function basenameKind(file) {
    if (!file)
        return undefined;
    return segmentKind(file.replaceAll("\\", "/").split("/").pop());
}
// A tag naming a test level says what the test is, as an explicit kind does.
const KIND_TAGS = new Set(["unit", "component", "integration", "e2e"]);
// `@word` in a title is a tag, as Playwright reads one: `checkout @e2e`. Made
// for the first title with an `@`: its classes of letters take V8 a while.
let titleTag;
const titleTags = () => titleTag ??= /(?:^|\s)@([\p{L}\p{N}_][\p{L}\p{N}_:./-]*)/gu;
// The tags a test carries: those its runner names, then any `@word` in its
// titles, without the `@`, each once. Only text the runner already handed
// over is read, so a run costs what it did.
function testTags(named, titles) {
    const tags = [];
    const add = (value) => {
        const tag = String(value).trim().replace(/^@/, "");
        if (tag && !tags.includes(tag))
            tags.push(tag);
    };
    for (const tag of Array.isArray(named) ? named : [])
        add(tag);
    for (const title of Array.isArray(titles) ? titles : []) {
        if (typeof title !== "string" || !title.includes("@"))
            continue;
        for (const match of title.matchAll(titleTags()))
            add(match[1]);
    }
    return tags;
}
// The spec file a Playwright test is in: the one the runner loaded, not the
// one that called `test(...)`, which is another where a library or a helper of
// the project's registers tests. A test case (the runner's) or a test info.
function specFile(test) {
    return test._requireFile || test.file || test.location?.file;
}
function inferTestProvenance({ runner, file, project, explicitKind, tags, }) {
    const carried = tags ?? [];
    const kindTag = explicitKind?.trim()
        ? undefined
        : carried.find((tag) => KIND_TAGS.has(tag.toLowerCase()));
    const provenance = kindTag
        ? {
            runner,
            kind: kindTag.toLowerCase(),
            ...(project ? { project } : {}),
            source: "tag",
        }
        : inferredProvenance({ runner, file, project, explicitKind });
    return carried.length > 0 ? { ...provenance, tags: carried } : provenance;
}
// Told of one test after another of a file.
let last;
function inferredProvenance(test) {
    if (last === undefined || ["runner", "file", "project", "explicitKind"].some((name) => test[name] !== last.test[name]))
        last = { test, provenance: provenanceOf(test) };
    return last.provenance;
}
function provenanceOf({ runner, file, project, explicitKind, }) {
    if (explicitKind?.trim()) {
        return {
            runner,
            kind: explicitKind.trim().toLowerCase(),
            ...(project ? { project } : {}),
            source: "explicit",
        };
    }
    const projectKind = classifiedKind(project);
    if (projectKind) {
        return {
            runner,
            kind: projectKind,
            ...(project ? { project } : {}),
            source: "project",
        };
    }
    // A directory outranks the runner: putting a Playwright spec under
    // `tests/integration/` is a statement about that suite.
    const directory = directoryKind(file);
    if (directory) {
        return {
            runner,
            kind: directory,
            ...(project ? { project } : {}),
            source: "path",
        };
    }
    // A filename token does not. `storefront-empire-integration.spec.ts` drove
    // a real browser; reading `integration` out of its name reported 102 lines
    // as untouched by E2E while a browser had rendered them. The runner knows
    // better than the filename here, so it is asked first.
    const strong = STRONG_RUNNER_KINDS[runner];
    if (strong) {
        return {
            runner,
            kind: strong,
            ...(project ? { project } : {}),
            source: "runner-default",
        };
    }
    const basename = basenameKind(file);
    if (basename) {
        return {
            runner,
            kind: basename,
            ...(project ? { project } : {}),
            source: "path",
        };
    }
    const defaultKind = runner === "vitest" || runner === "jest" || runner === "node:test" || runner === "bun:test" || runner === "mocha" || runner === "ava" || runner === "tap"
        ? "unit"
        : "unknown";
    return {
        runner,
        kind: defaultKind,
        ...(project ? { project } : {}),
        source: defaultKind === "unknown" ? "unknown" : "runner-default",
    };
}

/**
 * A Playwright test's id: Playwright makes it from the spec's path under its
 * configuration's `testDir`, and two configurations can have one spec path.
 */
function playwrightTestId(id) {
    const configuration = process.env.SUPERCOV_PLAYWRIGHT_OWN_CONFIG;
    return configuration ? `${configuration}::${id}` : id;
}
module.exports = { inferTestProvenance, playwrightTestId, specFile, testFileName, testTags, vitestId };
