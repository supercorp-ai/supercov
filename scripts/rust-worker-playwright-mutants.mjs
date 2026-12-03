// A Rust Worker that a Playwright suite starts with `wrangler dev` has its
// mutants run by the suite's strong pass.
//
//   node scripts/rust-worker-playwright-mutants.mjs
//
// The pass switches the Worker crate's mutants into the copy the suite runs
// in, where the suite's own `wrangler dev` builds the Worker, and each
// request runs the mutant its test's scope names. An isolate's wasm has one
// switch, so requests with different mutants take turns: the pass at two
// workers must reach the verdicts of the pass at one. A test that leaves a
// request the Worker is still serving must not hold its mutant past the
// client going away, or every test after it would wait out its limit.
// Without worker-build or the wasm target there is nothing to build, and
// the gate says so.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { freePort } from './free-ports.mjs';

const repository = resolve(import.meta.dirname, '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`);
const root = resolve(repository, 'target', `rust-worker-playwright-mutants-${process.pid}-${Date.now()}`);
const WRANGLER = '4.151.1';
const PLAYWRIGHT = JSON.parse(readFileSync(resolve(repository, 'package.json'), 'utf8')).devDependencies['@playwright/test'];
const LIMIT = 40 * 60 * 1000;
const started = Date.now();
const took = () => `${Math.round((Date.now() - started) / 1000)} s`;

const run = (cwd, command, args, env = {}, timeout = LIMIT) => spawnSync(command, args, { cwd, encoding: 'utf8', timeout, maxBuffer: 256 * 1024 * 1024, env: { ...process.env, NO_COLOR: '1', CI: '1', ...env } });
const targets = run(repository, 'rustup', ['target', 'list', '--installed']).stdout ?? '';
if (process.platform === 'win32' || run(repository, 'worker-build', ['--version']).status !== 0 || !targets.includes('wasm32-unknown-unknown')) {
  if (process.env.SUPERCOV_REQUIRE_RUST_WORKER === '1') {
    console.error('[rust-worker-playwright-mutants] worker-build or the wasm32-unknown-unknown target is missing where the job installed them');
    process.exit(1);
  }
  console.log('[rust-worker-playwright-mutants] skipped: needs worker-build and the wasm32-unknown-unknown target');
  process.exit(0);
}

const port = await freePort();
const files = {
  'package.json': `{ "name": "grades-worker", "private": true, "type": "module", "devDependencies": { "@playwright/test": "${PLAYWRIGHT}", "wrangler": "${WRANGLER}" } }\n`,
  'Cargo.toml': '[workspace]\n\n[package]\nname = "grades-worker"\nversion = "0.1.0"\nedition = "2021"\n\n[lib]\ncrate-type = ["cdylib"]\n\n[dependencies]\nworker = "0.8"\n\n[profile.release]\nopt-level = "s"\n',
  'wrangler.toml': 'name = "grades-worker"\nmain = "build/worker/shim.mjs"\ncompatibility_date = "2026-10-01"\n\n[build]\ncommand = "worker-build --release"\n',
  'src/lib.rs': `use worker::*;

pub fn grade(score: u32) -> &'static str {
    if score >= 90 {
        "A"
    } else if score >= 50 {
        "pass"
    } else {
        "fail"
    }
}

pub fn shout(word: &str) -> String {
    format!("{}!", word.to_uppercase())
}

#[event(fetch)]
async fn fetch(request: Request, _env: Env, _ctx: Context) -> Result<Response> {
    let url = request.url()?;
    let number = |name: &str| -> u64 {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.parse().ok())
            .unwrap_or(0)
    };
    match url.path() {
        "/ready" => Response::ok("ready"),
        "/shout" => Response::ok(shout("hey")),
        "/slow" => {
            Delay::from(std::time::Duration::from_secs(number("seconds"))).await;
            Response::ok("slow")
        }
        _ => Response::ok(grade(number("score") as u32)),
    }
}
`,
  'playwright.config.js': `export default {
  testDir: 'tests',
  workers: 1,
  reporter: 'line',
  use: { baseURL: 'http://127.0.0.1:${port}' },
  webServer: { command: 'npx wrangler dev --port ${port} --ip 127.0.0.1', url: 'http://127.0.0.1:${port}/ready', reuseExistingServer: false, timeout: 600000, stdout: 'pipe', stderr: 'pipe' },
};
`,
  // Paused on each side: a measured run credits the Worker's work to a
  // test by the window it falls in.
  'tests/grades.spec.js': `import { expect, test } from '@playwright/test';

const pause = () => new Promise((resolve) => setTimeout(resolve, 300));

test('a high score is an A', async ({ request }) => {
  await pause();
  expect(await (await request.get('/?score=95')).text()).toBe('A');
  await pause();
});

test('a middle score passes', async ({ request }) => {
  await pause();
  expect(await (await request.get('/?score=70')).text()).toBe('pass');
  await pause();
});

test('a low score fails', async ({ request }) => {
  await pause();
  expect(await (await request.get('/?score=10')).text()).toBe('fail');
  await pause();
});

test('the Worker shouts', async ({ request }) => {
  await pause();
  expect((await request.get('/shout')).ok()).toBe(true);
  await pause();
});

test('a page reads its grade', async ({ page }) => {
  await pause();
  await page.goto('/?score=91');
  await expect(page.locator('body')).toHaveText('A');
  await pause();
});
`,
  // In a strong pass this test leaves a request the Worker serves for a
  // minute: the Worker must let the next test's mutant in once it has gone.
  'tests/leave.spec.js': `import { test } from '@playwright/test';

const pause = () => new Promise((resolve) => setTimeout(resolve, 300));

test('a test that leaves its request', async ({ request }) => {
  await pause();
  if (process.env.SUPERCOV_STRONG) {
    await request.get('/slow?seconds=60', { timeout: 300 }).catch(() => {});
  } else {
    await request.get('/slow?seconds=0');
  }
  await pause();
});
`,
};

// The verdicts of the Worker's mutants of the newest run, by id.
const verdicts = () => {
  const listed = JSON.parse(run(root, binary, ['runs', 'latest', 'mutants', '--json', '--limit', '0']).stdout).data.mutants;
  return listed.filter((mutant) => mutant.file === 'src/lib.rs');
};
const said = (mutants) => mutants.map((mutant) => `${mutant.id} (line ${mutant.span.start[0]}): ${JSON.stringify(mutant.strong)}`).join('\n');

function strongPass(label, command) {
  const measured = run(root, binary, ['--', ...command]);
  console.log(`[rust-worker-playwright-mutants] ${label}: measured, ${took()}`);
  assert.equal(measured.status, 0, `${measured.stdout}${measured.stderr}`);
  assert.match(measured.stderr, /Rust Worker coverage/u, measured.stderr);
  const pass = run(root, binary, ['runs', 'latest', 'mutants', 'test', '--json'], { SUPERCOV_PROGRESS_INTERVAL_MS: '20000', SUPERCOV_STRONG_KEEP: '1' }, 10 * 60 * 1000);
  console.log(`[rust-worker-playwright-mutants] ${label}: strong pass, ${took()}`);
  console.log(pass.stderr.split('\n').filter((line) => line.startsWith('[supercov]')).join('\n'));
  if (pass.status !== 0) {
    // What the suite and its Worker said, the pass cut short or failed.
    for (const name of readdirSync(resolve(root, '.supercov'), { recursive: true }).map(String).filter((name) => name.endsWith('.log'))) {
      console.log(`== ${name}\n${readFileSync(resolve(root, '.supercov', name), 'utf8').split('\n').slice(-150).join('\n')}`);
    }
  }
  const mutants = verdicts();
  console.log(said(mutants));
  assert.equal(pass.status, 0, `${pass.error ?? ''}\n${pass.stdout}\n${pass.stderr}`);
  return mutants;
}

try {
  for (const [file, text] of Object.entries(files)) {
    mkdirSync(dirname(resolve(root, file)), { recursive: true });
    writeFileSync(resolve(root, file), text);
  }
  const installed = run(root, 'npm', ['install', '--no-audit', '--no-fund', '--loglevel', 'error']);
  assert.equal(installed.status, 0, installed.stderr);
  assert.equal(run(root, 'cargo', ['generate-lockfile', '-q']).status, 0);
  assert.equal(run(root, 'git', ['init', '-q']).status, 0);
  assert.equal(run(root, 'git', ['add', '-A']).status, 0);
  assert.equal(run(root, 'git', ['-c', 'user.name=gate', '-c', 'user.email=gate@example.com', 'commit', '-qm', 'fixture']).status, 0);

  const one = strongPass('one worker', ['npx', 'playwright', 'test']);
  const at = (mutants, line) => mutants.filter((mutant) => mutant.span.start[0] === line);

  // grade()'s first comparison: a mutant of it fails the high score.
  const comparison = at(one, 4);
  assert.ok(comparison.length > 0, said(one));
  assert.ok(comparison.some((mutant) => mutant.strong?.status === 'killed'), said(comparison));
  // shout(), reached and its answer never read: its mutants live.
  const shouted = at(one, 14);
  assert.ok(shouted.length > 0, said(one));
  for (const mutant of shouted) {
    assert.equal(mutant.strong?.status, 'survived', said([mutant]));
  }
  // No test waited out its limit behind the request the leaving test left,
  // and every mutant the pass could run was run.
  for (const mutant of one) {
    assert.ok(!['timeout', 'error', undefined].includes(mutant.strong?.status), said([mutant]));
  }

  // Two workers, their requests at the Worker at once: the same verdicts.
  for (const id of JSON.parse(run(root, binary, ['runs', '--json']).stdout).data.runs.map((listed) => listed.id)) {
    rmSync(resolve(root, '.supercov/runs', id, 'strong-mutation.json'), { force: true });
  }
  // Without the test that leaves its request: a request the Worker still
  // serves holds its mutant, and the other worker's tests wait it out.
  const two = strongPass('two workers', ['npx', 'playwright', 'test', 'tests/grades.spec.js', '--workers', '2']);
  const status = (mutants) => Object.fromEntries(mutants.filter((mutant) => mutant.span.start[0] < 27).map((mutant) => [mutant.id, mutant.strong?.status]));
  assert.deepEqual(status(two), status(one), `one worker:\n${said(one)}\ntwo workers:\n${said(two)}`);

  // The project is as it was.
  const changed = run(root, 'git', ['status', '--porcelain', '--untracked-files=no']).stdout;
  assert.equal(changed.trim(), '', changed);
  console.log(`[rust-worker-playwright-mutants] a Worker under a Playwright suite: ${one.length} mutant(s), grade()'s comparison killed, shout()'s ${shouted.length} survived, the same at two workers, ${took()}`);
} finally {
  if (!process.env.KEEP && root.startsWith(resolve(repository, 'target', 'rust-worker-playwright-mutants-')))
    rmSync(root, { recursive: true, force: true });
}
