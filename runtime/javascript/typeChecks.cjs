"use strict";
// How TypeScript compiles a project: for ts-node and ts-jest, in the process
// that runs the tests, and as the command's own `tsc`.
//
// A program of theirs reads each file as its author wrote it, so it finds the
// errors that it finds without Supercov, and no others. The copy is no text to
// check types in: a probe in a condition stops TypeScript narrowing through it,
// and a measured file says `@ts-nocheck`. Under ts-node, and in a build before
// the tests (`tsc && node --test dist`), a type error in one went unseen, and
// the run passed where the command alone fails.
//
// The code they ask of it is the copy's, which the program prints too: from a
// file it does not hold, with the copy's text and the place of the author's, whose
// imports it has resolved. What the code owes to other files (an import that is
// only a type, a `const enum`, a decorator's metadata) is as a program of the
// copies has it. One of those beside one of the authors' files, which ts-jest had,
// resolves, reads and binds all a project imports a second time.
const { dirname } = require("node:path");
const { files, part } = require("./processStart.cjs");
const { authoredFile, inCopy, workspace } = part("./sourceText.cjs");

// The tests of a mutant passed these checks in the measured run.
const strong = process.env.SUPERCOV_STRONG === "1" || Boolean(process.env.SUPERCOV_STRONG_JOB);

// What a program knows of a file besides its text. The last five are the file's
// own before TypeScript 5.3.
const PLACE = ["path", "resolvedPath", "originalFileName", "packageJsonLocations", "packageJsonScope",
    "imports", "moduleAugmentations", "ambientModuleNames", "resolvedModules", "resolvedTypeReferenceDirectiveNames"];

/** The code of the copy whose text is `text`, by the program that holds the author's file. */
const print = (ts, program, author, text, transformers) => {
    // Parsed as the author's was. What says so is on the file from TypeScript
    // 4.7 on, which is also the first to take it.
    const { languageVersion, impliedNodeFormat, setExternalModuleIndicator, jsDocParsingMode } = author;
    const how = setExternalModuleIndicator ? { languageVersion, impliedNodeFormat, setExternalModuleIndicator, jsDocParsingMode } : languageVersion;
    const copy = ts.createSourceFile(author.fileName, text, how, true, author.scriptKind);
    for (const name of PLACE)
        copy[name] = author[name];
    // It is not checked as it is printed, as any file is. TypeScript heeds this
    // from 5.6 on; the errors an older one finds in the copy would be the
    // author's file's, had that not been checked by then.
    // Nor is it printed under `noEmitOnError` where the author's has one.
    copy.checkJsDirective = { enabled: false, pos: 0, end: 0 };
    const options = program.getCompilerOptions();
    if ((typeof ts.canIncludeBindAndCheckDiagnostics !== "function" || options.noEmitOnError) && !strong)
        program.getSemanticDiagnostics(author);
    ts.bindSourceFile(copy, options);
    const outputFiles = [];
    const write = (name, text, writeByteOrderMark) => outputFiles.push({ name, writeByteOrderMark, text });
    const { emitSkipped, diagnostics } = program.emit(copy, write, undefined, false, transformers);
    return { outputFiles, emitSkipped, diagnostics };
};

// Each file a process loads that their TypeScript has not seen makes another
// program, and TypeScript from 5.6 on asks of every file in one that is a
// package's what the nearest package.json says. A host that keeps what it
// resolved is asked once. Theirs are not, so each of a suite's test files had the
// same few hundred package.json files parsed again, for every declaration file
// beside them: half the time NestJS's own tests took, plain. Both keep the text
// they read of a file for the life of the process, so what one says is the same
// each time, and is kept with it.
//
// The cache is one of its own, of what package.json files say and nothing else:
// TypeScript reports what went wrong with a lookup it finds in a host's cache,
// and has none here. Both look modules up in another.
const keepsPackages = (ts, host, options) => {
    // TypeScript words what it traces of its lookups by where it found it.
    if (options.traceResolution)
        return;
    const canonical = host.useCaseSensitiveFileNames?.() ? (name) => name : (name) => name.toLowerCase();
    const cache = ts.createModuleResolutionCache(host.getCurrentDirectory(), canonical, options);
    host.getModuleResolutionCache ??= () => cache;
};
// Nor does ts-node keep where a package of types is, which each program asks
// again of every file that names one. It may change the answer it gets, so gets
// its own.
const keepsTypes = (ts) => {
    const kept = new WeakMap();
    return (name, file, options, host, redirected, cache, mode, ...rest) => {
        // Asked another way, it is for something else.
        if (options.traceResolution || redirected !== undefined || cache !== undefined)
            return ts.resolveTypeReferenceDirective(name, file, options, host, redirected, cache, mode, ...rest);
        let answers = kept.get(options);
        if (answers === undefined)
            kept.set(options, answers = new Map());
        // TypeScript looks from the file's directory up, and less far for the
        // file it makes up for the packages of types a program takes in unasked.
        const from = file.endsWith("/__inferred type names__.ts") ? file : file.slice(0, file.lastIndexOf("/"));
        const key = `${mode}\0${name}\0${from}`;
        let answer = answers.get(key);
        if (answer === undefined)
            answers.set(key, answer = ts.resolveTypeReferenceDirective(name, file, options, host, redirected, cache, mode, ...rest));
        const { resolvedTypeReferenceDirective: found } = answer;
        return { ...answer, resolvedTypeReferenceDirective: found && { ...found } };
    };
};

/**
 * What the author wrote of a file the copy changed, undefined for any other. It
 * is asked with the length of the text that is there: a test can make a file
 * again that a program of its process has read.
 */
const written = (readFile) => {
    const texts = new Map();
    return (name, length) => {
        let known = texts.get(name);
        if (known === undefined || (length !== undefined && length !== known.length)) {
            const file = authoredFile(name);
            texts.set(name, known = { length, text: file === name ? undefined : readFile(file) });
        }
        return known.text;
    };
};

const adapt = (ts) => {
    const authored = written(ts.sys.readFile);
    const createLanguageService = (host, ...rest) => {
        keepsPackages(ts, host, host.getCompilationSettings());
        const { getScriptSnapshot } = host;
        host.getScriptSnapshot = (name) => {
            // Asked first: a host has a file's version from here.
            const copy = getScriptSnapshot.call(host, name);
            const text = copy && authored(name, copy.getLength());
            return text === undefined ? copy : ts.ScriptSnapshot.fromString(text);
        };
        const service = ts.createLanguageService(host, ...rest);
        const { getEmitOutput, getSemanticDiagnostics } = service;
        service.getEmitOutput = (name, ...asked) => {
            const program = authored(name) !== undefined && !asked.some(Boolean) ? service.getProgram() : undefined;
            const author = program?.getSourceFile(name);
            if (author === undefined)
                return getEmitOutput.call(service, name, ...asked);
            const copy = getScriptSnapshot.call(host, name);
            // Both ask for the code, then for the errors, and read the code if
            // there are none. So the author's file is checked first, as it is
            // without Supercov, and not at all where nobody asks.
            let printed;
            const code = () => printed ??= print(ts, program, author, copy.getText(0, copy.getLength()), host.getCustomTransformers?.());
            return {
                get outputFiles() { return code().outputFiles; },
                get emitSkipped() { return code().emitSkipped; },
                get diagnostics() { return code().diagnostics; },
            };
        };
        if (strong)
            service.getSemanticDiagnostics = (name) => authored(name) === undefined ? getSemanticDiagnostics.call(service, name) : [];
        return service;
    };
    // ts-node with its option `compilerHost` has no service.
    const copies = new WeakMap();
    const createIncrementalCompilerHost = (options, system = ts.sys) => {
        const readFile = (name, ...rest) => {
            const copy = system.readFile(name, ...rest);
            return copy === undefined ? copy : authored(name, copy.length) ?? copy;
        };
        const host = ts.createIncrementalCompilerHost(options, { ...system, readFile });
        keepsPackages(ts, host, options);
        copies.set(host, (name) => system.readFile(name));
        return host;
    };
    const printing = (builder, copyOf) => {
        const { emit } = builder;
        if (copyOf !== undefined)
            builder.emit = (file, write, token, declarations, transformers) => {
                if (file === undefined || declarations || authored(file.fileName) === undefined)
                    return emit.call(builder, file, write, token, declarations, transformers);
                const printed = print(ts, builder.getProgram(), file, copyOf(file.fileName), transformers);
                for (const { name, text, writeByteOrderMark } of printed.outputFiles)
                    write(name, text, writeByteOrderMark);
                return printed;
            };
        return builder;
    };
    // As a module of its own: ts-jest or a plugin may copy what it exports.
    const exported = Object.getOwnPropertyDescriptors(ts);
    const own = {
        createLanguageService,
        resolveTypeReferenceDirective: keepsTypes(ts),
        createIncrementalCompilerHost,
        createIncrementalProgram: (asked) => printing(ts.createIncrementalProgram(asked), copies.get(asked.host)),
        createEmitAndSemanticDiagnosticsBuilderProgram: (...asked) => printing(ts.createEmitAndSemanticDiagnosticsBuilderProgram(...asked), copies.get(asked[2])),
    };
    for (const name of Object.keys(own))
        if (typeof ts[name] === "function")
            exported[name] = { configurable: true, enumerable: true, writable: true, value: own[name] };
    return Object.defineProperties({}, exported);
};

const adapted = new WeakMap();
/** TypeScript for ts-node or ts-jest: `ts`, but for the few functions above. */
function forTypeChecks(ts) {
    let given = adapted.get(ts);
    if (given === undefined)
        adapted.set(ts, given = adapt(ts));
    return given;
}

// `tsc` keeps notes for the next time (`.tsbuildinfo`), which say of a build what
// needs no output again. What a run puts out stays in its copy: by the project's
// own notes the copy would miss an output, and by the copy's the project.
const copy = workspace.replaceAll("\\", "/");
const local = (file) => inCopy(file) ?? `outside/${file.split(/[:\\/]+/).filter(Boolean).join("/")}`;

// Each file of notes this process builds by, with its record in
// `.supercov/typescript`: which file it is that a build in this copy wrote there.
// The next build writes over it. One that is removed and made again is another.
const records = new Map();
const identity = (file) => {
    const { ino, birthtimeMs } = files.statSync(file, { throwIfNoEntry: false }) ?? {};
    return `${ino} ${birthtimeMs}`;
};
const keep = (file) => files.writeFileSync(records.get(file), identity(file));

// Each file of notes this process checks by, from one run to the next. `tsc -b`
// looks again at what is newer than they are, and a file someone writes while a
// run goes is not in its copy: older than what the run wrote at its end, it was
// passed over by the next. They have the time the run started instead, before
// its copy was made.
const checks = new Set();
const started = new Date(Number(process.env.SUPERCOV_STARTED_AT));
/** Whether a file lies in the copy, and where no link leads out of it. */
const ofCopy = (file) => {
    if (inCopy(file) === undefined)
        return false;
    let directory = dirname(file);
    while (!files.existsSync(directory))
        directory = dirname(directory);
    return inCopy(files.realpathSync(directory)) !== undefined;
};

/**
 * Where a build has its notes: in `file`, as without Supercov, so a command that
 * removes them with its last output builds everything again. Those there that no
 * build in this copy wrote are the project's, and go. By their record they stay in
 * the copy when the command's files are brought to the project (workspace.rs).
 */
const ofBuild = (file) => {
    const record = `${copy}.supercov/typescript/${local(file)}`;
    // Elsewhere, whether the command removed them is not to be known: a build
    // goes by its own alone.
    if (!ofCopy(file)) {
        if (!records.has(file))
            files.rmSync(record, { force: true });
        records.set(file);
        return record;
    }
    if (!files.existsSync(record) || files.readFileSync(record, "utf8") !== identity(file))
        files.rmSync(file, { force: true });
    records.set(file, record);
    files.mkdirSync(dirname(record), { recursive: true });
    keep(file);
    return file;
};

/**
 * Where a check has its notes. It puts out nothing, and they are kept for the
 * next run's: they name each package by the way to it, which is another from the
 * copy than from the project. A container that has the copy alone has them there.
 */
const ofCheck = (file) => {
    const kept = `${process.env.SUPERCOV_SOURCE_PROJECT_ROOT}/.supercov`.replaceAll("\\", "/");
    // Runs at the same time have a copy each, `workspace-2` the second.
    const [, name] = copy.slice(copy.lastIndexOf("/.supercov/") + "/.supercov/".length).split("/");
    if (!files.existsSync(kept))
        return file;
    const notes = `${kept}/cache/typescript/${name}/${local(file)}`;
    checks.add(notes);
    return notes;
};

// A program's outputs that run.
const CODE = /\.[cm]?jsx?(?:\.map)?$/;

/**
 * What the command's `tsc` makes each of its programs with (frameworks.cjs):
 * `createProgram`, but for the files it reads and the code it writes. What else
 * it writes, as declarations are, is of the author's.
 */
function forCommand(ts) {
    const { createProgram, getParsedCommandLineOfConfigFile, getTsBuildInfoEmitOutputFilePath, sys } = ts;
    const { readFile, setModifiedTime, writeFile } = sys;
    const authored = written(readFile);
    let bundled = false;
    sys.readFile = (name, ...rest) => (bundled ? undefined : authored(name)) ?? readFile(name, ...rest);
    sys.writeFile = (name, ...rest) => {
        writeFile(name, ...rest);
        if (records.get(name))
            keep(name);
        if (checks.has(name))
            setModifiedTime(name, started);
    };
    sys.setModifiedTime = (name, time) => setModifiedTime(name, checks.has(name) ? started : time);
    const withNotes = (...asked) => {
        const parsed = getParsedCommandLineOfConfigFile(...asked);
        // TypeScript has had this function since 3.6, and notes since 3.4.
        const notes = parsed && getTsBuildInfoEmitOutputFilePath?.(parsed.options);
        const at = notes && (parsed.options.noEmit && !strong ? ofCheck : ofBuild)(notes);
        if (at !== notes)
            parsed.options.tsBuildInfoFile = at;
        return parsed;
    };
    const create = (...asked) => {
        const { options, host } = Array.isArray(asked[0]) ? { options: asked[1], host: asked[2] } : asked[0];
        // One output for all files is not one file's to print: a program that
        // writes one reads the copies.
        bundled = !options.noEmit && Boolean(options.outFile || options.out);
        const program = createProgram(...asked);
        if (bundled)
            return program;
        const own = { ...program };
        // Their declarations are nobody's.
        const code = (author, transformers) => {
            const { declaration, composite } = options;
            try {
                options.declaration = options.composite = undefined;
                return print(ts, own, author, readFile(author.fileName), transformers).outputFiles;
            }
            finally {
                Object.assign(options, { declaration, composite });
            }
        };
        program.emit = (file, write = host.writeFile, token, only, transformers, ...rest) => {
            const printed = new Map();
            return own.emit(file, (name, text, mark, onError, sources, ...more) => {
                const source = sources?.[0].fileName;
                if (source === undefined || !CODE.test(name) || authored(source) === undefined)
                    return write(name, text, mark, onError, sources, ...more);
                // What it names is the file as it was transformed to be written.
                if (!printed.has(source))
                    printed.set(source, code(own.getSourceFile(source), transformers));
                return write(name, printed.get(source).find((output) => output.name === name).text, mark, onError, sources, ...more);
            }, token, only, transformers, ...rest);
        };
        return program;
    };
    return { createProgram: create, getParsedCommandLineOfConfigFile: withNotes };
}

module.exports = { forCommand, forTypeChecks };
