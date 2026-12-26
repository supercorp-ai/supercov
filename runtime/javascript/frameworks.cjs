"use strict";
// Code added to some packages as a process loads them: Next.js, `send` (which
// Express serves files with), Jest's runtime, ts-node and ts-jest each take the
// copy for something it is not, or do again for every test file what a run needs
// once.
const Module = require("node:module");
const { resolve, sep } = require("node:path");
const { files } = require("./processStart.cjs");

// Next.js looks for lockfiles from its directory upwards, takes the outermost
// as its workspace root, and warns when it finds more than one. The copy
// holds the project's lockfile and lies inside the project, so every build
// under Supercov warned twice that the root "may not be correct", naming the
// copy's lockfile. The root Next picks is the project, which is right: it
// holds the copy and the dependencies. The copy's lockfile is taken out of
// the warning, which is not printed when no other is left; one the project
// really has twice still warns.
//
// The warning is recognised by its text where Next prints it, in whatever
// process loads Next: started by its own command, by a server of the
// project's, or from a script. Next 15.4 to 16.4 print it through `warnOnce`.
const copy = resolve(__dirname, "../..") + sep;
const copies = [...new Set([copy, (() => {
            try {
                return `${files.realpathSync(copy)}${sep}`;
            }
            catch {
                return copy;
            }
        })()])];
const quieted = `
;try { typeof warnOnce === "function" && (warnOnce = ((print) => function (...message) {
const text = message[0];
if (typeof text !== "string" || !text.includes("multiple lockfiles"))
    return print.apply(this, message);
const copies = ${JSON.stringify(copies)};
const lines = text.split("\\n");
const listed = (line) => /^\\s+\\* \\S/.test(line);
const kept = lines.filter((line) => !listed(line) || !copies.some((copy) => line.trim().slice(2).startsWith(copy)));
if (!kept.some(listed))
    return undefined;
return print.apply(this, [kept.join("\\n"), ...message.slice(1)]);
})(warnOnce)); } catch {}
`.replace(/\n\s*/g, " ");
// A strong pass's `next build` does not check types. The check emits
// nothing the server runs, and says nothing of a mutant: its worker reads
// the sources as their authors wrote them (authoredView.cjs), switches and
// all left out, so it checks the checkout the measured run built already. It
// took 12 s of a 30 s build, in every job of a pass split across jobs. A
// measured run still checks: whether its command passes is the project's.
const unchecked = process.env.SUPERCOV_STRONG === "1" ? `
;try { loadConfig = ((load) => async function loadConfig(...args) {
const config = await load.apply(this, args);
try {
    if (config && typeof config === "object") config.typescript = { ...(config.typescript || {}), ignoreBuildErrors: true };
} catch {}
return config;
})(loadConfig); } catch {}
`.replace(/\n\s*/g, " ") : "";
// A project's `turbopack.root`, set to its own directory, names the copy
// here, while the copy's dependencies are links into the project's
// node_modules. Turbopack resolves no package outside its root and
// panicked "Next.js package not found". The root Next settles on is
// widened to the nearest directory that holds the real `next` package
// too -- the project, which holds the copy; one that holds it is kept.
const widened = `
;try { loadConfig = ((load) => async function loadConfig(...args) {
const config = await load.apply(this, args);
try {
    const path = require("path"), fs = require("fs");
    const root = config && config.turbopack && config.turbopack.root;
    if (typeof root === "string") {
        const dir = path.resolve(args[1] || process.cwd());
        const held = [fs.realpathSync(path.dirname(require.resolve("next/package.json", { paths: [dir] })))];
        for (let at = dir; at.includes(path.sep + ".supercov" + path.sep); at = path.dirname(at)) {
            try { held.push(fs.realpathSync(path.join(at, "node_modules"))); } catch {}
        }
        let common = fs.realpathSync(root).split(path.sep);
        for (const target of held) {
            const parts = target.split(path.sep);
            let i = 0;
            while (i < common.length && i < parts.length && common[i] === parts[i]) i++;
            common = common.slice(0, i);
        }
        const widened = common.join(path.sep) || path.sep;
        if (widened !== fs.realpathSync(root)) {
            config.turbopack.root = widened;
            config.outputFileTracingRoot = widened;
        }
    }
} catch {}
return config;
})(loadConfig); } catch {}
`.replace(/\n\s*/g, " ");
const append = (content, code) => {
    // After the last statement, before the source map's line.
    const map = content.lastIndexOf("\n//# sourceMappingURL=");
    return map < 0 ? `${content}${code}` : `${content.slice(0, map)}${code}${content.slice(map)}`;
};
// Express's `res.sendFile` given a whole path refuses one with a name in it
// that starts with a dot: `send`, which serves it, takes any for a hidden file
// of the project's. The copy lies in `.supercov`, so every file sent this way
// was a 404. A path in the copy is judged as the project's own, which is
// refused still where the project itself holds, or lies in, such a directory.
// This is appended to `send` as it is compiled.
const sendAsProject = (() => {
    const checkout = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;
    const copyRoot = process.env.SUPERCOV_PROJECT_ROOT;
    if (!checkout || !copyRoot || checkout === copyRoot)
        return "";
    const names = (path) => path.replace(/[\\/]$/, "").split(sep);
    const copies = [copyRoot];
    try {
        copies.push(files.realpathSync(copyRoot));
    }
    catch {
        // As named.
    }
    return `
;try { containsDotFile = ((dotted) => function containsDotFile(parts) {
    const copies = ${JSON.stringify([...new Set(copies)].map(names))};
    const copy = copies.find((copy) => copy.every((name, at) => name === parts[at]));
    return dotted.call(this, copy ? [...${JSON.stringify(names(checkout))}, ...parts.slice(copy.length)] : parts);
})(containsDotFile); } catch {}
`.replace(/\n\s*/g, " ");
})();
const SEND = /[\\/]node_modules[\\/]send[\\/]index\.js$/;
// Jest gives every test file a source-map-support of its own, and
// `expect(...).toThrow` reads the error's stack: each test file that did
// parsed the map of each measured file in it again, a fifth of the time a
// measured run of Commander's suite took. A worker keeps what a map parses
// to, out of the test files' own environments: held there, one test file's
// would stay alive for the next. The parser is the library's own, and
// `_parseMappings` is where it leaves its result.
const KEPT_MAPPINGS = 2_000_000;
const keptMappings = new Map();
let keptLength = 0;
function parsedMappings(library, mappings, sourceRoot) {
    const key = `${sourceRoot ?? ""}\0${mappings}`;
    let parsed = keptMappings.get(key);
    if (parsed) {
        // The least recently read goes first.
        keptMappings.delete(key);
    }
    else {
        const { BasicSourceMapConsumer } = Module.createRequire(library)(library);
        parsed = Object.create(BasicSourceMapConsumer.prototype);
        parsed._parseMappings(mappings, sourceRoot);
        if (!Array.isArray(parsed.__generatedMappings) || !Array.isArray(parsed.__originalMappings))
            throw new TypeError("a source-map library that keeps its mappings elsewhere");
        keptLength += key.length;
    }
    keptMappings.set(key, parsed);
    for (const oldest of keptMappings.keys()) {
        if (keptLength <= KEPT_MAPPINGS || oldest === key)
            break;
        keptMappings.delete(oldest);
        keptLength -= oldest.length;
    }
    return parsed;
}
const SOURCE_MAP_CONSUMER = /[\\/]node_modules[\\/]source-map[\\/]lib[\\/]source-map-consumer\.js$/;
const keptParse = (library) => `
;try { BasicSourceMapConsumer.prototype._parseMappings = ((parse, kept) => function SourceMapConsumer_parseMappings(mappings, sourceRoot) {
    try {
        const parsed = kept(${JSON.stringify(library)}, mappings, sourceRoot);
        this.__generatedMappings = parsed.__generatedMappings;
        this.__originalMappings = parsed.__originalMappings;
    } catch {
        parse.call(this, mappings, sourceRoot);
    }
})(BasicSourceMapConsumer.prototype._parseMappings, require("vm").runInThisContext("process.__SUPERCOV_PARSED_MAPPINGS__")); } catch {}
`.replace(/\n\s*/g, " ");
// Jest loads a test's modules itself: what its runtime reads of a file it
// then compiles comes from `transformFile`, and from 30.4 from the `transform`
// of a cache each runtime holds, of a class of no name outside it: that one is
// met on the runtime's first module.
function jestModule(filename, options, code) {
    if (sendAsProject && SEND.test(filename))
        return `${code}\n${sendAsProject}`;
    // Jest's own, not one a test imports.
    if (options?.isInternalModule && SOURCE_MAP_CONSUMER.test(filename))
        return `${code}\n${keptParse(filename)}`;
    return code;
}
const jestRuntime = `
;try { ((runtime, read) => {
    const reads = (reader, name) => {
        const transform = reader[name];
        reader[name] = function (filename, options) {
            return read(filename, options, transform.call(this, filename, options));
        };
    };
    if (typeof runtime.transformFile === "function")
        return reads(runtime, "transformFile");
    const loads = ["requireInternalModule", "requireModule", "unstable_importModule"].map((name) => [name, runtime[name]]);
    for (const [name, load] of loads)
        runtime[name] = function (...args) {
            for (const [name, load] of loads)
                runtime[name] = load;
            if (this.transformCache)
                reads(Object.getPrototypeOf(this.transformCache), "transform");
            return load.apply(this, args);
        };
})((module.exports.default ?? module.exports).prototype, process.__SUPERCOV_JEST_MODULE__); } catch {}
`.replace(/\n\s*/g, " ");

// ts-node and ts-jest check types as they compile: each file a process loads
// that their TypeScript has not seen makes another program, and TypeScript from
// 5.6 on asks of every file in one that is a package's what the nearest
// package.json says. A host that keeps what it resolved is asked once. Theirs
// are not, so each of a suite's test files had the same few hundred package.json
// files parsed again, for every declaration file beside them: half the time
// NestJS's own tests took, plain. Both keep the text they read of a file for the
// life of the process, so what one says is the same each time, and is kept with
// it.
//
// The cache is one of its own, of what package.json files say and nothing else:
// TypeScript reports what went wrong with a lookup it finds in a host's cache,
// and has none here. Both look modules up in another.
const keepsPackages = (host, ts, cwd, getCanonicalFileName, options) => {
    // TypeScript words what it traces of its lookups by where it found it.
    if (options.traceResolution)
        return;
    const cache = ts.createModuleResolutionCache(cwd, getCanonicalFileName, options);
    host.getModuleResolutionCache ??= () => cache;
};
// Nor does ts-node keep where a package of types is, which each program asks
// again of every file that names one. It may change the answer it gets, so gets
// its own.
const keepsTypes = (ts, options) => {
    const answers = new Map();
    const resolveTypeReferenceDirective = (name, file, asked, ...rest) => {
        const [, redirected, cache, mode] = rest;
        // Asked another way, it is for something else.
        if (asked !== options || options.traceResolution || redirected !== undefined || cache !== undefined)
            return ts.resolveTypeReferenceDirective(name, file, asked, ...rest);
        // TypeScript looks from the file's directory up, and less far for the
        // file it makes up for the packages of types a program takes in unasked.
        const from = file.endsWith("/__inferred type names__.ts") ? file : file.slice(0, file.lastIndexOf("/"));
        const key = `${mode}\0${name}\0${from}`;
        let answer = answers.get(key);
        if (answer === undefined)
            answers.set(key, answer = ts.resolveTypeReferenceDirective(name, file, asked, ...rest));
        const { resolvedTypeReferenceDirective: found } = answer;
        return { ...answer, resolvedTypeReferenceDirective: found && { ...found } };
    };
    return Object.create(ts, { resolveTypeReferenceDirective: { value: resolveTypeReferenceDirective } });
};
const tsNode = (exports) => {
    const { createResolverFunctions } = exports;
    exports.createResolverFunctions = (asked) => {
        const { ts, cwd, getCanonicalFileName, config: { options } } = asked;
        // Before 10.5 ts-node called it `serviceHost`.
        keepsPackages(asked.host ?? asked.serviceHost, ts, cwd, getCanonicalFileName, options);
        return createResolverFunctions({ ...asked, ts: keepsTypes(ts, options) });
    };
};
// ts-jest makes its host where it makes the service, which it asks of the
// TypeScript it holds.
const tsJest = ({ TsCompiler: { prototype } }) => {
    const create = prototype._createLanguageService;
    prototype._createLanguageService = function () {
        const ts = this._ts;
        const canonical = ts.sys.useCaseSensitiveFileNames ? (name) => name : (name) => name.toLowerCase();
        this._ts = Object.create(ts, { createLanguageService: { value: (host, ...rest) => {
            keepsPackages(host, ts, this.configSet.cwd, canonical, this._initialCompilerOptions);
            return ts.createLanguageService(host, ...rest);
        } } });
        try {
            return create.call(this);
        } finally {
            this._ts = ts;
        }
    };
};

// `next build` type-checks in a worker of its own instead of running tsc. A
// probe in a condition stops TypeScript narrowing through it, so an inferred
// return type widens, and a file outside the source roots that calls the
// function fails the build on code nobody wrote ("'client' is possibly
// 'null'"). Only that worker gets the authored view (authoredView.cjs): the
// bundler, and `next dev`, which sets TypeScript up in its main process, must
// read the copies.
const entrypoint = process.argv[1]?.replaceAll("\\", "/") ?? "";
let typeChecks = /\/node_modules\/next\/dist\/compiled\/jest-worker\/processChild\.js$/.test(entrypoint) ||
    // A worker thread, where Node marks this function (v8CoverageHook.cjs).
    (process.chdir.disabled === true && /\/node_modules\/(?:\.bin\/next$|next\/dist\/)/.test(entrypoint));

/** The text to compile for one of these packages' files. */
function appended(content, filename) {
    if (/[\\/]next[\\/]dist[\\/]lib[\\/]verify-typescript-setup\.js$/.test(filename)) {
        if (typeChecks) {
            typeChecks = false;
            require("./authoredView.cjs").installAuthoredSourceView();
        }
        return content;
    }
    if (/[\\/]next[\\/]dist[\\/]build[\\/]output[\\/]log\.js$/.test(filename))
        return append(content, quieted);
    if (/[\\/]next[\\/]dist[\\/]server[\\/]config\.js$/.test(filename))
        return append(content, `${widened}${unchecked}`);
    if (sendAsProject && SEND.test(filename))
        return `${content}\n${sendAsProject}`;
    if (/[\\/]jest-runtime[\\/]build[\\/]index\.js$/.test(filename)) {
        for (const [name, value] of [["__SUPERCOV_JEST_MODULE__", jestModule], ["__SUPERCOV_PARSED_MAPPINGS__", parsedMappings]])
            Object.defineProperty(process, name, { configurable: true, enumerable: false, writable: true, value });
        return `${content}\n${jestRuntime}`;
    }
    return content;
}

/** One of these packages' files has run: what it exports may be changed. */
function loaded(exports, filename) {
    if (/[\\/]ts-node[\\/]dist[\\/]resolver-functions\.js$/.test(filename))
        tsNode(exports);
    if (/[\\/]compiler[\\/]ts-compiler\.js$/.test(filename))
        tsJest(exports);
}

module.exports = { appended, loaded };
