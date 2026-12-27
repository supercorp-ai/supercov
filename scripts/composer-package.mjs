#!/usr/bin/env node
// Gate for the Composer package (composer.json, packaging/composer): what
// Packagist hands out is installed by Composer, and `vendor/bin/supercov`
// finds, keeps and runs the binary of its version. The server that stands in
// for GitHub has a release without archives too, and one with.
//
//   node scripts/composer-package.mjs
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { launcherGate, must, repository, run, windows } from './launcher-gate.mjs';

const php = process.env.SUPERCOV_PHP ?? 'php';

await launcherGate('composer', async ({ temporary, origin, version, answer, user, fetches, runs, fails }) => {
  /** A project that Composer installs the package in, as `version`. */
  function installed(directory, version) {
    const project = resolve(temporary, directory);
    mkdirSync(project);
    const archive = resolve(temporary, 'package.zip');
    if (!existsSync(archive)) must('git', ['archive', '--format=zip', `--output=${archive}`, 'HEAD'], repository);
    const manifest = JSON.parse(readFileSync(resolve(repository, 'composer.json'), 'utf8'));
    const dist = { type: 'zip', url: archive.replaceAll('\\', '/') };
    writeFileSync(resolve(project, 'composer.json'), JSON.stringify({
      repositories: [{ type: 'package', package: { ...manifest, version, dist } }, { 'packagist.org': false }],
      'require-dev': { [manifest.name]: version },
      'minimum-stability': 'dev',
    }));
    const words = ['composer', 'update', '--no-interaction', '--no-progress'];
    // On Windows it is a batch file, which only a command interpreter starts.
    const [command, ...args] = windows ? [process.env.ComSpec ?? 'cmd.exe', '/d', '/s', '/c', ...words] : words;
    must(command, args, project);
    return project;
  }

  /** The launcher as `vendor/bin/supercov` has it, with the server for GitHub. */
  const launcher = (project) => (args, environment) => {
    const script = resolve(temporary, 'launch.php');
    writeFileSync(script, `<?php
require $argv[1] . '/supercorp-ai/supercov/packaging/composer/Launcher.php';
$launcher = new Supercov\\Launcher($argv[1], $argv[2] . '/api', $argv[2] . '/downloads', [0.01, 0.02]);
exit($launcher->run(array_slice($argv, 3)));
`);
    return run(php, [script, resolve(project, 'vendor'), origin, ...args], project, environment);
  };

  const project = installed('released', '9.9.9');
  const within = resolve(project, 'vendor/supercorp-ai/supercov');
  assert.ok(existsSync(resolve(within, 'LICENSE')));
  for (const left of ['tests', 'benchmarks']) assert.ok(!existsSync(resolve(within, left)), `${left} is in the archive`);

  const launched = launcher(project);
  const { environment, first } = await fetches(launched);
  await runs((args, environment) => run(php, ['vendor/bin/supercov', ...args], project, environment), environment, 'vendor/bin/supercov');

  // A release that is tagged and has no archives yet.
  const [, archive] = /(supercov-cli-\S+-)9\.9\.9\.tgz/u.exec(first.stderr);
  const releases = [
    { tag_name: 'v9.9.9', assets: [] },
    { tag_name: 'v9.9.8', assets: [{ name: `${archive}9.9.8.tgz` }] },
  ];
  answer((path) => (path.startsWith('/api/releases?') ? releases : path.includes('/v9.9.9/') ? 404 : undefined));
  const earlier = await launched(['--version'], user());
  assert.deepEqual([earlier.status, earlier.stdout], [0, version], earlier.stderr);
  assert.match(earlier.stderr, /9\.9\.9 is tagged but not published yet; using 9\.9\.8/u);

  await fails(launched, [
    [(path) => (path.startsWith('/api/') ? [] : 404), /^supercov: no release has an archive for \S+$/u],
    [(path) => (path.startsWith('/api/') ? 403 : 404), /asked for the latest release and answered 403$/u],
  ]);

  // A branch has no release of its own: the latest one runs.
  const branch = installed('branch', 'dev-main');
  answer((path) => (path === '/api/releases/latest' ? { tag_name: 'v9.9.7' } : undefined));
  const latest = await launcher(branch)(['--version'], user());
  assert.deepEqual([latest.status, latest.stdout], [0, version], latest.stderr);
  assert.match(latest.stderr, /fetching supercov-cli-\S+-9\.9\.7\.tgz/u);

  console.log('[composer-package] Composer installs the package, and vendor/bin/supercov runs the binary of its version');
});
