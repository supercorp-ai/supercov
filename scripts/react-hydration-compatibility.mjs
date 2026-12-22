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
// Vitest's browser page now and then connects and gets no further (five
// times on 2026-12-22, once in the plain run): it waits for good, or Vitest
// gives the session up after 60 s. Such a run is tried once more where
// nothing of Supercov's had run in the browser: its setup calls a command
// before the first test. A hang after that is Supercov's to answer for.
function stalledBeforeTests(r) {
  const output = `${r.stdout}${r.stderr}`;
  return (r.error?.code === 'ETIMEDOUT' || (r.status !== 0 && output.includes('Failed to connect to the browser session')))
    && !/Triggering command "__supercov/.test(output);
}
function run(command, args, env = process.env) {
  const attempt = () => spawnSync(command, args, {
    cwd,
    env,
    encoding: 'utf8',
    timeout: 120000,
    maxBuffer: 10 * 1024 * 1024,
  });
  let r = attempt();
  if (stalledBeforeTests(r)) {
    console.error(`[react-hydration] Vitest's browser ran no test; once more. ${command} ${args.join(' ')}\n${r.stdout ?? ''}\n${r.stderr ?? ''}`);
    r = attempt();
  }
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
// On a timeout, show the last Vite dependency scan and browser action, and
// the last step the page and its test frame took.
const traced = {
  ...process.env,
  DEBUG: [process.env.DEBUG, 'vite:deps*,vitest:browser*,pw:api'].filter(Boolean).join(','),
  VITEST_BROWSER_DEBUG: 'true',
};
run('npm', args, traced);
run(binary, ['--', 'npm', ...args], {
  ...traced,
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
