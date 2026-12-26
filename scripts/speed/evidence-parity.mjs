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
import { appendFileSync, cpSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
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
// in the project, with the hash of its bytes. What Supercov keeps there for
// the next run, instrumented texts among it, is no file of the project.
function copies(workspace) {
  const found = {};
  const walk = (path) => {
    for (const entry of readdirSync(path, { withFileTypes: true })) {
      if (entry.name.startsWith('.supercov')) continue;
      const child = join(path, entry.name);
      if (entry.isDirectory() && entry.name !== 'node_modules') walk(child);
      else if (entry.isFile()) {
        const bytes = readFileSync(child);
        if (bytes.includes('__supercov')) found[relative(workspace, child)] = createHash('sha256').update(bytes).digest('hex');
      }
    }
  };
  walk(workspace);
  return found;
}

// Hash one view at a time. Keeping four pretty-printed copies and their
// line arrays in memory took several times the space of the answers.
function views(file) {
  const values = JSON.parse(readFileSync(file, 'utf8'));
  return Object.fromEntries(Object.entries(values).map(([key, value]) =>
    [key, createHash('sha256').update(JSON.stringify(value)).digest('hex')]));
}

const runs = {};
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
    const answered = spawnSync('node', [answers, path, directory, run, file], { encoding: 'utf8', maxBuffer: 1 << 30 });
    assert.equal(answered.status, 0, `answers for ${key}: ${answered.stderr.slice(-2000)}`);
    // A fresh project runs in the first copy. Its siblings include Node
    // bytecode, which can contain the same marker as instrumented source.
    const workspace = join(directory, '.supercov', 'workspaces', 'workspace');
    runs[key] = { answers: views(file), copies: copies(workspace) };
  }
}
rmSync(directory, { recursive: true, force: true });

function differing(a, b) {
  return [...new Set([...Object.keys(a), ...Object.keys(b)])].filter(key => a[key] !== b[key]);
}
// Older releases have no file-to-journal links. Check the new links
// across both recordings and against the base whenever it recorded them.
// All journal records themselves must agree across all four runs.
const links = {};
for (const [key, run] of Object.entries(runs)) {
  const { nodeTestJournals, ...views } = run.answers;
  run.answers = views;
  links[key] = nodeTestJournals;
  console.log(`${key}: Node worker journals ${nodeTestJournals ?? 'unavailable'}`);
}
assert.equal(links['base-1'], links['base-2'], 'base worker journals differ');
assert.equal(links['new-1'], links['new-2'], 'candidate worker journals differ');
if (links['base-1']) assert.equal(links['base-1'], links['new-1'], 'worker journals changed');
if (name === 'commander') assert.ok(links['new-1'], 'expected isolated Commander workers');
const rows = [];
let failed = false;
const copied = Object.keys(runs['base-1'].copies).length;
const [base, next] = [runs['base-1'].copies, runs['new-1'].copies];
const changedCopies = [...new Set([...Object.keys(base), ...Object.keys(next)])].filter((file) => base[file] !== next[file]);
changedCopies.forEach((file) => console.log(`copy differs: ${file}`));
const copiesDiffer = changedCopies.length > 0;
if (copiesDiffer) failed = true;
assert.ok(copied > 0, 'no instrumented copy was kept');
for (const [a, b] of [['base-1', 'base-2'], ['new-1', 'new-2'], ['base-1', 'new-1'], ['base-2', 'new-2']]) {
  const changed = differing(runs[a].answers, runs[b].answers);
  rows.push(`| ${name} | ${a} | ${b} | ${changed.join(', ') || 'none'} |`);
}
const unstableBase = differing(runs['base-1'].answers, runs['base-2'].answers);
const unstableNew = differing(runs['new-1'].answers, runs['new-2'].answers);
const changed = differing(runs['base-1'].answers, runs['new-1'].answers)
  .filter(key => !unstableBase.includes(key));
if (unstableNew.length || changed.length || unstableBase.includes('evidence')) failed = true;
const summary = [
  `${name}: ${copied} instrumented copies, ${copiesDiffer ? 'which differ between the binaries' : 'equal byte for byte between the binaries'}.`,
  unstableNew.length ? `Candidate varies in ${unstableNew.join(', ')}.` : 'The candidate repeated every answer.',
  unstableBase.length ? `Base varies in ${unstableBase.join(', ')}.` : 'The base repeated every answer.',
  changed.length ? `Differences in stable views: ${changed.join(', ')}.` : 'All stable views match.',
  '',
  '| Project | Run | Against | Views that differ |',
  '|---|---|---|---|',
  ...rows,
  '',
].join('\n');
console.log(summary);
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${summary}\n`);
process.exit(failed ? 1 : 0);
