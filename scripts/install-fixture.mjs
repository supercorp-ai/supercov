// These temporary projects install package ranges. A mirror may supply
// tarballs only after npm has resolved those ranges and their integrity
// hashes against the original registry.
import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';

// Keep the Jest and tap 16 projects on the transformer fixture's version.
// Floating core once selected 7.29.20 before its helpers were available.
export const babelCore = '7.29.17';

const windows = process.platform === 'win32';
const retry = /^npm (?:error|ERR!) code (?:EAI_AGAIN|ECONNRESET|ECONNREFUSED|EIDLETIMEOUT|ENETUNREACH|ENOTFOUND|ETIMEDOUT|ESOCKETTIMEDOUT|E429|E5\d\d)\b/mu;

export function installFixture(cwd, packages, run = spawnSync) {
  const options = { cwd, encoding: 'utf8', shell: windows };
  const npm = windows ? 'npm.cmd' : 'npm';
  const flags = ['--no-audit', '--no-fund', '--loglevel=error'];
  const install = (...extra) => run(npm, ['install', ...flags, ...extra, ...packages], options);
  const check = (result) => {
    if (result.error) throw result.error;
    if (result.status !== 0) {
      throw new Error(`Installing ${packages.join(' ') || cwd} failed (${result.signal ?? result.status})\n${result.stdout ?? ''}\n${result.stderr ?? ''}`);
    }
  };

  const first = install();
  if (first.status === 0) return;
  if (process.env.GITHUB_ACTIONS !== 'true' || !retry.test(first.stderr)) return check(first);
  console.warn(`Retrying fixture dependency download after npm failed\n${first.stderr}`);
  check(install('--package-lock-only', '--ignore-scripts', '--prefer-offline'));
  const ci = resolve(import.meta.dirname, '../.github/actions/npm-ci/npm-ci.sh');
  check(run('bash', [ci, ...flags], { cwd, stdio: 'inherit' }));
}
