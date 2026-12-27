// What the gates of the Composer, NuGet and pub.dev packages share. Each
// package is a small launcher that finds, keeps and runs the release of its
// version. A server here stands in for GitHub and fails now and then.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createReadStream, cpSync, mkdirSync, mkdtempSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, resolve } from 'node:path';

export const repository = resolve(import.meta.dirname, '..');
export const windows = process.platform === 'win32';
const name = `supercov${windows ? '.exe' : ''}`;
export const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/${name}`);

/** A process of its own, while this one answers what it asks for. */
export function run(program, args, cwd, env = {}) {
  return new Promise((settle, fail) => {
    const child = spawn(program, args, { cwd, env: { ...process.env, NO_COLOR: '1', ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
    const said = { stdout: '', stderr: '' };
    for (const stream of ['stdout', 'stderr']) child[stream].setEncoding('utf8').on('data', (text) => (said[stream] += text));
    child.on('error', fail).on('close', (status) => settle({ status, ...said }));
  });
}

export function must(program, args, cwd, env = {}) {
  const result = spawnSync(program, args, { cwd, encoding: 'utf8', env: { ...process.env, ...env } });
  assert.equal(result.status, 0, `${program} ${args.join(' ')}: ${result.error ?? result.stdout + result.stderr}`);
}

/** Runs `gate` with a temporary directory and the server, and removes both. */
export async function launcherGate(kind, gate) {
  const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), `supercov-${kind}-`));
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
    if (answer?.file) return createReadStream(answer.file).pipe(response);
    if (answer !== undefined) return response.end(typeof answer === 'string' ? answer : JSON.stringify(answer));
    if (request.url.startsWith('/downloads/')) return response.writeHead(302, { location: '/files/release.tgz' }).end();
    return createReadStream(resolve(temporary, 'release.tgz')).pipe(response);
  });
  await new Promise((settle) => server.listen(0, '127.0.0.1', settle));
  const version = spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout;
  let caches = 0;

  const tools = {
    temporary,
    version,
    asked,
    origin: `http://127.0.0.1:${server.address().port}`,
    answer: (next) => (answers = next),
    /** The environment of a user with nothing in their cache. */
    user() {
      const home = resolve(temporary, `cache-${(caches += 1)}`);
      mkdirSync(home, { recursive: true });
      return { HOME: home, XDG_CACHE_HOME: '', LOCALAPPDATA: home, https_proxy: '', HTTPS_PROXY: '' };
    },
    programs: (home) => readdirSync(home, { recursive: true }).map(String).filter((file) => basename(file).includes('supercov') && statSync(resolve(home, file)).isFile()),

    /**
     * The launcher of 9.9.9, started by `launch(arguments, environment)`: its
     * first run fetches that version from a server that is busy at first.
     * Returns the environment that has it now, and what that run said.
     */
    async fetches(launch) {
      const environment = tools.user();
      const failures = ['drop', 503];
      tools.answer(() => failures.shift());
      const first = await launch(['--version'], environment);
      assert.deepEqual([first.status, first.stdout], [0, version], first.stderr);
      assert.match(first.stderr, /fetching supercov-cli-\S+-9\.9\.9\.tgz\r?\nsupercov: 127\.0\.0\.1 did not answer; asking again in 0\.01 s\r?\nsupercov: 127\.0\.0\.1 answered 503; asking again in 0\.02 s\r?\n$/u);
      assert.match(asked.at(-2), /^\/downloads\/v9\.9\.9\/supercov-cli-\S+-9\.9\.9\.tgz$/u);
      assert.equal(tools.programs(environment.HOME).length, 1, String(tools.programs(environment.HOME)));
      return { environment, first };
    },

    /** The one kept is what runs next, and its answers and words come through. */
    async runs(launch, environment, command) {
      const before = asked.length;
      const guide = await launch(['docs', 'getting-started'], environment);
      assert.equal(guide.status, 0, guide.stderr);
      assert.equal(guide.stderr, '');
      assert.ok(guide.stdout.includes(`${command} -- `), guide.stdout);
      assert.equal((await launch(['no such "command"'], environment)).status, 2);
      assert.equal(asked.length, before, 'it was fetched again');
    },

    /** What cannot be fetched is said in a line, and leaves nothing behind. */
    async fails(launch, cases) {
      for (const [answer, said] of [
        [() => 500, /was asked for and GitHub answered 500$/u],
        [() => 'drop', /was asked for and GitHub answered 0$/u],
        [() => 'no archive', /the archive has no supercov/u],
        ...cases,
      ]) {
        tools.answer(answer);
        const environment = tools.user();
        const failed = await launch(['--version'], environment);
        assert.equal(failed.status, 1, failed.stderr);
        assert.match(failed.stderr.trim().split(/\r?\n/u).at(-1), said);
        assert.deepEqual(tools.programs(environment.HOME), []);
      }
    },
  };
  try {
    await gate(tools);
  } finally {
    server.close();
    if (process.env.KEEP) console.log(temporary);
    else rmSync(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
  }
}
