import assert from "node:assert/strict";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";

// The repository's own TypeScript has no compiler API, so this is one that says
// what it was asked: a file's errors are its lines with "error" in them, and its
// code is its text in capitals. A program prints a file only if it is bound, and
// whatever it is given, as the real one does. Its exports cannot be assigned to,
// as the real one's cannot. The scripts mocha-failure-output.mjs,
// jest-transformers-integration.mjs and typescript-builds.mjs run ts-node,
// ts-jest and `tsc` themselves.
const TYPESCRIPT = `
const { readFileSync } = require('node:fs');
const asked = [];
const snapshot = (text) => ({ getText: (from, to) => text.slice(from, to), getLength: () => text.length });
const fileOf = (fileName, text, version) => ({ fileName, text, version, path: '', imports: undefined });
const parsed = { languageVersion: 9, scriptKind: 3, ...process.env.OLDER ? {} : { impliedNodeFormat: 99, setExternalModuleIndicator() {}, jsDocParsingMode: 0 } };
const programOf = (options, read) => {
  const files = new Map();
  const getSourceFile = (name) => {
    if (!files.has(name) && read(name) !== undefined)
      files.set(name, { ...fileOf(name, read(name), '1'), ...parsed, path: name.toLowerCase(), imports: ['resolved'] });
    return files.get(name);
  };
  return {
    getCompilerOptions: () => options,
    getSourceFile,
    getSemanticDiagnostics(file) {
      asked.push('check ' + file.text);
      return file.checkJsDirective?.enabled === false ? [] : file.text.split('\\n').filter((line) => line.includes('error'));
    },
    emit(file, write, token, declarations, transformers) {
      if (!files.has(file.fileName)) throw new Error('no such file');
      asked.push(['print', file.text, file.path, file.imports, file.version, file.bound, file.checkJsDirective?.enabled, declarations, transformers].join(' '));
      write(file.fileName + '.map', 'map', false);
      write(file.fileName + '.js', file.text.toUpperCase(), true);
      return { emitSkipped: false, diagnostics: ['of the code'] };
    },
  };
};
const ts = {};
for (const [name, value] of Object.entries({
  asked,
  sys: { useCaseSensitiveFileNames: false, readFile: (name) => readFileSync(name, 'utf8') },
  ScriptSnapshot: { fromString: snapshot },
  canIncludeBindAndCheckDiagnostics: process.env.OLDER ? undefined : () => true,
  createModuleResolutionCache: (cwd, canonical, options) => ({ cwd, name: canonical('/A'), options }),
  createSourceFile: (name, text, how, parents, kind) => fileOf(name, text, [typeof how === 'object' ? Object.keys(how).join('+') : how, parents, kind].join(' ')),
  bindSourceFile: (file, options) => { file.bound = 'bound for ' + options.target; },
  createLanguageService(host, registry) {
    const program = programOf(host.getCompilationSettings(), (name) => {
      const text = host.getScriptSnapshot(name);
      return text && text.getText(0, text.getLength());
    });
    return {
      registry,
      packages: host.getModuleResolutionCache?.(),
      getProgram: () => program,
      getSemanticDiagnostics: (name) => program.getSemanticDiagnostics(program.getSourceFile(name)),
      getEmitOutput(name, declarations) {
        const outputFiles = [];
        program.emit(program.getSourceFile(name) ?? { fileName: name }, (name, text) => outputFiles.push({ name, text }), undefined, declarations, host.getCustomTransformers?.());
        return { outputFiles, emitSkipped: false };
      },
    };
  },
  createIncrementalCompilerHost: (options, system = ts.sys) => ({ getCurrentDirectory: () => '/project', useCaseSensitiveFileNames: () => true, readFile: system.readFile }),
  createIncrementalProgram: ({ options, host }) => ts.createEmitAndSemanticDiagnosticsBuilderProgram([], options, host),
  createEmitAndSemanticDiagnosticsBuilderProgram(roots, options, host) {
    const program = programOf(options, (name) => host.readFile(name));
    return { getProgram: () => program, getSourceFile: program.getSourceFile, emit: (...given) => { asked.push('by the builder'); return program.emit(...given); } };
  },
  resolveTypeReferenceDirective(name, file, options, host, redirected, cache, mode) {
    asked.push([name, file, mode, redirected, options.typeRoots].filter((part) => part !== undefined).join(' '));
    return { failedLookupLocations: [], resolvedTypeReferenceDirective: name === 'absent' ? undefined : { resolvedFileName: name } };
  },
})) Object.defineProperty(ts, name, { enumerable: true, get: () => value });
module.exports = ts;
`;
// How the copy is parsed: as the author's file was.
const PARSED = "languageVersion+impliedNodeFormat+setExternalModuleIndicator+jsDocParsingMode true 3";

function answers(t, program, { env, first = [] } = {}) {
  const root = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-type-checks-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const copy = resolve(root, ".supercov/workspaces/workspace/app");
  const write = (file, contents) => {
    mkdirSync(dirname(resolve(copy, file)), { recursive: true });
    writeFileSync(resolve(copy, file), contents);
  };
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(copy, ".supercov/node_modules"), { recursive: true });
  write("node_modules/typescript/lib/typescript.js", TYPESCRIPT);
  write("node_modules/typescript/package.json", JSON.stringify({ name: "typescript", main: "lib/typescript.js" }));
  // Each asks for it by its name or by its file's.
  write("node_modules/ts-node/dist/index.js", "module.exports = require('typescript');");
  write("node_modules/ts-node/register.js", "globalThis.registered = require('./dist/index.js');");
  write("node_modules/ts-jest/dist/utils/importer.js", "module.exports = require(require.resolve('typescript'));");
  write("node_modules/ts-node/dist/none.js", "module.exports = require('./typescript-errors.js');");
  write("node_modules/ts-node/dist/typescript-errors.js", "module.exports = null;");
  write("node_modules/other/index.js", "module.exports = require('typescript');");
  // The copy of a file, and what its author wrote.
  write("src/a.ts", "copy of a");
  write(".supercov/node_modules/.authored/src/a.ts", "a as written");
  write("src/wrong.ts", "copy of wrong");
  write(".supercov/node_modules/.authored/src/wrong.ts", "wrong as written\nan error in it");
  write("src/empty.ts", "copy of empty");
  write(".supercov/node_modules/.authored/src/empty.ts", "");
  write("src/plain.ts", "plain");
  write(".supercov/node_modules/authored-sources.json", JSON.stringify(["src/a.ts", "src/empty.ts", "src/wrong.ts"]));
  write(".supercov/node_modules/authored-sizes.json", JSON.stringify(["copy of a", "copy of empty", "copy of wrong"].flatMap(({ length }) => [length, length])));
  write("program.cjs", `
const ts = require('typescript');
const { readFileSync, existsSync } = require('node:fs');
const given = require('ts-node/dist/index.js');
const file = (name) => __dirname.replaceAll('\\\\', '/') + '/src/' + name;
const host = (more) => ({
  getCompilationSettings: () => ({ target: 9 }), getCurrentDirectory: () => '/project',
  getScriptSnapshot: (name) => existsSync(name) ? ts.ScriptSnapshot.fromString(readFileSync(name, 'utf8')) : undefined,
  getCustomTransformers: () => 'transformers', ...more,
});
const plainly = (value) => JSON.stringify(value).replaceAll(__dirname.replaceAll('\\\\', '/').toLowerCase(), '').replaceAll(__dirname.replaceAll('\\\\', '/'), '');
console.log(plainly((() => {${program}})()));
`);
  const runtime = (name) => resolve(copy, ".supercov/node_modules", name);
  const result = spawnSync(process.execPath, [
    "--require", runtime("v8CoverageHook.cjs"), ...first, `--import=${pathToFileURL(runtime("register.mjs")).href}`, resolve(copy, "program.cjs"),
  ], {
    cwd: copy, encoding: "utf8", timeout: 15000,
    env: { ...process.env, SUPERCOV_PROJECT_ROOT: copy, SUPERCOV_SOURCE_PROJECT_ROOT: root, ...env },
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  return JSON.parse(result.stdout);
}

test("ts-node and ts-jest get a TypeScript that reads files as written, and nothing else does", t => {
  assert.deepEqual(answers(t, `
    const own = Object.keys(given).filter((name) => given[name] !== ts[name]);
    return {
      own, every: Object.keys(given).join() === Object.keys(ts).join(), same: require('ts-jest/dist/utils/importer.js') === given, version: given.sys === ts.sys,
      others: require('other') === ts, none: require('ts-node/dist/none.js'), project: ts === given,
    };
  `), {
    own: ["createLanguageService", "createIncrementalCompilerHost", "createIncrementalProgram", "createEmitAndSemanticDiagnosticsBuilderProgram", "resolveTypeReferenceDirective"],
    every: true, same: true, version: true, others: true, none: null, project: false,
  });
});

test("so does a ts-node the command has Node load first", t => {
  assert.equal(answers(t, "return registered === given;", { first: ["-r", "ts-node/register"] }), true);
});

test("a program reads each file as written, and its code is the copy's", t => {
  assert.deepEqual(answers(t, `
    const service = given.createLanguageService(host(), 'registry');
    const compiled = ['a.ts', 'plain.ts', 'empty.ts'].map(file).map((name) => {
      const output = service.getEmitOutput(name);
      return [service.getSemanticDiagnostics(name), output.emitSkipped, output.outputFiles, output.diagnostics];
    });
    return { compiled, asked: ts.asked, registry: service.registry };
  `), {
    compiled: [
      [[], false, [{ name: "/src/a.ts.map", writeByteOrderMark: false, text: "map" }, { name: "/src/a.ts.js", writeByteOrderMark: true, text: "COPY OF A" }], ["of the code"]],
      [[], false, [{ name: "/src/plain.ts.map", text: "map" }, { name: "/src/plain.ts.js", text: "PLAIN" }], null],
      [[], false, [{ name: "/src/empty.ts.map", writeByteOrderMark: false, text: "map" }, { name: "/src/empty.ts.js", writeByteOrderMark: true, text: "COPY OF EMPTY" }], ["of the code"]],
    ],
    asked: [
      // Checked first, and printed once, with the place of the author's file.
      "check a as written",
      `print copy of a /src/a.ts resolved ${PARSED} bound for 9 false false transformers`,
      "print plain /src/plain.ts resolved 1    transformers",
      "check plain",
      "check ",
      `print copy of empty /src/empty.ts resolved ${PARSED} bound for 9 false false transformers`,
    ],
    registry: "registry",
  });
});

test("an error the author made is there, and the file is not printed", t => {
  assert.deepEqual(answers(t, `
    const service = given.createLanguageService(host());
    service.getEmitOutput(file('wrong.ts'));
    return [service.getSemanticDiagnostics(file('wrong.ts')), ts.asked];
  `), [["an error in it"], ["check wrong as written\nan error in it"]]);
});

test("a file's declarations, and those of one that is not there, are asked of TypeScript's own service", t => {
  assert.deepEqual(answers(t, `
    const service = given.createLanguageService(host());
    const { outputFiles } = service.getEmitOutput(file('a.ts'), true);
    let missing;
    try { service.getEmitOutput(file('missing.ts')); } catch (error) { missing = error.message; }
    return [outputFiles[1].text, missing];
  `), ["A AS WRITTEN", "no such file"]);
});

test("a TypeScript before 5.6, which checks what it prints, has checked the author's file by then", t => {
  const printed = `print copy of wrong /src/wrong.ts resolved ${PARSED} bound for 9 false false transformers`;
  const before = printed.replace(PARSED, "9 true 3");
  const program = `
    given.createLanguageService(host()).getEmitOutput(file('wrong.ts')).outputFiles;
    return ts.asked;
  `;
  const checked = "check wrong as written\nan error in it";
  assert.deepEqual(answers(t, program), [printed]);
  assert.deepEqual(answers(t, program, { env: { OLDER: "1" } }), [checked, before]);
  assert.deepEqual(answers(t, program, { env: { OLDER: "1", SUPERCOV_STRONG: "1" } }), [before]);
  // So has any that is told to print no file with an error in it.
  const told = program.replace("host()", "host({ getCompilationSettings: () => ({ target: 9, noEmitOnError: true }) })");
  assert.deepEqual(answers(t, told), [checked, printed]);
  assert.deepEqual(answers(t, told, { env: { SUPERCOV_STRONG: "1" } }), [printed]);
});

test("what the measured run checked is not checked again for each mutant", t => {
  for (const env of [{ SUPERCOV_STRONG: "1" }, { SUPERCOV_STRONG_JOB: "job.json" }])
    assert.deepEqual(answers(t, `
      const service = given.createLanguageService(host());
      return [service.getSemanticDiagnostics(file('wrong.ts')), service.getSemanticDiagnostics(file('plain.ts')), ts.asked];
    `, { env }), [[], [], ["check plain"]]);
});

test("ts-node without a service reads and prints them the same", t => {
  assert.deepEqual(answers(t, `
    const options = { target: 9 };
    const read = [];
    const system = { readFile: (name) => { read.push(name); return existsSync(name) ? readFileSync(name, 'utf8') : undefined; } };
    const host = given.createIncrementalCompilerHost(options, system);
    const compiled = [given.createIncrementalProgram({ options, host }), given.createEmitAndSemanticDiagnosticsBuilderProgram([], options, host)].map((builder) => {
      const written = [];
      const write = (name, text, mark) => written.push([name, text, mark]);
      const said = builder.emit(builder.getSourceFile(file('a.ts')), write, undefined, undefined, 'transformers');
      builder.emit(builder.getSourceFile(file('plain.ts')), write);
      builder.emit(builder.getSourceFile(file('a.ts')), write, undefined, true);
      return [written.filter(([name]) => name.endsWith('.js')), said.emitSkipped, builder.getSourceFile(file('missing.ts'))];
    });
    const everything = given.createIncrementalProgram({ options, host: { readFile: ts.sys.readFile } });
    let whole;
    try { given.createIncrementalProgram({ options, host }).emit(); } catch (error) { whole = error.constructor.name; }
    return { compiled, builders: ts.asked.filter((line) => line === 'by the builder').length, own: everything.emit.length, whole, read: read.length > 0, packages: host.getModuleResolutionCache() };
  `), {
    compiled: Array(2).fill([[["/src/a.ts.js", "COPY OF A", true], ["/src/plain.ts.js", "PLAIN", true], ["/src/a.ts.js", "A AS WRITTEN", true]], false, null]),
    builders: 5, own: 0, whole: "TypeError", read: true,
    packages: { cwd: "/project", name: "/A", options: { target: 9 } },
  });
  // A TypeScript without one makes none.
  assert.equal(answers(t, "return given.createIncrementalCompilerHost(undefined).readFile(file('a.ts'));".replace("undefined", "{ traceResolution: true }")), "a as written");
});

test("a file made again since a program read it is what it says now", t => {
  assert.deepEqual(answers(t, `
    const system = given.createIncrementalCompilerHost({}, ts.sys);
    const printed = () => given.createLanguageService(host()).getEmitOutput(file('a.ts')).outputFiles[1].text;
    const before = [printed(), system.readFile(file('a.ts'))];
    require('node:fs').writeFileSync(file('a.ts'), 'made again');
    return [before, [printed(), system.readFile(file('a.ts'))]];
  `), [["COPY OF A", "a as written"], ["MADE AGAIN", "made again"]]);
});

test("what package.json files say is kept from one program to the next, except where lookups are traced", t => {
  assert.deepEqual(answers(t, `
    const packages = (more) => given.createLanguageService(host(more)).packages;
    return [
      packages(), packages({ useCaseSensitiveFileNames: () => true }).name,
      packages({ getModuleResolutionCache: () => 'its own' }), packages({ getCompilationSettings: () => ({ traceResolution: true }) }) ?? 'none',
    ];
  `), [{ cwd: "/project", name: "/a", options: { target: 9 } }, "/A", "its own", "none"]);
});

test("where a package of types is, is asked once of each directory", t => {
  const { said, asked } = answers(t, `
    const options = { target: 9 };
    // ts-node changes what it gets.
    const types = (name, file, ...rest) => {
      const { resolvedTypeReferenceDirective: found } = given.resolveTypeReferenceDirective(name, file, ...rest.length ? rest : [options, 'host']);
      if (found) found.changed = (found.changed ?? 0) + 1;
      return found;
    };
    const inferred = '/project/src/__inferred type names__.ts';
    const said = [
      types('mocha', '/project/src/a.ts'), types('mocha', '/project/src/b.ts'), types('absent', '/project/src/a.ts'), types('absent', '/project/src/b.ts'),
      types('mocha', '/project/test/a.ts'), types('mocha', '/project/src/a.ts', options, 'host', undefined, undefined, 99),
      types('mocha', inferred), types('mocha', inferred),
      types('mocha', '/project/src/a.ts', options, 'host', 'redirected'), types('mocha', '/project/src/a.ts', options, 'host', 'redirected'),
      types('mocha', '/project/src/a.ts', options, 'host', undefined, 'cache'), types('mocha', '/project/src/a.ts', options, 'host', undefined, 'cache'),
      types('mocha', '/project/src/a.ts', { typeRoots: ['/own'] }, 'host'),
      types('mocha', '/project/src/a.ts', { traceResolution: true }, 'host'), types('mocha', '/project/src/a.ts', { traceResolution: true }, 'host'),
    ];
    return { said, asked: ts.asked };
  `);
  const mocha = { resolvedFileName: "mocha", changed: 1 };
  assert.deepEqual(said, [mocha, mocha, null, null, ...Array(11).fill(mocha)]);
  assert.deepEqual(asked, [
    "mocha /project/src/a.ts",
    "absent /project/src/a.ts",
    "mocha /project/test/a.ts",
    "mocha /project/src/a.ts 99",
    "mocha /project/src/__inferred type names__.ts",
    // Asked another way, it is not kept.
    "mocha /project/src/a.ts redirected", "mocha /project/src/a.ts redirected",
    "mocha /project/src/a.ts", "mocha /project/src/a.ts",
    "mocha /project/src/a.ts /own",
    "mocha /project/src/a.ts", "mocha /project/src/a.ts",
  ]);
});

// `tsc` is a file that exports nothing and runs on its last line. This one is
// given its options as they are, writes what it is asked for as lines, and says
// of a file what the author's or the copy's text of it is. Before TypeScript
// 5.0 all of its code is on one object, `ts`.
const COMMAND = `
const { mkdirSync, readFileSync, statSync, utimesSync, writeFileSync } = require('node:fs');
const said = [];
const file = (name) => process.cwd().replaceAll('\\\\', '/') + '/src/' + name;
@var sys = {
  args: process.argv.slice(2),
  readFile(name) { try { return readFileSync(name, 'utf8'); } catch {} },
  writeFile(name, text) { mkdirSync(require('node:path').dirname(name), { recursive: true }); writeFileSync(name, text); },
  setModifiedTime: (name, time) => utimesSync(name, time, time),
};
@function createSourceFile(fileName, text) { return { fileName, text }; }
@function bindSourceFile(source) { source.bound = true; }
@function getTsBuildInfoEmitOutputFilePath(options) { return options.incremental ? options.tsBuildInfoFile ?? process.cwd().replaceAll('\\\\', '/') + '/packages/tsconfig.tsbuildinfo' : undefined; }
@function getParsedCommandLineOfConfigFile(name) { return name ? { options: JSON.parse(name) } : undefined; }
@function createProgram(...given) {
  const { options, host } = given.length > 1 ? { options: given[1], host: given[2] } : given[0];
  const sources = ['a.ts', 'plain.ts'].map((name) => ({ fileName: file(name), path: name, text: @sys.readFile(file(name)) }));
  const { declaration, composite } = options;
  return {
    getCompilerOptions: () => options,
    getSourceFile: (name) => sources.find((source) => source.fileName === name),
    getSemanticDiagnostics: () => [],
    emit(source, write = host.writeFile, token, only, transformers) {
      if (source) {
        if (!source.bound || source.path !== 'a.ts' || options.declaration || options.composite || transformers !== 'transformers') throw new Error('not as the copy is printed');
        write(source.fileName + '.js', source.text.toUpperCase(), 'mark');
        write(source.fileName + '.js.map', 'map of ' + source.text, 'mark');
        return {};
      }
      for (const written of sources) {
        // Named as it was transformed.
        const from = [{ fileName: written.fileName }];
        write(written.fileName + '.js', written.text.toUpperCase(), 'mark', 'onError', from, 'more');
        write(written.fileName + '.js.map', 'map of ' + written.text, 'mark', 'onError', from, 'more');
        if (declaration) write(written.fileName + '.d.ts', 'types of ' + written.text, 'mark', 'onError', from, 'more');
      }
      const notes = @getTsBuildInfoEmitOutputFilePath(options);
      if (notes) {
        write(notes, 'notes after ' + @sys.readFile(notes), 'mark');
        @sys.writeFile(notes, 'notes');
      }
      return 'emitted';
    },
  };
}
@function executeCommandLine(system, callback, [form, config]) {
  const parsed = @getParsedCommandLineOfConfigFile(config);
  const options = parsed?.options ?? {};
  const host = { writeFile: (name, text, ...rest) => said.push([name, text, ...rest.filter(Boolean).map((value) => typeof value === 'object' ? 'sources' : value)].join(' ')) };
  const program = form === 'object' ? @createProgram({ rootNames: [], options, host }) : @createProgram([], options, host);
  // A check writes its notes, and one that has nothing to do touches them.
  const notes = options.noEmit && @getTsBuildInfoEmitOutputFilePath(options);
  if (notes) {
    const times = [() => @sys.writeFile(notes, 'notes'), () => @sys.setModifiedTime(notes, new Date(5000))];
    said.push('notes of ' + times.map((write) => (write(), statSync(notes).mtimeMs === 5000 ? 'then' : statSync(notes).mtimeMs)));
  }
  const emitted = options.noEmit ? program.getSourceFile(file('a.ts')).text : program.emit(undefined, undefined, undefined, undefined, 'transformers');
  console.log(JSON.stringify({ said, emitted, options }).replaceAll(process.cwd().replaceAll('\\\\', '/'), ''));
}
@executeCommandLine(@sys, @noop, @sys.args);
`;
const LATEST = `"use strict";${COMMAND.replaceAll("@function", "function").replace("@var", "var").replace("@noop", "() => {}").replaceAll("@", "")}`;
const EARLIER = `"use strict";var ts = {};${COMMAND.replace(/^@(?:function|var) (\w+)( =)?/gmu, (_, name, assigned) => assigned ? `ts.${name} =` : `ts.${name} = function ${name}`).replaceAll("@", "ts.")}`;

function commands(t, { text = LATEST, file = "tsc.js", env = {}, kept = true, at = "app", parts = false } = {}) {
  const root = realpathSync(mkdtempSync(resolve(tmpdir(), "supercov-tsc-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const copy = resolve(root, ".supercov/workspaces/workspace-2", at);
  const write = (name, contents) => {
    mkdirSync(dirname(resolve(copy, name)), { recursive: true });
    writeFileSync(resolve(copy, name), contents);
  };
  cpSync(resolve(import.meta.dirname, "../../runtime/javascript"), resolve(copy, ".supercov/node_modules"), { recursive: true });
  write(`node_modules/typescript/lib/${file}`, text);
  write("src/a.ts", "copy of a");
  write(".supercov/node_modules/.authored/src/a.ts", "a");
  write("src/plain.ts", "plain");
  write(".supercov/node_modules/authored-sources.json", JSON.stringify(["src/a.ts"]));
  write(".supercov/node_modules/authored-sizes.json", JSON.stringify([9, "copy of a".length]));
  const runtime = (name) => resolve(copy, ".supercov/node_modules", name);
  const tsc = (options, form = "array") => {
    const result = spawnSync(process.execPath, [
      "--require", runtime("v8CoverageHook.cjs"), `--import=${pathToFileURL(runtime("register.mjs")).href}`,
      resolve(copy, "node_modules/typescript/lib", file), form, options === undefined ? "" : JSON.stringify(options),
    ], {
      cwd: copy, encoding: "utf8", timeout: 15000,
      env: { ...process.env, SUPERCOV_PROJECT_ROOT: copy, SUPERCOV_SOURCE_PROJECT_ROOT: kept ? root : resolve(root, "elsewhere"), ...env },
    });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    const answer = JSON.parse(result.stdout);
    const notes = answer.options.tsBuildInfoFile?.replace(root.replaceAll("\\", "/"), "<project>");
    return { ...answer, said: answer.said.map((line) => line.replace(root.replaceAll("\\", "/"), "<project>")), notes };
  };
  return parts ? { copy, tsc } : tsc;
}

test("tsc checks files as written, and writes the code of the copies", t => {
  const code = [
    "/src/a.ts.js COPY OF A mark onError sources more",
    "/src/a.ts.js.map map of copy of a mark onError sources more",
  ];
  const declared = "/src/a.ts.d.ts types of a mark onError sources more";
  const plain = [
    "/src/plain.ts.js PLAIN mark onError sources more",
    "/src/plain.ts.js.map map of plain mark onError sources more",
    "/src/plain.ts.d.ts types of plain mark onError sources more",
  ];
  for (const [text, file] of [[LATEST, "tsc.js"], [LATEST, "_tsc.js"], [EARLIER, "tsc.js"]]) {
    const tsc = commands(t, { text, file });
    for (const form of ["array", "object"]) {
      const { said, emitted, options } = tsc({ declaration: true, composite: true }, form);
      assert.deepEqual(said, [...code, declared, ...plain]);
      assert.equal(emitted, "emitted");
      assert.deepEqual(options, { declaration: true, composite: true });
    }
    assert.deepEqual(tsc(undefined).said, [...code, ...plain.slice(0, 2)]);
    assert.equal(tsc({ noEmit: true }).emitted, "a");
    // One output for all files is what the copies make.
    for (const options of [{ outFile: "all.js" }, { out: "all.js" }])
      assert.deepEqual(tsc({ ...options, declaration: true }).said, [...code, declared.replace("of a", "of copy of a"), ...plain]);
    assert.equal(tsc({ outFile: "all.js", noEmit: true }).emitted, "a");
  }
});

test("tsc compiles a source the command made just before as it is", t => {
  const { copy, tsc } = commands(t, { parts: true });
  writeFileSync(resolve(copy, "src/a.ts"), "made again");
  assert.deepEqual(tsc({ declaration: true }).said.slice(0, 3), [
    "/src/a.ts.js MADE AGAIN mark onError sources more",
    "/src/a.ts.js.map map of made again mark onError sources more",
    "/src/a.ts.d.ts types of made again mark onError sources more",
  ]);
  assert.equal(tsc({ noEmit: true }).emitted, "made again");
});

test("a tsc that is none of these runs as it is", t => {
  const nothing = { said: ["/src/a.ts.js COPY OF A mark onError sources more", "/src/a.ts.js.map map of copy of a mark onError sources more", "/src/plain.ts.js PLAIN mark onError sources more", "/src/plain.ts.js.map map of plain mark onError sources more"], emitted: "emitted", options: {}, notes: undefined };
  // Its functions have other names, and it starts another way.
  assert.deepEqual(commands(t, { text: LATEST.replaceAll("bindSourceFile", "bindFile") })({}), nothing);
  assert.deepEqual(commands(t, { text: LATEST.replaceAll("executeCommandLine", "run") })({}), nothing);
});

test("a build goes by the notes of the builds before it in the copy, until the command removes them", t => {
  const { copy, tsc } = commands(t, { parts: true });
  const notes = resolve(copy, "packages/tsconfig.tsbuildinfo");
  const place = (path, text) => {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
  };
  // What it went by, and where it wrote.
  const build = (options) => tsc({ incremental: true, ...options }).said.at(-1);
  // The project's own say what the project has.
  place(notes, "the project's");
  assert.equal(build(), "/packages/tsconfig.tsbuildinfo notes after undefined mark");
  for (const _ of ["again", "and again"])
    assert.equal(build(), "/packages/tsconfig.tsbuildinfo notes after notes mark");
  // Touched, as a build that has nothing to do does, they are the same.
  utimesSync(notes, 4e9, 4e9);
  assert.equal(build(), "/packages/tsconfig.tsbuildinfo notes after notes mark");
  assert.ok(existsSync(resolve(copy, ".supercov/typescript/packages/tsconfig.tsbuildinfo")));
  assert.equal(tsc({ incremental: true }).notes, undefined);
  // Removed, or others in their place.
  rmSync(notes);
  assert.equal(build(), "/packages/tsconfig.tsbuildinfo notes after undefined mark");
  renameSync(notes, `${notes}.moved`);
  place(notes, "another's");
  assert.equal(build(), "/packages/tsconfig.tsbuildinfo notes after undefined mark");
  // Where nothing is yet, and nothing is asked for.
  assert.equal(build({ tsBuildInfoFile: resolve(copy, "made/for/notes").replaceAll("\\", "/") }), "/made/for/notes notes after undefined mark");
  assert.equal(tsc({}).notes, undefined);
  // Out of the copy, by another name or through a link: nothing is written
  // there, and what is there now is not read, whoever wrote it.
  mkdirSync(resolve(copy, "../../../../node_modules/.tmp"), { recursive: true });
  symlinkSync(resolve(copy, "../../../../node_modules/.tmp"), resolve(copy, "node_modules/.tmp"), "junction");
  const linked = `${copy.replaceAll("\\", "/")}/node_modules/.tmp/app.tsbuildinfo`;
  for (const [asked, given] of [["/elsewhere/kept", "outside/elsewhere/kept"], [linked, "node_modules/.tmp/app.tsbuildinfo"]])
    for (const _ of ["once", "again"])
      assert.equal(build({ tsBuildInfoFile: asked }), `/.supercov/typescript/${given} notes after undefined mark`);
  assert.deepEqual(readdirSync(resolve(copy, "node_modules/.tmp")), []);
  // A mutation pass checks nothing: it builds.
  assert.equal(commands(t, { env: { SUPERCOV_STRONG: "1" } })({ incremental: true, noEmit: true }).notes, undefined);
});

test("the notes kept of a check are as old as its run", t => {
  const env = { SUPERCOV_STARTED_AT: "1000000000000" };
  const check = { incremental: true, noEmit: true };
  // A build looks again at what is newer than its notes. What someone writes
  // while a run goes is older than the end of it, and not in its copy.
  assert.deepEqual(commands(t, { env })(check).said, ["notes of 1000000000000,1000000000000"]);
  // Others have the time they are given.
  assert.match(commands(t, { env, kept: false })(check).said[0], /^notes of \d+(?:\.\d+)?,then$/u);
});

test("tsc's notes on a check are kept for the next run's", t => {
  // Named by the way to it from the copy, which is another for each copy.
  assert.equal(commands(t)({ incremental: true, noEmit: true }).notes, "<project>/.supercov/cache/typescript/workspace-2/packages/tsconfig.tsbuildinfo");
  assert.equal(commands(t, { at: "repo/packages/app" })({ incremental: true, noEmit: true }).notes, "<project>/.supercov/cache/typescript/workspace-2/packages/tsconfig.tsbuildinfo");
  assert.equal(commands(t)({ incremental: true, noEmit: true, tsBuildInfoFile: "/elsewhere/kept" }).notes, "<project>/.supercov/cache/typescript/workspace-2/outside/elsewhere/kept");
  assert.equal(commands(t)({ noEmit: true }).notes, undefined);
  // A container may have the copy alone.
  assert.equal(commands(t, { kept: false })({ incremental: true, noEmit: true }).notes, undefined);
  // Before TypeScript 3.6 the function that names them has another name.
  assert.equal(commands(t, { text: EARLIER.replaceAll("getTsBuildInfoEmitOutputFilePath", "getOutputPathForBuildInfo") })({ incremental: true, tsBuildInfoFile: "own" }).notes, "own");
});
