// Assess a measured run's assertions against the local Jev stand-in, for a
// gate that should read its project through `assertions assess` too: every
// statement the run executed is listed, asked about and answered, with no key
// and no network.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { spawn, spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const repository = resolve(import.meta.dirname, '..');

/** Runs `supercov runs latest assertions assess` in `cwd`; its output, and what it asked. */
export async function assessWithStandIn(binary, cwd, env = {}) {
  const directory = mkdtempSync(resolve(tmpdir(), 'supercov-assess-'));
  const kept = resolve(directory, 'asked');
  mkdirSync(kept);
  const child = spawn(process.execPath, [resolve(repository, 'scripts/jev-stand-in.mjs')], {
    env: { ...process.env, ANSWER: 'yes', SEEN: resolve(directory, 'seen'), KEEP: kept },
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  try {
    const port = await new Promise((settle, fail) => {
      child.stdout.once('data', (chunk) => settle(String(chunk).trim()));
      child.once('error', fail);
      child.once('exit', (code) => fail(new Error(`the stand-in exited with ${code}`)));
    });
    const assessed = spawnSync(binary, ['runs', 'latest', 'assertions', 'assess'], {
      cwd,
      encoding: 'utf8',
      env: {
        ...process.env,
        ...env,
        NO_COLOR: '1',
        TYPESAFE_BASE_URL: `http://127.0.0.1:${port}`,
        TYPESAFE_API_KEY: 'sk-stand-in',
        TYPESAFE_DEFAULT_MODEL: 'typesafe/jev-1.13',
      },
      timeout: 600_000,
      maxBuffer: 64 * 1024 * 1024,
    });
    const asked = readdirSync(kept).map((file) => JSON.parse(readFileSync(resolve(kept, file), 'utf8')));
    return { status: assessed.status, output: `${assessed.stdout}${assessed.stderr}`, asked };
  } finally {
    child.kill();
    rmSync(directory, { recursive: true, force: true });
  }
}

/**
 * The latest run's assertions: each statement is asked about by a test that
 * ran it, and each test of `shown` is asked with the code `has` matches and
 * not with what `not` does, which is another test's. A file's first ten lines
 * are always there.
 */
export async function assertAssessed(binary, cwd, env, shown) {
  const { status, output, asked } = await assessWithStandIn(binary, cwd, env);
  assert.equal(status, 0, output);
  assert.match(output, /\b100% asserted \((\d+) of \1 executed statements\)/u, output);
  for (const { test, has, not } of shown) {
    const codes = asked.filter(({ state }) => state.test.name === test).map(({ state }) => state.test_code);
    assert.notDeepEqual(codes, [], `${test} was asked nothing: ${asked.map(({ state }) => state.test.name).join(', ')}`);
    for (const code of codes) {
      assert.match(code, has, code);
      if (not) assert.doesNotMatch(code, not, code);
    }
  }
}
