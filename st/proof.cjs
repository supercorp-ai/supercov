// proof.cjs <project> <node|host|jest> <plain|hooked> <frameworks.cjs> <options as JSON> <file list> <out>
// What ts-node or ts-jest makes of each file of a project: its code and every diagnostic, one line a file.
const { readFileSync, writeFileSync } = require('node:fs');
const { dirname, join, resolve } = require('node:path');
const { createHash } = require('node:crypto');
const [project, tool, how, frameworks, options, list, out] = process.argv.slice(2);
process.chdir(project);
const compilerOptions = JSON.parse(options);
const inProject = (name) => require.resolve(name, { paths: [project] });
const loaded = (file) => {
  const exports = require(file);
  if (how === 'hooked') require(frameworks).loaded(exports, file);
  return exports;
};
let compile;
if (tool === 'jest') {
  const at = dirname(inProject('ts-jest/package.json'));
  loaded(join(at, 'dist/legacy/compiler/ts-compiler.js'));
  const transformer = require(join(at, 'dist/index.js')).default.createTransformer({ tsconfig: { ...require(inProject('typescript')).readConfigFile('tsconfig.json', (f) => readFileSync(f, 'utf8')).config.compilerOptions, ...compilerOptions } });
  const config = { cwd: project, rootDir: project, testMatch: ['**/*.spec.ts'], testRegex: [], extensionsToTreatAsEsm: [], moduleFileExtensions: ['js', 'ts', 'json', 'd.ts'], globals: {}, transform: [], transformIgnorePatterns: [] };
  const cacheFS = new Map();
  compile = (text, file) => transformer.process(text, file, { cacheFS, config, configString: '{}', instrument: false, supportsStaticESM: false, supportsDynamicImport: false, transformerConfig: {} }).code;
} else {
  const at = dirname(inProject('ts-node/package.json'));
  loaded(join(at, 'dist/resolver-functions.js'));
  const service = require(join(at, 'dist/index.js')).create({ cwd: project, pretty: false, compilerHost: tool === 'host', compilerOptions });
  compile = (text, file) => service.compile(text, file);
}
const started = process.hrtime.bigint();
const lines = [];
for (const name of readFileSync(list, 'utf8').split('\n').filter(Boolean)) {
  const file = resolve(project, name);
  let code = '', error = '';
  try { code = compile(readFileSync(file, 'utf8'), file); } catch (thrown) { error = `${thrown.name}: ${thrown.message}`; }
  lines.push(JSON.stringify({ name, code: createHash('sha256').update(code).digest('hex').slice(0, 16), length: code.length, error }));
}
writeFileSync(out, `${lines.join('\n')}\n`);
console.log(tool, how, options, lines.length, 'files', lines.filter((line) => !line.endsWith('"error":""}')).length, 'with errors', (Number(process.hrtime.bigint() - started) / 1e9).toFixed(1), 's');
