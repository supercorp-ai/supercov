import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import test from "node:test";

// The repository's own TypeScript has no compiler API, so this is one that says
// what it was asked: a file's errors are its lines with "error" in them, and its
// code is its text in capitals. A program prints a file only if it is bound, and
// whatever it is given, as the real one does. Its exports cannot be assigned to,
// as the real one's cannot. The scripts mocha-failure-output.mjs and
// jest-transformers-integration.mjs run ts-node and ts-jest themselves.
const TYPESCRIPT = `
const { readFileSync } = require('node:fs');
const asked = [];
const snapshot = (text) => ({ getText: (from, to) => text.slice(from, to), getLength: () => text.length });
const fileOf = (fileName, text, version) => ({ fileName, text, version, path: '', imports: undefined });
const programOf = (options, read) => {
  const files = new Map();
  const getSourceFile = (name) => {
    if (!files.has(name) && read(name) !== undefined)
      files.set(name, { ...fileOf(name, read(name), '1'), path: name.toLowerCase(), imports: ['resolved'] });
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
  updateLanguageServiceSourceFile: (file, text, version, change) => change === undefined && fileOf(file.fileName, text.getText(0, text.getLength()), version),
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
      "print copy of a /src/a.ts resolved 1 copy bound for 9 false false transformers",
      "print plain /src/plain.ts resolved 1    transformers",
      "check plain",
      "check ",
      "print copy of empty /src/empty.ts resolved 1 copy bound for 9 false false transformers",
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
  const printed = "print copy of wrong /src/wrong.ts resolved 1 copy bound for 9 false false transformers";
  const program = `
    given.createLanguageService(host()).getEmitOutput(file('wrong.ts')).outputFiles;
    return ts.asked;
  `;
  const checked = "check wrong as written\nan error in it";
  assert.deepEqual(answers(t, program), [printed]);
  assert.deepEqual(answers(t, program, { env: { OLDER: "1" } }), [checked, printed]);
  assert.deepEqual(answers(t, program, { env: { OLDER: "1", SUPERCOV_STRONG: "1" } }), [printed]);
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
