#!/usr/bin/env node
// Gate for the Composer package (composer.json, packaging/composer): what
// Packagist hands out is installed by Composer, and `vendor/bin/supercov`
// finds, keeps and runs the binary of its version. A server here stands in for
// GitHub: it fails now and then, has a release without archives, and one with.
//
//   node scripts/composer-package.mjs
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createReadStream, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, resolve } from 'node:path';

const repository = resolve(import.meta.dirname, '..');
const windows = process.platform === 'win32';
const name = `supercov${windows ? '.exe' : ''}`;
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/${name}`);
const php = process.env.SUPERCOV_PHP ?? 'php';
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-composer-'));

/** A process of its own, while this one answers what it asks for. */
function run(program, args, cwd, env = {}) {
  return new Promise((settle, fail) => {
    const child = spawn(program, args, { cwd, env: { ...process.env, NO_COLOR: '1', ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
    const said = { stdout: '', stderr: '' };
    for (const stream of ['stdout', 'stderr']) child[stream].setEncoding('utf8').on('data', (text) => (said[stream] += text));
    child.on('error', fail).on('close', (status) => settle({ status, ...said }));
  });
}

function must(program, args, cwd) {
  const result = spawnSync(program, args, { cwd, encoding: 'utf8' });
  assert.equal(result.status, 0, `${program} ${args.join(' ')}: ${result.error ?? result.stdout + result.stderr}`);
}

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

// A release's archive is the npm package of its platform.
mkdirSync(resolve(temporary, 'package/bin'), { recursive: true });
writeFileSync(resolve(temporary, 'package/package.json'), '{}');
cpSync(binary, resolve(temporary, 'package/bin', name));
must('tar', ['-czf', 'release.tgz', 'package'], temporary);

const asked = [];
/** What the server does with a request, by its path; the archive if nothing. */
let answers = () => undefined;
const server = createServer((request, response) => {
  asked.push(request.url);
  const answer = answers(request.url);
  if (answer === 'drop') return request.socket.destroy();
  if (typeof answer === 'number') return response.writeHead(answer).end();
  if (answer !== undefined) return response.end(typeof answer === 'string' ? answer : JSON.stringify(answer));
  if (request.url.startsWith('/downloads/')) return response.writeHead(302, { location: '/files/release.tgz' }).end();
  return createReadStream(resolve(temporary, 'release.tgz')).pipe(response);
});
await new Promise((settle) => server.listen(0, '127.0.0.1', settle));
const origin = `http://127.0.0.1:${server.address().port}`;

let caches = 0;
/** The user's cache, a new one unless `cache` names one there is. */
const cacheOf = (cache = `cache-${(caches += 1)}`) => {
  const home = resolve(temporary, cache);
  mkdirSync(home, { recursive: true });
  return { HOME: home, XDG_CACHE_HOME: '', LOCALAPPDATA: home, https_proxy: '', HTTPS_PROXY: '' };
};
const programs = (home) => readdirSync(home, { recursive: true }).map(String).filter((file) => basename(file).includes('supercov') && statSync(resolve(home, file)).isFile());

/** The launcher as `vendor/bin/supercov` has it, with this server for GitHub. */
function launched(project, args, environment) {
  asked.length = 0;
  const vendor = resolve(project, 'vendor');
  const script = resolve(temporary, 'launch.php');
  writeFileSync(script, `<?php
require $argv[1] . '/supercorp-ai/supercov/packaging/composer/Launcher.php';
$launcher = new Supercov\\Launcher($argv[1], $argv[2] . '/api', $argv[2] . '/downloads', [0.01, 0.02]);
exit($launcher->run(array_slice($argv, 3)));
`);
  return run(php, [script, vendor, origin, ...args], project, environment);
}

try {
  const project = installed('released', '9.9.9');
  const within = resolve(project, 'vendor/supercorp-ai/supercov');
  assert.ok(existsSync(resolve(within, 'LICENSE')));
  for (const left of ['tests', 'benchmarks']) assert.ok(!existsSync(resolve(within, left)), `${left} is in the archive`);
  const version = spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout;

  // The first run fetches the version Composer installed, from a server that
  // is busy at first, and the next ones find it.
  const environment = cacheOf();
  let failures = ['drop', 503];
  answers = () => failures.shift();
  const first = await launched(project, ['--version'], environment);
  assert.deepEqual([first.status, first.stdout], [0, version], first.stderr);
  assert.match(first.stderr, /fetching supercov-cli-\S+-9\.9\.9\.tgz\nsupercov: 127\.0\.0\.1 did not answer; asking again in 0\.01 s\nsupercov: 127\.0\.0\.1 answered 503; asking again in 0\.02 s\n$/u);
  assert.match(asked.at(-2), /^\/downloads\/v9\.9\.9\/supercov-cli-\S+-9\.9\.9\.tgz$/u);
  assert.equal(programs(environment.HOME).length, 1, String(programs(environment.HOME)));
  const vendored = (args) => run(php, ['vendor/bin/supercov', ...args], project, environment);
  const guide = await vendored(['docs', 'getting-started']);
  assert.equal(guide.status, 0, guide.stderr);
  assert.equal(guide.stderr, '');
  assert.match(guide.stdout, /vendor\/bin\/supercov /u);
  assert.doesNotMatch(guide.stdout, /npx supercov/u);
  assert.equal((await vendored(['no such "command"'])).status, 2);

  // A release that is tagged and has no archives yet.
  const [, archive] = /(supercov-cli-\S+-)9\.9\.9\.tgz/u.exec(first.stderr);
  const releases = [
    { tag_name: 'v9.9.9', assets: [] },
    { tag_name: 'v9.9.8', assets: [{ name: `${archive}9.9.8.tgz` }] },
  ];
  answers = (path) => (path.startsWith('/api/releases?') ? releases : path.includes('/v9.9.9/') ? 404 : undefined);
  const earlier = await launched(project, ['--version'], cacheOf());
  assert.deepEqual([earlier.status, earlier.stdout], [0, version], earlier.stderr);
  assert.match(earlier.stderr, /9\.9\.9 is tagged but not published yet; using 9\.9\.8/u);

  // What cannot be fetched is said in a line, and leaves nothing behind.
  for (const [answer, said] of [
    [() => 500, /was asked for and GitHub answered 500$/u],
    [() => 'drop', /was asked for and GitHub answered 0$/u],
    [(path) => (path.startsWith('/api/') ? [] : 404), /^supercov: no release has an archive for \S+$/u],
    [(path) => (path.startsWith('/api/') ? 403 : 404), /asked for the latest release and answered 403$/u],
    [() => 'no archive', /the archive has no supercov/u],
  ]) {
    answers = answer;
    const environment = cacheOf();
    const failed = await launched(project, ['--version'], environment);
    assert.equal(failed.status, 1, failed.stderr);
    assert.match(failed.stderr.trim().split('\n').at(-1), said);
    assert.deepEqual(programs(environment.HOME), []);
  }

  // A branch has no release of its own: the latest one runs.
  const branch = installed('branch', 'dev-main');
  answers = (path) => (path === '/api/releases/latest' ? { tag_name: 'v9.9.7' } : undefined);
  const latest = await launched(branch, ['--version'], cacheOf());
  assert.deepEqual([latest.status, latest.stdout], [0, version], latest.stderr);
  assert.match(latest.stderr, /fetching supercov-cli-\S+-9\.9\.7\.tgz/u);

  console.log('[composer-package] Composer installs the package, and vendor/bin/supercov runs the binary of its version');
} finally {
  server.close();
  if (process.env.KEEP) console.log(temporary);
  else rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
}
