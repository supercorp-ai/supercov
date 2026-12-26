// The PHP packages a gate's project asks for, installed with Composer.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';

/** Adds `packages` to the project's composer.json and installs what it asks for. */
export function composerInstall(root, packages, env = process.env) {
  const file = resolve(root, 'composer.json');
  const manifest = JSON.parse(readFileSync(file, 'utf8'));
  manifest['require-dev'] = packages;
  // Composer asks before it runs a plugin, as Pest's is, and refuses a
  // release with an advisory, as the last ones for an old PHP have.
  manifest.config = { 'allow-plugins': { 'pestphp/pest-plugin': true }, policy: { advisories: { block: false } } };
  writeFileSync(file, `${JSON.stringify(manifest, null, 2)}\n`);
  const words = ['composer', 'update', '--no-interaction', '--no-progress', '--quiet'];
  // On Windows it is a batch file, which only a command interpreter starts.
  const [command, ...args] = process.platform === 'win32' ? [process.env.ComSpec ?? 'cmd.exe', '/d', '/s', '/c', ...words] : words;
  const result = spawnSync(command, args, { cwd: root, encoding: 'utf8', env });
  assert.equal(result.status, 0, `composer update in ${root}: ${result.error ?? result.stdout + result.stderr}`);
}
