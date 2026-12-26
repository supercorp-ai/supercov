// one.cjs <package> <node|host|jest> <options as JSON> <file list> <out>
// What ts-node or ts-jest makes of each file of the project it runs in: its code, and what it says of the file's types. One line a file.
const { copyFileSync, existsSync, readFileSync, writeFileSync } = require('node:fs');
const { dirname, join, resolve } = require('node:path');
const { createHash } = require('node:crypto');
const [name, tool, options, list, out] = process.argv.slice(2);
const project = process.cwd();
const compilerOptions = JSON.parse(options);
const inProject = (request) => require.resolve(request, { paths: [project] });
const at = dirname(inProject(`${name}/package.json`));
let compile;
if (tool === 'jest') {
  const { config } = require(inProject('typescript')).readConfigFile('tsconfig.json', (file) => readFileSync(file, 'utf8'));
  const transformer = require(join(at, 'dist/index.js')).default.createTransformer({ tsconfig: { ...config.compilerOptions, ...compilerOptions }, diagnostics: { warnOnly: true, pretty: false } });
  const jest = { cwd: project, rootDir: project, testMatch: ['**/*.spec.ts'], testRegex: [], extensionsToTreatAsEsm: [], moduleFileExtensions: ['js', 'ts', 'json', 'd.ts'], globals: {}, transform: [], transformIgnorePatterns: [] };
  const cacheFS = new Map();
  compile = (text, file) => transformer.process(text, file, { cacheFS, config: jest, configString: '{}', instrument: false, supportsStaticESM: false, supportsDynamicImport: false, transformerConfig: {} }).code;
} else {
  const service = require(join(at, 'dist/index.js')).create({ cwd: project, pretty: false, logError: true, compilerHost: tool === 'host', compilerOptions });
  compile = (text, file) => service.compile(text, file);
}
const { write } = process.stderr;
const plain = (text) => text.replaceAll('\\\\', '/').split(project).join('<project>').replace(/\u001b\[[0-9;]*m/g, '');
const started = process.hrtime.bigint();
const lines = [];
for (const file of readFileSync(list, 'utf8').split('\n').filter(Boolean)) {
  let code = '', said = '', thrown = '';
  process.stderr.write = (text) => { said += text; return true; };
  try { code = compile(readFileSync(resolve(project, file), 'utf8'), resolve(project, file)); } catch (error) { thrown = plain(`${error.name}: ${error.message}`); }
  process.stderr.write = write;
  const errors = [...new Set(plain(said).split('\n').filter((line) => /TS\d+/.test(line)).map((line) => line.replace(/^.*?(?=\S+\(\d+,\d+\): error|\S+:\d+:\d+ - error)/, '')))];
  lines.push(JSON.stringify({ name: file, code: createHash('sha256').update(plain(code)).digest('hex').slice(0, 16), length: plain(code).length, errors, thrown }));
}
writeFileSync(out, `${lines.join('\n')}\n`);
if (existsSync('.supercov/node_modules/authored-sources.json')) copyFileSync('.supercov/node_modules/authored-sources.json', `${out}.copies`);
const of = lines.map((line) => JSON.parse(line));
console.log(name, tool, options, of.length, 'files,', of.filter((line) => line.errors.length).length, 'with type errors,', of.filter((line) => line.thrown).length, 'that threw,', (Number(process.hrtime.bigint() - started) / 1e9).toFixed(1), 's');
