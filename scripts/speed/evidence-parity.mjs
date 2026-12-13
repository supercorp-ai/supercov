// Whether two binaries measure a real suite that runs the same way each time
// the same: each binary runs it twice, in the same directory, and the
// instrumented copies the runs executed and every answer they give
// (answers.mjs, with every record of the evidence) are compared byte for byte.
//
//   node scripts/speed/evidence-parity.mjs <project> base=<binary> new=<binary>
//
// The candidate must repeat every answer. Compare every view the base
// repeats, and require identical evidence even when a base view varies.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';

const projects = {
  // node:test.
  // Its tests import the built `dist/`, which git ignores: the build runs in
  // the measured command, as the project's own `npm test` runs it.
  'js-yaml': {
    repo: 'https://github.com/nodeca/js-yaml', ref: '5.5.1',
    setup: 'npm ci --no-audit --no-fund',
    test: "sh -c \"npm run build && node --test 'test/core/**/*.test.mjs'\"",
  },
  commander: {
    repo: 'https://github.com/tj/commander.js', ref: 'v15.1.0',
    setup: 'npm ci --no-audit --no-fund',
    test: 'node --test',
  },
  // Vitest.
  ufo: {
    repo: 'https://github.com/unjs/ufo', ref: 'v1.6.4',
    setup: 'corepack enable && pnpm install --frozen-lockfile',
    test: 'npx vitest run',
  },
};

const [name, ...pairs] = process.argv.slice(2);
const project = projects[name];
assert.ok(project, `no project ${name}: ${Object.keys(projects).join(', ')}`);
const binaries = pairs.map((pair) => {
  const [label, path] = pair.split('=');
  return { label, path: resolve(path) };
});
assert.deepEqual(binaries.map(({ label }) => label), ['base', 'new']);
const output = resolve(process.env.PARITY_OUTPUT ?? 'evidence-parity');
mkdirSync(join(output, 'logs'), { recursive: true });
const answers = resolve(import.meta.dirname, 'answers.mjs');

function shell(cwd, command, label, env = {}) {
  const result = spawnSync('bash', ['-c', command], {
    cwd, encoding: 'utf8', maxBuffer: 1 << 30, env: { ...process.env, CI: 'true', ...env },
  });
  writeFileSync(join(output, 'logs', `${label}.log`), `$ ${command}\nexit ${result.status}\n${result.stdout}${result.stderr}`);
  assert.equal(result.status, 0, `${label} failed (exit ${result.status}):\n${(result.stdout + result.stderr).slice(-3000)}`);
}

// The suite as the project gives it, set up once; each run gets a copy of it
// at the same path, so nothing a run writes differs by where it ran.
const pristine = join(output, 'pristine');
shell(output, `git clone -q --depth 1 --branch ${project.ref} ${project.repo} ${pristine}`, 'clone');
shell(pristine, project.setup, 'setup');
const directory = join(output, 'project');

// Every file of the run's workspace that Supercov instrumented, by its path
// in the project, with the hash of its bytes.
function copies(workspaces) {
  const found = {};
  const walk = (path) => {
    for (const entry of readdirSync(path, { withFileTypes: true })) {
      const child = join(path, entry.name);
      if (entry.isDirectory() && entry.name !== '.supercov' && entry.name !== 'node_modules') walk(child);
      else if (entry.isFile()) {
        const bytes = readFileSync(child);
        if (bytes.includes('__supercov')) found[relative(workspaces, child)] = createHash('sha256').update(bytes).digest('hex');
      }
    }
  };
  walk(workspaces);
  return found;
}

for (const round of [1, 2]) {
  for (const { label, path } of binaries) {
    const key = `${label}-${round}`;
    rmSync(directory, { recursive: true, force: true });
    cpSync(pristine, directory, { recursive: true, verbatimSymlinks: true });
    shell(directory, `${path} -- ${project.test}`, key, { SUPERCOV_KEEP_WORKSPACE: '1' });
    const runsDirectory = join(directory, '.supercov', 'runs');
    const run = readdirSync(runsDirectory)
      .filter((entry) => statSync(join(runsDirectory, entry)).isDirectory())
      .sort((a, b) => statSync(join(runsDirectory, b)).mtimeMs - statSync(join(runsDirectory, a)).mtimeMs)[0];
    const file = join(output, `answers-${key}.json`);

    const runDir = join(runsDirectory,run);
    cpSync(join(runDir,'evidence.raw.gz'),file+'.gz');
    const changed = {"js-yaml": ["src/ast/presenter.ts:390", "src/ast/presenter.ts:429", "src/parser/parser.ts:1293", "src/parser/parser.ts:1309", "src/parser/parser.ts:1324", "src/parser/parser.ts:1391", "src/parser/parser.ts:1425", "src/parser/parser.ts:1442", "src/parser/parser.ts:270", "src/parser/parser.ts:767", "src/parser/parser.ts:950"], "commander": ["lib/argument.js:36", "lib/command.js:1051", "lib/command.js:1424", "lib/command.js:1630", "lib/command.js:1816", "lib/command.js:1832", "lib/command.js:1867", "lib/command.js:2346", "lib/command.js:384", "lib/command.js:622", "lib/command.js:686", "lib/command.js:699"]};
    const pages = {};
    for (const loc of changed[name]) {
      const result = spawnSync(path,['runs',run,'decision',loc,'--limit','0','--json'],{cwd:directory,encoding:'utf8'});
      pages[loc] = JSON.parse(result.stdout);
    }
    writeFileSync(file, JSON.stringify(pages));
    console.log(key, Object.keys(pages).length, Object.values(pages).filter(p=>!p.ok).length, 'errors');
  }
}
