"use strict";
// What ts-node and ts-jest get for TypeScript. Both check types as they
// compile, in the process that runs the tests.
//
// A program of theirs reads each file as its author wrote it, so it finds the
// errors that it finds without Supercov, and no others. The copy is no text to
// check types in: a probe in a condition stops TypeScript narrowing through it,
// and a measured file says `@ts-nocheck`. Under ts-node a type error in one went
// unseen, and the run passed where the command alone fails.
//
// The code they ask of it is the copy's, which the program prints too: from a
// file it does not hold, with the copy's text and the place of the author's, whose
// imports it has resolved. What the code owes to other files (an import that is
// only a type, a `const enum`, a decorator's metadata) is as a program of the
// copies has it. One of those beside one of the authors' files, which ts-jest had,
// resolves, reads and binds all a project imports a second time.
const { part } = require("./processStart.cjs");

// The tests of a mutant passed these checks in the measured run.
const strong = process.env.SUPERCOV_STRONG === "1" || Boolean(process.env.SUPERCOV_STRONG_JOB);

// What a program knows of a file besides its text. The last five are the file's
// own before TypeScript 5.3.
const PLACE = ["path", "resolvedPath", "originalFileName", "packageJsonLocations", "packageJsonScope",
    "imports", "moduleAugmentations", "ambientModuleNames", "resolvedModules", "resolvedTypeReferenceDirectiveNames"];

/** The code of the copy whose text is `text`, by the program that holds the author's file. */
const print = (ts, program, author, text, transformers) => {
    const copy = ts.updateLanguageServiceSourceFile(author, ts.ScriptSnapshot.fromString(text), `${author.version} copy`, undefined);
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

const adapt = (ts) => {
    const { authoredFile } = part("./sourceText.cjs");
    const texts = new Map();
    // What the author wrote of a file the copy changed, undefined for any other.
    const authored = (name) => {
        if (!texts.has(name)) {
            const file = authoredFile(name);
            texts.set(name, file === name ? undefined : ts.sys.readFile(file));
        }
        return texts.get(name);
    };
    const createLanguageService = (host, ...rest) => {
        keepsPackages(ts, host, host.getCompilationSettings());
        const { getScriptSnapshot } = host;
        host.getScriptSnapshot = (name) => {
            // Asked first: a host has a file's version from here.
            const copy = getScriptSnapshot.call(host, name);
            const text = copy && authored(name);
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
            return copy === undefined ? copy : authored(name) ?? copy;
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

module.exports = { forTypeChecks };
