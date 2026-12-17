import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { resolve } from 'node:path';
const repository = resolve(import.meta.dirname, '..');
const cwd = resolve(repository, 'examples/react-verification');
const binary =
  process.env.SUPERCOV_BINARY ??
  resolve(
  repository,
  `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`,
);
function run(command, args, env = process.env) {
  const r = spawnSync(command, args, {
    cwd,
    env,
    encoding: 'utf8',
    timeout: 120000,
    maxBuffer: 10 * 1024 * 1024,
  });
  // A timeout also returns the output up to that point. Keep Vitest's
  // progress and the process tree that Supercov reported while waiting.
  if (r.error) {
    console.error(`[react-hydration] ${command} ${args.join(' ')}\n${r.stdout ?? ''}\n${r.stderr ?? ''}`);
    throw r.error;
  }
  assert.equal(r.status, 0, r.stdout + r.stderr);
  return r.stdout;
}
// Run on its own, from the end-to-end harness, nothing installed the
// example's packages first.
if (!existsSync(resolve(cwd, 'node_modules'))) run('npm', ['ci', '--no-audit', '--no-fund']);
const args = ['test', '--', '--config', 'vitest.hydration.config.ts'];
run('npm', args);
run(binary, ['--', 'npm', ...args], {
  ...process.env,
  // On a timeout, show the last Vite dependency scan and browser action.
  DEBUG: [process.env.DEBUG, 'vite:deps*,vitest:browser*,pw:api'].filter(Boolean).join(','),
  SUPERCOV_VERBOSE: '1',
  SUPERCOV_DIAGNOSTIC_INTERVAL_MS: '15000',
});
const summary = JSON.parse(run(binary, ['runs', 'latest', '--json'])).data;
assert.equal(summary.tests, 4);
assert.equal(summary.testOutcomes.passed, 4);
assert.equal(summary.testOutcomes.unknown, 0);
assert.equal(summary.measurement.complete, true);
console.log(
  '[react-hydration] matching DOM, first interaction and mismatch recovery pass in jsdom and Chromium',
);
