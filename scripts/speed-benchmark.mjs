// How much longer a real application's tests and builds take under Supercov
// than without it: the application SPEED_APP names (see `applications`) and
// its suites, such as a Vitest suite and a Playwright suite against a
// production build, or the production build alone. Each
// round runs the plain suites, then every binary named in
// SUPERCOV_BINARIES (`name=path,...`) in an order that turns each round, so
// no binary always runs on a warmer machine. A Supercov run starts with no
// `.supercov`, as on a fresh CI checkout, and ends with a merge of its two
// runs, as a pipeline that measures suites apart does.
import { cpSync as copyTree } from 'node:fs';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import {
  appendFileSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { setTimeout as delay } from 'node:timers/promises';
import { join, resolve } from 'node:path';

const binaries = (process.env.SUPERCOV_BINARIES ?? '')
  .split(',')
  .filter(Boolean)
  .map((entry) => {
    const [name, path] = entry.split('=');
    return { name, path: resolve(path) };
  });
assert.ok(binaries.length > 0, 'SUPERCOV_BINARIES names no binary');
const rounds = Number(process.env.SPEED_ROUNDS ?? 3);
const repeat = Number(process.env.SPEED_REPEAT ?? 10);
const output =
  process.env.SPEED_OUTPUT ?? mkdtempSync(join(tmpdir(), 'supercov-speed-'));
mkdirSync(output, { recursive: true });
const logs = join(output, 'logs');
mkdirSync(logs, { recursive: true });
// Each run's answers (scripts/speed/answers.mjs), uploaded with the samples.
mkdirSync(join(output, 'samples'), { recursive: true });

function run(cwd, command, args, label, extra = {}, mayFail = false) {
  const started = process.hrtime.bigint();
  const result = spawnSync(command, args, {
    cwd,
    env: { ...process.env, CI: 'true', ...extra },
    encoding: 'utf8',
    // SPEED_RUN_TIMEOUT_MS stops a run before its job's own limit, so the
    // log of one that hangs is kept.
    timeout: Number(process.env.SPEED_RUN_TIMEOUT_MS ?? 1_800_000),
    maxBuffer: 256 * 1024 * 1024,
  });
  const seconds = Number(process.hrtime.bigint() - started) / 1e9;
  writeFileSync(join(logs, `${label}.log`), result.stdout + result.stderr);
  assert.ifError(result.error);
  if (!mayFail) assert.equal(result.status, 0, `${label} failed: see ${label}.log`);
  return { seconds, stdout: result.stdout };
}

// A command run as `run` runs it, with samply attached to its own process
// (not its children) until it exits.
async function attachedProfile(cwd, command, args, label, profile) {
  const child = spawn(command, args, {
    cwd,
    env: { ...process.env, CI: 'true', SUPERCOV_PHASE_TIMING: '1' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let text = '';
  child.stdout.on('data', (chunk) => { text += chunk; });
  child.stderr.on('data', (chunk) => { text += chunk; });
  const exited = new Promise((resolve) => {
    child.on('close', resolve);
    child.on('error', (error) => { text += String(error); resolve(); });
  });
  // The profile is a diagnostic: a profiler that fails to start or stops
  // early leaves the run as it is, without one.
  let samplerOutput = '';
  const sampler = spawn(process.env.SPEED_SAMPLY, ['record', '--save-only', '--unstable-presymbolicate', '-o', profile, '-p', String(child.pid)], { stdio: ['ignore', 'pipe', 'pipe'] });
  sampler.stdout?.on('data', (chunk) => { samplerOutput += chunk; });
  sampler.stderr?.on('data', (chunk) => { samplerOutput += chunk; });
  const stopped = new Promise((resolve) => {
    sampler.on('close', resolve);
    sampler.on('error', (error) => { samplerOutput += String(error); resolve(); });
  });
  await exited;
  writeFileSync(join(logs, `${label}.log`), text);
  const timer = setTimeout(() => sampler.kill('SIGINT'), 5_000);
  await stopped;
  clearTimeout(timer);
  writeFileSync(join(logs, `${label}-samply.log`), samplerOutput);
}

function checkout(directory, repository, commit) {
  if (existsSync(directory)) return;
  mkdirSync(directory);
  run(directory, 'git', ['init', '-q'], 'git-init');
  run(directory, 'git', ['fetch', '-q', '--depth', '1', repository, commit], 'git-fetch');
  run(directory, 'git', ['checkout', '-q', '--detach', 'FETCH_HEAD'], 'git-checkout');
}

// Each application at a fixed commit: where its suites run, what prepares
// it once, and what puts its state back before each run.
const applications = {
  // Bulletproof React's Next.js app: its Vitest suite, and one Playwright
  // flow repeated against a production build and the app's own mock API.
  bulletproof() {
    const root = join(output, 'bulletproof-react');
    checkout(root, 'https://github.com/alan2207/bulletproof-react.git', '9506629ed003a561c6627735480cce4994244bb4');
    const project = join(root, 'apps/nextjs-app');
    run(project, 'npx', ['-y', 'yarn@1.22.22', 'install', '--frozen-lockfile', '--non-interactive'], 'install');
    copyFileSync(join(project, '.env.example'), join(project, '.env'));
    // Falso 7.2 draws both bodies from 100 paragraphs. When they match,
    // the discussion still satisfies getByText(comment.body) after deletion.
    // Keep the original assertions and distinguish the two inputs in every run.
    const smoke = join(project, 'e2e/tests/smoke.spec.ts');
    const source = readFileSync(smoke, 'utf8');
    const declaration = 'const comment = createComment();';
    assert.ok(source.includes(declaration), 'Bulletproof smoke fixture changed');
    writeFileSync(smoke, source.replace(declaration, `${declaration}
  comment.body = 'Comment: ' + comment.body;`));
    // One worker: the flow's user shares one team, whose discussion list each
    // repetition empties again. A production build, as CI serves it, without
    // the lint \`next build\` runs first: the same for every variant, and a
    // release before 4.25 failed it on the test files it rewrote.
    writeFileSync(
      join(project, 'playwright.speed.config.ts'),
      `import { defineConfig, devices } from '@playwright/test';

export default defineConfig({
  testDir: './e2e',
  workers: 1,
  retries: 0,
  expect: { timeout: 15_000 },
  reporter: [['list'], ['json']],
  use: { baseURL: 'http://localhost:3000', trace: 'off' },
  projects: [
    { name: 'setup', testMatch: /.*\\.setup\\.ts/ },
    {
      name: 'chromium',
      testMatch: /.*\\.spec\\.ts/,
      use: { ...devices['Desktop Chrome'], storageState: 'e2e/.auth/user.json' },
      dependencies: ['setup'],
    },
  ],
  webServer: [
    { command: 'yarn run-mock-server', port: 8080, timeout: 120_000 },
    { command: 'npx next build --no-lint && yarn start --port 3000', port: 3000, timeout: 600_000 },
  ],
});
`,
    );
    run(project, 'npx', ['playwright', 'install', 'chromium'], 'browser');
    return {
      project,
      description: `the e2e flow repeated ${repeat} times`,
      suites: [
        {
          name: 'unit',
          command: ['npx', 'vitest', 'run'],
          // The discussion fixture and the mock API stamp the same row
          // independently. The assertion compares their formatted minutes.
          // Give every variant at least half a minute before the next tick.
          // The wait precedes timing and sampling. A failure still fails CI.
          async beforeRun() {
            const remaining = 60_000 - (Date.now() % 60_000);
            if (remaining < 30_000) {
              console.log(`[speed] waiting ${remaining}ms for a fresh minute before Bulletproof's unit suite`);
              await delay(remaining);
            }
          },
        },
        {
          name: 'e2e',
          command: ['npx', 'playwright', 'test', '--config', 'playwright.speed.config.ts', '--repeat-each', String(repeat)],
        },
      ],
      reset() {},
    };
  },
  // Rallly, a pnpm monorepo on Next 16 and Turbopack: the web app's 1,100
  // Vitest tests, and its 170 Playwright tests against a production build,
  // Postgres on localhost:5450 and Mailpit on localhost:8025, as its .env.test
  // says.
  rallly() {
    const root = join(output, 'rallly');
    checkout(root, 'https://github.com/lukevella/rallly.git', '26111d7e993d2e7016810f68bcad139393644db0');
    const project = join(root, 'apps/web');
    const pnpm = ['-y', 'pnpm@12.14.0'];
    run(root, 'npx', [...pnpm, 'install', '--frozen-lockfile'], 'install');
    run(root, 'npx', [...pnpm, 'db:generate'], 'db-generate');
    // The test creates a personal membership and a team membership in quick
    // succession. Rallly selects by lastSelectedAt alone. A tie can open the
    // empty personal space for the recipient or invalidate the bystander check.
    const members = join(project, 'tests/member-removal-content.spec.ts');
    const source = readFileSync(members, 'utf8');
    const create = 'await prisma.spaceMember.create({';
    assert.equal(source.split(create).length, 2, 'Rallly membership fixture changed');
    writeFileSync(members, source.replace(create, `await prisma.spaceMember.updateMany({
    where: { userId: user.id },
    data: { lastSelectedAt: new Date(0) },
  });
  ${create}`));
    // Its own configuration, with the build in the command (Supercov measures
    // the server it builds) and the one worker its suite is written for: the
    // tests share one database and one mailbox.
    writeFileSync(
      join(project, 'playwright.speed.config.ts'),
      `import base from './playwright.config';

export default {
  ...base,
  workers: 1,
  retries: 0,
  reporter: [['list'], ['json']],
  // The profiled pass reads the pages' JavaScript through a port of its own.
  ...(process.env.SPEED_DEVTOOLS_PORT
    ? { use: { ...base.use, launchOptions: { args: [\`--remote-debugging-port=\${process.env.SPEED_DEVTOOLS_PORT}\`] } } }
    : {}),
  webServer: {
    ...base.webServer,
    command: 'NODE_ENV=test npx next build && npx next start --port 3002',
    timeout: 900_000,
    // Stopped with a signal it can exit on, so a profiled server writes its
    // profile: Playwright's default is SIGKILL.
    gracefulShutdown: { signal: 'SIGTERM', timeout: 10_000 },
  },
};
`,
    );
    run(project, 'npx', ['playwright', 'install', 'chromium'], 'browser');
    return {
      project,
      description: 'the e2e suite once',
      browserProfile: true,
      suites: [
        { name: 'unit', command: ['npx', 'vitest', 'run'], mayFail: true },
        // A slow runner times a test out now and then: counted, and the
        // passing tests are what is timed.
        { name: 'e2e', command: ['npx', 'playwright', 'test', '--config', 'playwright.speed.config.ts'], mayFail: true },
      ],
      // Every run starts from an empty database and mailbox, as each of
      // rallly's CI shards does.
      reset(label) {
        const database = 'postgres://postgres:postgres@localhost:5450/rallly';
        run(
          root,
          'npx',
          [...pnpm, '--filter', '@rallly/database', 'exec', 'prisma', 'migrate', 'reset', '--force'],
          `${label}-db-reset`,
          { DATABASE_URL: database, DIRECT_DATABASE_URL: database },
        );
        run(root, 'curl', ['-fsS', '-X', 'DELETE', 'http://localhost:8025/api/v1/messages'], `${label}-mail-reset`);
      },
    };
  },
  // A large Next.js app, generated (benchmarks/large-app/generate.mjs): heavy
  // client chunks, pages read from node:sqlite, and 300 tests of six page
  // loads or navigations each, every one in a context of its own. A suite of
  // that size runs in parts on many machines, so SPEED_SHARD (`k/n`) runs
  // one part, as a CI matrix's job does.
  large() {
    const project = join(output, 'large-app');
    if (!existsSync(project)) {
      run(output, process.execPath, [new URL('../benchmarks/large-app/generate.mjs', import.meta.url).pathname, project], 'generate');
      run(project, 'git', ['init', '-q'], 'git-init');
      run(project, 'npm', ['install', '--no-audit', '--no-fund'], 'install');
      run(project, 'git', ['add', '-A'], 'git-add');
      run(project, 'git', ['-c', 'user.name=speed', '-c', 'user.email=speed@example.com', 'commit', '-qm', 'generated'], 'git-commit');
    }
    run(project, 'npx', ['playwright', 'install', 'chromium'], 'browser');
    return {
      project,
      browserProfile: true,
      description: process.env.SPEED_SHARD ? `part ${process.env.SPEED_SHARD} of the generated suite` : 'the generated suite once',
      suites: [
        {
          name: 'e2e',
          mayFail: true,
          command: ['npx', 'playwright', 'test', '--config', 'tests/playwright.config.ts', ...(process.env.SPEED_SHARD ? ['--shard', process.env.SPEED_SHARD] : [])],
        },
      ],
      reset() {},
    };
  },
  // Excalidraw, a large Vite app: its Vitest suite, and its Vite production
  // build alone, the build a measured end-to-end run serves its app from.
  hono() {
    const p = JSON.parse(readFileSync('benchmarks/mutation/corpus.json')).projects.find(x => x.name === 'hono');
    const project = join(tmpdir(), 'hono');
    mkdirSync(project);
    run(project,'git',['init','-q'],'init');
    run(project,'git',['fetch','-q','--depth','1',p.repo,p.commit],'fetch');
    run(project,'git',['checkout','-q','FETCH_HEAD'],'checkout');
    writeFileSync(join(project,p.vitestConfig),readFileSync('benchmarks/mutation/'+p.configFile));
    run(project,'npx',['-y','pnpm@'+p.pnpm,'install','--frozen-lockfile'],'install');
    const list = g => fsForHono.globSync(g, { cwd: project });
    const skip = new Set(p.mutate.exclude.flatMap(list));
    process.env.SUPERCOV_SOURCE_ROOTS = [...new Set(p.mutate.include.flatMap(list))].filter(f=>!skip.has(f)).sort().join(',');
    return {project,description:'Hono main suite',suites:[{name:'unit',command:['node_modules/.bin/vitest','run','--config',p.vitestConfig]}],reset(){}};
  },
  excalidraw() {
    const project = join(output, 'excalidraw');
    checkout(project, 'https://github.com/excalidraw/excalidraw.git', '701b901a0f1ba3d0b390d9cdf63d112e25abac4b');
    run(project, 'npx', ['-y', 'yarn@1.22.22', 'install', '--frozen-lockfile', '--non-interactive'], 'install');
    // Its service worker refuses to precache a file over 2.3 MB, and the
    // plain main chunk is 1.9 MB: a build of instrumented code, any tool's,
    // fails there. The limit is raised for every variant alike, so the build
    // is timed to its end.
    const config = join(project, 'excalidraw-app/vite.config.mts');
    const text = readFileSync(config, 'utf8');
    assert.ok(text.includes('maximumFileSizeToCacheInBytes: 2.3 * 1024 ** 2'), 'Excalidraw no longer limits its precache as expected');
    writeFileSync(config, text.replace('maximumFileSizeToCacheInBytes: 2.3 * 1024 ** 2', 'maximumFileSizeToCacheInBytes: 64 * 1024 ** 2'));
    // The crop suite compares two aspect ratios with exact equality. A
    // random scale can change the last bit, even for the same dimensions.
    // Use the midpoint of its range for every variant and keep the assertion.
    const crop = join(project, 'packages/element/tests/cropElement.test.tsx');
    const source = readFileSync(crop, 'utf8');
    const randomScale = 'const scale = 1 + Math.random() * 5;';
    assert.equal(source.split(randomScale).length, 2, 'Expected one random crop scale');
    writeFileSync(crop, source.replace(randomScale, 'const scale = 3.5;'));
    return {
      project,
      description: 'the Vite build once',
      outputs: ['excalidraw-app/build'],
      suites: [
        { name: 'unit', command: ['npx', 'vitest', 'run'] },
        // A build runs no test: Supercov publishes no run of its own for it.
        { name: 'build', command: ['npx', '-y', 'yarn@1.22.22', '--cwd', 'excalidraw-app', 'build:app:docker'], build: true },
      ],
      reset() {},
    };
  },
};
const application = process.env.SPEED_APP ?? 'bulletproof';
assert.ok(applications[application], `SPEED_APP names no application: ${application}`);
const { project, description, suites: allSuites, reset, outputs = ['.next'], browserProfile = false } = applications[application]();
// SPEED_SUITES (`unit,e2e`) names the suites to run, where a job has time for
// only some of them.
const suites = process.env.SPEED_SUITES ? allSuites.filter((suite) => process.env.SPEED_SUITES.split(',').includes(suite.name)) : allSuites;

// The flow's own time from Playwright's report, its mean over the
// repetitions that passed: the server's build and start are left out, so
// this is what each action and page load cost.
function flowTimes(report) {
  const tests = [];
  const walk = (suite) => {
    for (const spec of suite.specs ?? [])
      for (const test of spec.tests ?? [])
        for (const result of test.results ?? []) tests.push(result);
    for (const child of suite.suites ?? []) walk(child);
  };
  for (const suite of JSON.parse(readFileSync(report, 'utf8')).suites) walk(suite);
  assert.ok(tests.length > 0, `${report} holds no test`);
  const passed = tests.filter((result) => result.status === 'passed');
  const failed = tests.length - passed.length;
  assert.ok(passed.length > failed, `${report}: most of the flow failed`);
  return {
    testSeconds: passed.reduce((sum, result) => sum + result.duration, 0) / passed.length / 1000,
    failed,
  };
}

const samples = [];
function sample(round, variant, suite, seconds, extra = {}) {
  const entry = { round, variant, suite, seconds, ...extra };
  samples.push(entry);
  appendFileSync(join(output, 'samples.jsonl'), `${JSON.stringify(entry)}\n`);
  console.log(
    `[speed] round ${round} ${variant} ${suite} ${seconds.toFixed(2)} s` +
      (extra.testSeconds ? ` (mean passing test ${extra.testSeconds.toFixed(2)} s, ${extra.failed} failed)` : ''),
  );
}

// Each failed test's Playwright trace, from the project or Supercov's copy of
// it, kept under results/ for the workflow to upload.
function keepTraces(label) {
  const found = [];
  const walk = (directory, depth) => {
    if (depth > 12) return;
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
      const path = join(directory, entry.name);
      if (entry.isDirectory() && entry.name !== 'node_modules') walk(path, depth + 1);
      else if (entry.isFile() && entry.name === 'trace.zip') found.push(path);
    }
  };
  for (const root of [join(project, 'test-results'), join(project, '.supercov/workspaces')])
    if (existsSync(root)) walk(root, 0);
  found.forEach((trace, index) => {
    const destination = join(output, 'results', label, `${index}-${trace.split('/').at(-2)}`);
    mkdirSync(destination, { recursive: true });
    copyFileSync(trace, join(destination, 'trace.zip'));
  });
  rmSync(join(project, 'test-results'), { recursive: true, force: true });
}

// perf, where it can count: Linux, with perf installed and allowed to count
// a user's own processes (`kernel.perf_event_paranoid` 2 or less).
// SPEED_PERF names the perf binary when the one on PATH is a wrapper that
// refuses a kernel it was not built for (speed.yml finds one).
// A virtual machine that hides the processor's counters cannot count
// instructions: there perf counts CPU time (task-clock, milliseconds), noisier
// than instructions and still steadier than wall time. Each sample says which.
const perfStat = (() => {
  if (process.platform !== 'linux') return undefined;
  const perf = process.env.SPEED_PERF || 'perf';
  for (const event of ['instructions:u', 'task-clock']) {
    const probe = spawnSync(perf, ['stat', '-e', event, '-x', ',', '--', 'true'], { encoding: 'utf8' });
    if (probe.status === 0 && probe.stderr.includes(event.split(':')[0]) && !/not supported|not counted/.test(probe.stderr)) return { perf, event };
  }
  return undefined;
})();
function retiredInstructions(file, event) {
  if (!existsSync(file)) return undefined;
  const line = readFileSync(file, 'utf8').split('\n').find((text) => text.includes(event.split(':')[0]));
  const count = Number(line?.split(',')[0]);
  return Number.isFinite(count) ? count : undefined;
}

async function suiteRun(round, variant, suite, binary) {
  reset(`${round}-${variant}-${suite.name}`);
  // Every run builds from nothing, as on a fresh CI checkout: Supercov's copy
  // never has the project's build, and a plain run after the first found the
  // one the run before it left and built warm.
  for (const built of outputs) rmSync(join(project, built), { recursive: true, force: true });
  const report = join(output, `report-${round}-${variant}-${suite.name}.json`);
  // Playwright's transform cache starts empty too, as on a fresh CI machine:
  // kept in the machine's temporary directory, a plain run found the specs
  // the round before it had compiled, and a binary the instrumented specs
  // the binary before it had, while the first of each compiled them.
  const transformCache = join(output, 'transform-cache');
  rmSync(transformCache, { recursive: true, force: true });
  // Supercov's copy is kept, for the traces of the tests that failed in it.
  const env = { PLAYWRIGHT_JSON_OUTPUT_NAME: report, SUPERCOV_KEEP_WORKSPACE: '1', PWTEST_CACHE_DIR: transformCache };
  if (!binary && variant !== 'plain') {
    // Diagnostic only. Run the unchanged suite from its own project with
    // either just Node's startup hooks or those hooks plus Vitest setup.
    const cache = join(output, 'diagnostic-setup');
    const config = join(project, '.supercov');
    copyTree(cache, config, {recursive: true});
    env.NODE_OPTIONS = [process.env.NODE_OPTIONS || '', '--enable-source-maps', '--import=' + join(config, 'node_modules/register.mjs')].join(' ');
    env.SUPERCOV_DIRECT_INSTRUMENTATION = '1';
    env.SUPERCOV_CJS_INTERCEPT = '1';
    env.SUPERCOV_RUN_ID = 'diagnostic';
    env.SUPERCOV_PROJECT_ROOT = project;
    env.SUPERCOV_SOURCE_PROJECT_ROOT = project;
    const file = (name) => join(config, 'node_modules', name + '.mjs');
    if (['runtime', 'supervisor', 'both'].includes(variant)) {
      const maps = "import Module from 'node:module';Module.setSourceMapsSupport(true,{nodeModules:false,generatedCode:true});";
      const startup = variant === 'runtime' ? '' : "const glue=await import('./launchSupervisor.mjs');glue.installLaunchSupervisor();";
      const runtime = variant === 'supervisor' ? '' : "globalThis.__SUPERCOV_DIRECT_RUNTIME__=await import('./runtime.mjs');";
      writeFileSync(file('register'), maps + startup + runtime);
    }
    if(variant==='maps') writeFileSync(file('register'), "import Module from 'node:module';Module.setSourceMapsSupport(true,{nodeModules:false,generatedCode:true});");
    if(variant==='noWalk') {
      const fileName=file('launchSupervisor');
      const code=readFileSync(fileName,'utf8');
      assert.ok(code.includes('inspectExports(exports);'));
      writeFileSync(fileName,code.replace('inspectExports(exports);',''));
    }
    if(variant==='noLoader') {
      const fileName=file('register');
      const code=readFileSync(fileName,'utf8');
      const start=code.indexOf('if (typeof Module.registerHooks ===');
      const end=code.indexOf('if (process.env.SUPERCOV_DEBUG',start);
      assert.ok(start>0 && end>start);
      writeFileSync(fileName,code.slice(0,start)+code.slice(end));
    }
    if (['config','limits','hooks','adapter'].includes(variant)) {
      if (variant !== 'adapter') {
        writeFileSync(file('vitest'), variant === 'hooks' ?
          "import { beforeEach,afterEach,afterAll } from 'vitest';beforeEach(context=>{});afterEach(context=>{});afterAll(()=>{});afterAll(()=>{});" : "export {};");
        if (variant === 'config') {
          const path = join(config,'vitest.config.mjs');
          const source = readFileSync(path,'utf8');
          assert.ok(source.includes('test.maxConcurrency = 1;'));
          writeFileSync(path,source.replace('test.maxConcurrency = 1;','').replace('maxConcurrency: 1,',''));
        }
      }
      env.SUPERCOV_GENERATED_VITEST_CONFIG = join(config, 'vitest.config.mjs');
      env.SUPERCOV_EVIDENCE_DIR = join(config, 'diagnostic');
      mkdirSync(env.SUPERCOV_EVIDENCE_DIR, {recursive:true});
    }
  }
  const [plainCommand, ...plainArgs] = binary
    ? [binary, '--', ...suite.command]
    : suite.command;
  // The instructions every process of the run retired, in user space: a
  // count a busy or slow machine barely moves, where wall time moves by
  // several percent from one round to the next.
  const counts = join(output, `instructions-${round}-${variant}-${suite.name}.csv`);
  const [command, ...args] = perfStat
    ? [perfStat.perf, 'stat', '-e', perfStat.event, '-x', ',', '-o', counts, '--', plainCommand, ...plainArgs]
    : [plainCommand, ...plainArgs];
  // CPU by kind of process (scripts/speed/cpu-sampler.py), on Linux.
  const cpuFile = join(output, `cpu-${round}-${variant}-${suite.name}.json`);
  await suite.beforeRun?.();
  const sampler = process.platform === 'linux'
    ? spawn('python3', [new URL('./speed/cpu-sampler.py', import.meta.url).pathname, cpuFile], { stdio: 'ignore' })
    : undefined;
  let seconds;
  try {
    ({ seconds } = run(
      project,
      command,
      args,
      `${round}-${variant}-${suite.name}`,
      env,
      suite.mayFail,
    ));
  } finally {
    sampler?.kill();
  }
  const extra = existsSync(report) ? flowTimes(report) : {};
  const count = perfStat ? retiredInstructions(counts, perfStat.event) : undefined;
  if (count !== undefined) extra[perfStat.event === 'task-clock' ? 'cpuMs' : 'instructions'] = count;
  sample(round, variant, suite.name, seconds, extra);
  keepTraces(`${round}-${variant}-${suite.name}`);
  if (variant === 'adapter') {
    const evidence = readdirSync(env.SUPERCOV_EVIDENCE_DIR);
    console.log('Adapter wrote journals', evidence.length);
    assert.ok(evidence.some(file => file.startsWith('vitest-worker-')));
  }
  if (!binary || suite.build) return;
  if (round === 1) {
    const result = spawnSync('find', [join(project,'.supercov'), '-type','f','-path','*/.supercov/vitest.config.mjs'], {encoding:'utf8'});
    assert.equal(result.status, 0);
    const file = result.stdout.trim().split('\n')[0];
    assert.ok(file, 'no generated configuration');
    const old = resolve(file, '../..');
    const cache = join(output, 'diagnostic-setup');
    mkdirSync(cache, {recursive:true});
    for (const name of ['vitest.config.mjs','vitestCommands.mjs','node_modules']) {
      const f = join(old,'.supercov',name);
      if (name === 'node_modules') copyTree(f, join(cache,name), {recursive:true});
      else writeFileSync(join(cache,name), readFileSync(f,'utf8').replaceAll(old,project));
    }
  }
  const latest = JSON.parse(
    run(project, binary, ['runs', 'latest', '--json'], `${round}-${variant}-${suite.name}-latest`)
      .stdout,
  ).data;
  // A run whose tests failed is published all the same, and not valid: the
  // flakes the samples count are no reason to stop measuring.
  const id = latest.run ?? latest.id ?? latest.runId;
  assert.ok(id, `${variant} ${suite.name} published no run`);
  // Every answer the run gives, in its first two rounds: two runs of one
  // binary say how far the suite itself varies, and a binary against
  // another, whether either measures differently (scripts/speed/answers.mjs).
  // SPEED_ANSWERS=0 leaves them out, where a job measures time alone.
  if (round <= 2 && process.env.SPEED_ANSWERS !== '0') {
    run(
      project,
      process.execPath,
      [new URL('./speed/answers.mjs', import.meta.url).pathname, binary, project, id, join(output, 'samples', `answers-${round}-${variant}-${suite.name}.json`), '--quick'],
      `${round}-${variant}-${suite.name}-answers`,
    );
  }
  // The newest binary's first unit run, kept as it was published: its
  // evidence, published again by `publish_profile`, profiles Supercov's
  // post-run work on a real suite away from CI.
  if (round === 1 && suite.name === 'unit') {
    const kept = join(output, variant === 'base' ? 'base-evidence-unit' : 'evidence-unit');
    mkdirSync(kept, { recursive: true });
    for (const name of ['run.json', 'evidence.raw.gz'])
      copyFileSync(join(project, '.supercov/runs', id, name), join(kept, name));
  }
  return id;
}

for (let round = 1; round <= rounds; round += 1) {
  // A run leaves its copy of the repository in .supercov, and the app's
  // Vitest includes collect the copy's tests: plain starts from none.
  // Plain takes its turn with the binaries, in an order that turns each
  // round and reverses every other (A B C, then C B A shifted), so no variant
  // always runs first or on a warmer machine. SPEED_ORDER_OFFSET shifts the
  // start, so jobs of one matrix start from different variants.
  // SPEED_PLAIN=0 leaves plain out, and `only` the binaries: for a job
  // with time for fewer runs, whose others run on machines beside it.
  const variants = process.env.SPEED_PLAIN === 'only'
    ? [{ name: 'plain' }]
    : [...(process.env.SPEED_PLAIN === '0' ? [] : [{ name: 'plain' }]), ...binaries];
  const shift = (round - 1 + Number(process.env.SPEED_ORDER_OFFSET ?? 0)) % variants.length;
  let order = variants.map((_, index) => variants[(index + shift) % variants.length]);
  if (round % 2 === 0) order = order.reverse();
  const stages=['plain','new','runtime','supervisor','both','preload','noWalk','noLoader','maps'];
  const names = round===1 ? stages : round===2 ? stages.reverse() : ['noWalk','plain','both','maps','preload','new','supervisor','noLoader','runtime'];
  order = names.map(name => name==='new' ? binaries[0] : {name});
  for (const { name, path } of order) {
    rmSync(join(project, '.supercov'), { recursive: true, force: true });
    if (!path) {
      for (const suite of suites) await suiteRun(round, name, suite);
      continue;
    }
    for (const suite of suites) await suiteRun(round, name, suite, path);
    const { seconds } = run(project, path, ['merge'], `${round}-${name}-merge`);
    sample(round, name, 'merge', seconds);
  }
}

// One more measured pass, counted in no median, with Supercov's timing on:
// where each run's setup went, and every browser round-trip of each test.
if (process.env.SPEED_DIAGNOSE === '1') {
  const { name, path } = binaries.at(-1);
  rmSync(join(project, '.supercov'), { recursive: true, force: true });
  // SPEED_DIAGNOSE_PASS=0 leaves out the timed pass, for a job that
  // profiles only.
  for (const suite of process.env.SPEED_DIAGNOSE_PASS === '0' ? [] : suites) {
    reset(`diagnose-${name}-${suite.name}`);
    if (suite.name === 'e2e' && process.env.SPEED_SAMPLY) {
      // The e2e run's Supercov process alone, natively profiled: its setup,
      // evidence and publication, without the browser and Node beside it.
      await attachedProfile(project, path, ['--', ...suite.command], `diagnose-${name}-${suite.name}`, join(output, 'samply-e2e.json.gz'));
    } else {
      run(project, path, ['--', ...suite.command], `diagnose-${name}-${suite.name}`, { SUPERCOV_PHASE_TIMING: '1' }, true);
    }
  }
  // Supercov's own work, natively profiled: a whole measured unit run (its
  // setup, evidence and publication beside Vitest), and the merge of the two
  // runs just made, which publishes the merged run.
  if (process.env.SPEED_SAMPLY) {
    const unit = suites.find((suite) => suite.name === 'unit');
    if (unit) try {
      reset('samply-unit');
      await unit.beforeRun?.();
      run(
        project,
        process.env.SPEED_SAMPLY,
        ['record', '--save-only', '--unstable-presymbolicate', '-o', join(output, 'samply-unit.json.gz'), '--', path, '--', ...unit.command],
        'samply-unit',
        {},
        true,
      );
    } catch (error) {
      console.log(`[speed] no native profile of the unit run: ${error.message}`);
    }
    try {
      run(
      project,
      process.env.SPEED_SAMPLY,
      ['record', '--save-only', '--unstable-presymbolicate', '-o', join(output, 'samply-merge.json.gz'), '--', path, 'merge'],
      'samply-merge',
      {},
      true,
    );
    } catch (error) {
      console.log(`[speed] no native profile of the merge: ${error.message}`);
    }
  }
  // Then every Node process of one plain and one measured run of each suite,
  // CPU-profiled: where the time Supercov adds is spent, by whose code.
  // A pool that ends its workers with a signal leaves them no profile to
  // write, and a plain Vitest run's workers wrote none: each process here
  // exits on the signal instead, plain and measured alike.
  const exitOnSignal = join(output, 'exit-on-signal.cjs');
  writeFileSync(
    exitOnSignal,
    "for (const signal of ['SIGTERM', 'SIGINT', 'SIGHUP']) process.on(signal, () => process.exit(0));\n",
  );
  const profiled = {};
  // Every binary, so one binary's change shows against the other's.
  // SPEED_PROFILE_VARIANTS (`plain,new`) names the ones profiled.
  const profiledVariants = [['plain'], ...binaries.map((entry) => [entry.name, entry.path])]
    .filter(([variant]) => !process.env.SPEED_PROFILE_VARIANTS || process.env.SPEED_PROFILE_VARIANTS.split(',').includes(variant));
  for (const [variant, binary] of profiledVariants) {
    rmSync(join(project, '.supercov'), { recursive: true, force: true });
    for (const suite of suites) {
      reset(`profile-${variant}-${suite.name}`);
      const directory = join(output, 'profiles', `${variant}-${suite.name}`);
      mkdirSync(directory, { recursive: true });
      const options = `${process.env.NODE_OPTIONS ?? ''} --require=${exitOnSignal} --cpu-prof --cpu-prof-dir=${directory}`.trim();
      await suite.beforeRun?.();
      const [command, ...args] = binary ? [binary, '--', ...suite.command] : suite.command;
      // The browser's pages too, for a suite that drives one.
      const pages = browserProfile && suite.name === 'e2e' ? join(output, `browser-profile-${variant}.json`) : undefined;
      const pageProfiler = pages
        ? spawn(process.execPath, [new URL('./speed/renderer-profile.mjs', import.meta.url).pathname, '9333', pages, application === 'large' ? '2000' : '15000'], { stdio: 'inherit' })
        : undefined;
      try {
        run(project, command, args, `profile-${variant}-${suite.name}`, {
          NODE_OPTIONS: options,
          SUPERCOV_KEEP_WORKSPACE: '1',
          ...(pages ? { SPEED_DEVTOOLS_PORT: '9333' } : {}),
        }, true);
      } finally {
        pageProfiler?.kill('SIGTERM');
      }
      if (pages) writeFileSync(join(output, `browser-profile-${variant}.txt`), browserProfileText(pages));
      const { totals, functions, processes, callers } = profileSelfTime(directory);
      // Each process that kept a CPU busy for a second or more: which one
      // the time went to, by whose code.
      writeFileSync(
        join(output, `profile-processes-${variant}-${suite.name}.txt`),
        processes
          .filter(({ busy }) => busy >= 1)
          .sort((a, b) => b.busy - a.busy)
          .map(({ file, busy, kinds, functions, beneathTotal, beneath }) => [
            `== ${file} busy ${busy.toFixed(2)}s`,
            ...kinds,
            '--',
            ...functions,
            `-- under Supercov's frames, inclusive: ${beneathTotal.toFixed(2)}s`,
            ...beneath,
          ].join('\n'))
          .join('\n\n') + '\n',
      );
      profiled[`${variant} ${suite.name}`] = totals;
      const heaviest = Object.entries(functions)
        .sort(([, a], [, b]) => b - a)
        .slice(0, 25)
        .map(([what, seconds]) => `${seconds.toFixed(3)}s  ${what}`);
      writeFileSync(join(output, `profile-top-${variant}-${suite.name}.txt`), `${heaviest.join('\n')}\n`);
      // Every one of Supercov's own functions, by its self time over every
      // process: the top 25 above show one or two of them, and the rest of
      // what Supercov's runtime costs was not to be read anywhere.
      writeFileSync(
        join(output, `profile-supercov-${variant}-${suite.name}.txt`),
        Object.entries(functions)
          .filter(([what]) => what.startsWith('supercov runtime: '))
          .sort(([, a], [, b]) => b - a)
          .map(([what, seconds]) => `${seconds.toFixed(3)}s  ${what}`)
          .join('\n') + '\n',
      );
      // Who called each of the heaviest: the two frames above it, by time.
      writeFileSync(
        join(output, `profile-callers-${variant}-${suite.name}.txt`),
        Object.entries(functions)
          .sort(([, a], [, b]) => b - a)
          .slice(0, 15)
          .map(([what]) => [
            `== ${what}`,
            ...Object.entries(callers[what] ?? {})
              .sort(([, a], [, b]) => b - a)
              .slice(0, 8)
              .map(([chain, seconds]) => `${seconds.toFixed(3)}s  <- ${chain}`),
          ].join('\n'))
          .join('\n\n') + '\n',
      );
    }
  }
  const kinds = [...new Set(Object.values(profiled).flatMap((totals) => Object.keys(totals)))].sort();
  const table = [
    `| CPU self-time, s | ${Object.keys(profiled).join(' | ')} |`,
    `|---|${Object.keys(profiled).map(() => '---').join('|')}|`,
    ...kinds.map((kind) => `| ${kind} | ${Object.values(profiled).map((totals) => (totals[kind] ?? 0).toFixed(2)).join(' | ')} |`),
  ].join('\n');
  writeFileSync(join(output, 'profile.md'), `${table}\n`);
  // What the browser loads: each build's client chunks, plain's in the
  // project and the measured one's in Supercov's kept copy.
  const bundles = run(
    project,
    'sh',
    ['-c', "find . -path '*/.next/static' -prune -type d -exec du -sk {} \\; ; find . -path '*/.next/static/chunks/*.js' | xargs wc -c | sort -n | tail -15"],
    'bundles',
    {},
    true,
  ).stdout;
  // And what the build was given: the project's sources against the copy's
  // instrumented ones, and how much of the copy is inline source maps.
  const sources = run(
    project,
    'python3',
    ['-c', `
import os, re, sys
def walk(root):
    total = maps = files = 0
    for base, dirs, names in os.walk(root):
        dirs[:] = [d for d in dirs if d not in ('node_modules', '.next', '.git', '.supercov')]
        for name in names:
            if not re.search(r'\\.(m?[jt]sx?|cjs)$', name):
                continue
            text = open(os.path.join(base, name), 'rb').read()
            files += 1
            total += len(text)
            at = text.rfind(b'sourceMappingURL=data:')
            if at >= 0:
                maps += len(text) - at
    return files, total, maps
copy = next((os.path.join(b, d) for b, ds, _ in os.walk('.supercov/workspaces') for d in ds if d == 'web' and b.endswith('apps')), None)
for label, root in (('project', '.'), ('copy', copy)):
    if root:
        files, total, maps = walk(root)
        print(f'{label}: {files} files, {total/1e6:.1f} MB, inline maps {maps/1e6:.1f} MB')
# Three source files as the build was given them, beside their originals:
# the largest component, and a page and a server module of middling size.
import shutil
if copy:
    picked = []
    for pattern in (r'components/.*\\.tsx$', r'app/.*page\\.tsx$', r'(server|lib)/.*\\.ts$'):
        found = []
        for base, dirs, names in os.walk('src'):
            for name in names:
                path = os.path.join(base, name)
                if re.search(pattern, path):
                    found.append((os.path.getsize(path), path))
        found.sort()
        if found:
            picked.append(found[-1][1] if pattern.startswith('components') else found[len(found) // 2][1])
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    for index, path in enumerate(picked):
        shutil.copy(path, os.path.join(out, f'{index}-original-{os.path.basename(path)}'))
        shutil.copy(os.path.join(copy, path), os.path.join(out, f'{index}-instrumented-{os.path.basename(path)}'))
        print('sample', path)
`, join(output, 'samples')],
    'sources',
    {},
    true,
  ).stdout;
  // What the shipped JavaScript is made of: plain's against the measured
  // copy's, and in the measured one the bytes of probe ids, which minifiers
  // leave as written, and of the loader each module begins with.
  const shipped = run(
    project,
    'python3',
    ['-c', `
import os, re
ids = re.compile(rb'"[0-9a-f]{16}[^" ]*(?: [0-9a-f]{16}[^" ]*)*"')
loader = re.compile(rb'new Function\\("stack".{0,1200}?\\}\\s*catch\\s*(?:\\(\\w*\\))?\\s*\\{\\s*\\}', re.S)
direct = re.compile(rb'globalThis\\.__SUPERCOV_DIRECT_RUNTIME__\\.\\w+')
totals = {}
for base, dirs, names in os.walk('.'):
    dirs[:] = [d for d in dirs if d not in ('node_modules', '.git')]
    if not (base.endswith(os.path.join('.next', 'static', 'chunks')) or base.endswith(os.path.join('build', 'assets'))):
        continue
    label = 'measured' if '.supercov' in base else 'plain'
    row = totals.setdefault(label, {'files': 0, 'bytes': 0, 'ids': 0, 'idCount': 0, 'loaders': 0, 'loaderBytes': 0, 'direct': 0})
    for name in names:
        if not name.endswith('.js'):
            continue
        text = open(os.path.join(base, name), 'rb').read()
        row['files'] += 1
        row['bytes'] += len(text)
        for match in ids.finditer(text):
            row['ids'] += len(match.group(0))
            row['idCount'] += match.group(0).count(b' ') + 1
        for match in loader.finditer(text):
            row['loaders'] += 1
            row['loaderBytes'] += len(match.group(0))
        row['direct'] += sum(len(match.group(0)) for match in direct.finditer(text))
for label, row in sorted(totals.items()):
    print(label, ' '.join(f'{key}={value}' for key, value in row.items()))
`],
    'shipped',
    {},
    true,
  ).stdout;
  writeFileSync(join(output, 'bundles.txt'), `${bundles}\n${sources}\n${shipped}`);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `\n${table}\n`);
  console.log(table);
}

// The pages' profile as text: how long their JavaScript ran, and the
// functions that ran longest, by script and line.
function browserProfileText(file) {
  if (!existsSync(file)) return 'no profile\n';
  const { chunks, busyMs, idleMs, functions, v8 = [] } = JSON.parse(readFileSync(file, 'utf8'));
  return [
    `chunks ${chunks}, busy ${(busyMs / 1000).toFixed(2)}s, idle ${(idleMs / 1000).toFixed(2)}s`,
    ...functions.slice(0, 80).map(([what, ms]) => `${(ms / 1000).toFixed(3)}s  ${what}`),
    '-- V8 trace events (nested ones overlap their parents)',
    ...v8.map(([name, ms, count]) => `${(ms / 1000).toFixed(3)}s  ${count}x  ${name}`),
  ].join('\n') + '\n';
}

// A directory of `.cpuprofile` files as seconds of self-time by whose code
// ran: Supercov's runtime, the app, a package, Node itself, or the engine's
// own work (garbage collection, the idle and program nodes).
function profileSelfTime(directory) {
  const totals = {};
  const functions = {};
  const callers = {};
  const processes = [];
  const kindOf = (url, functionName) => {
    if (!url) return functionName.startsWith('(') ? functionName : '(native)';
    if (url.includes('/.supercov/node_modules/') || url.includes('/supercov/runtime/')) return 'supercov runtime';
    if (url.startsWith('node:')) return /source_map|sourcemap|prepareStackTrace/i.test(url + functionName) ? 'node source maps' : 'node';
    // The last node_modules in the path: pnpm keeps each package under
    // node_modules/.pnpm/<name>@<version>/node_modules/<name>.
    const module = /.*node_modules\/((?:@[^/]+\/)?[^/]+)/.exec(url);
    if (module) return `pkg ${module[1]}`;
    return 'app';
  };
  for (const file of readdirSync(directory).filter((name) => name.endsWith('.cpuprofile'))) {
    // A process killed while it wrote its profile leaves it cut short: it is
    // left out and named, rather than ending the benchmark after its rounds.
    let profile;
    try {
      profile = JSON.parse(readFileSync(join(directory, file), 'utf8'));
    } catch {
      console.log(`[speed] ${file} is not a whole CPU profile; left out`);
      continue;
    }
    const nodes = new Map(profile.nodes.map((node) => [node.id, node]));
    const parents = new Map();
    for (const node of profile.nodes)
      for (const child of node.children ?? []) parents.set(child, node.id);
    const frame = (id) => {
      const node = id === undefined ? undefined : nodes.get(id);
      if (!node) return '(root)';
      const { url, functionName, lineNumber } = node.callFrame;
      return `${functionName || '(anonymous)'} ${url.split('/').slice(-2).join('/')}:${lineNumber + 1}`;
    };
    const self = new Map();
    profile.samples.forEach((id, index) => self.set(id, (self.get(id) ?? 0) + (profile.timeDeltas[index] ?? 0)));
    // Each sample charged to the nearest of Supercov's own frames on its
    // stack, itself included: what each of Supercov's functions cost, with
    // the Playwright, Node and engine work it started, where that work ran
    // in the same synchronous stack.
    const nearestOwn = new Map();
    const ownFrame = (id) => {
      if (nearestOwn.has(id)) return nearestOwn.get(id);
      const node = nodes.get(id);
      let found = null;
      if (node && kindOf(node.callFrame.url, node.callFrame.functionName) === 'supercov runtime') found = frame(id);
      else if (node) found = ownFrame(parents.get(id));
      nearestOwn.set(id, found);
      return found;
    };
    const beneath = {};
    const own = {};
    const ownFunctions = {};
    for (const [id, micros] of self) {
      const { url, functionName, lineNumber } = nodes.get(id).callFrame;
      const kind = kindOf(url, functionName);
      const under = kind === '(idle)' ? null : ownFrame(id);
      if (under) beneath[under] = (beneath[under] ?? 0) + micros / 1e6;
      totals[kind] = (totals[kind] ?? 0) + micros / 1e6;
      if (kind !== '(idle)') own[kind] = (own[kind] ?? 0) + micros / 1e6;
      if (!functionName.startsWith('(')) {
        const what = `${kind}: ${functionName || '(anonymous)'}`;
        ownFunctions[what] = (ownFunctions[what] ?? 0) + micros / 1e6;
      }
      if (!functionName.startsWith('(')) {
        const what = `${kind}: ${functionName || '(anonymous)'} ${url.split('/').slice(-2).join('/')}:${lineNumber + 1}`;
        functions[what] = (functions[what] ?? 0) + micros / 1e6;
        const parent = parents.get(id);
        const chain = `${frame(parent)} <- ${frame(parents.get(parent))}`;
        callers[what] ??= {};
        callers[what][chain] = (callers[what][chain] ?? 0) + micros / 1e6;
      }
    }
    const busy = Object.values(own).reduce((sum, seconds) => sum + seconds, 0);
    const top = (table, count) =>
      Object.entries(table)
        .sort(([, a], [, b]) => b - a)
        .slice(0, count)
        .map(([what, seconds]) => `${seconds.toFixed(2)}s ${what}`);
    const beneathTotal = Object.values(beneath).reduce((sum, seconds) => sum + seconds, 0);
    processes.push({ file, busy, kinds: top(own, 8), functions: top(ownFunctions, 30), beneathTotal, beneath: top(beneath, 25) });
  }
  return { totals, functions, processes, callers };
}

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};
const of = (variant, suite, field = 'seconds') =>
  median(
    samples
      .filter((entry) => entry.variant === variant && entry.suite === suite)
      .map((entry) => entry[field])
      .filter((value) => value !== undefined),
  );
const rows = [];
const instructionRows = [];
const plainTotal = suites.reduce((sum, suite) => sum + of('plain', suite.name), 0);
const failures = (variant) =>
  samples
    .filter((entry) => entry.variant === variant)
    .reduce((sum, entry) => sum + (entry.failed ?? 0), 0);
const flowSuite = suites.find((suite) => suite.name === 'e2e');
const label = (name) => `${name[0].toUpperCase()}${name.slice(1)}`;
rows.push(`| Variant | ${suites.map((suite) => `${label(suite.name)} s | ${label(suite.name)} × plain`).join(' | ')} |${flowSuite ? ' E2e mean test s | E2e failed |' : ''} Merge s | Total s | Total × plain |${flowSuite ? ' E2e test × plain |' : ''}`);
rows.push(`|---|${suites.map(() => '---|---').join('|')}|${flowSuite ? '---|---|' : ''}---|---|---|${flowSuite ? '---|' : ''}`);
for (const variant of ['plain', ...binaries.map(({ name }) => name)]) {
  const merge = variant === 'plain' ? 0 : of(variant, 'merge');
  const total = suites.reduce((sum, suite) => sum + of(variant, suite.name), 0) + merge;
  const cells = suites.map((suite) => `${of(variant, suite.name).toFixed(2)} | ${(of(variant, suite.name) / of('plain', suite.name)).toFixed(3)}`);
  const flow = flowSuite ? ` ${of(variant, 'e2e', 'testSeconds').toFixed(2)} | ${failures(variant)} |` : '';
  const flowRatio = flowSuite ? ` ${(of(variant, 'e2e', 'testSeconds') / of('plain', 'e2e', 'testSeconds')).toFixed(3)} |` : '';
  rows.push(`| ${variant} | ${cells.join(' | ')} |${flow} ${variant === 'plain' ? '' : merge.toFixed(2)} | ${total.toFixed(2)} | ${(total / plainTotal).toFixed(3)} |${flowRatio}`);
}
// Instructions retired, where perf could count them: each variant's median
// and its spread over the rounds, against plain's median.
for (const suite of suites) {
  const field = perfStat?.event === 'task-clock' ? 'cpuMs' : 'instructions';
  const counts = (variant) => samples.filter((entry) => entry.variant === variant && entry.suite === suite.name && entry[field] !== undefined).map((entry) => entry[field]);
  const plain = counts('plain');
  if (plain.length === 0) continue;
  for (const variant of ['plain', ...binaries.map(({ name }) => name)]) {
    const values = counts(variant);
    if (values.length === 0) continue;
    const ratio = (value) => (value / median(plain)).toFixed(4);
    instructionRows.push(`| ${suite.name} | ${variant} | ${field === 'cpuMs' ? `${(median(values) / 1000).toFixed(1)} CPU s` : `${(median(values) / 1e9).toFixed(2)} billion`} | ${ratio(median(values))} | ${ratio(Math.min(...values))}–${ratio(Math.max(...values))} |`);
  }
}
const instructionTable = instructionRows.length === 0 ? '' : ['', `| ${perfStat?.event === 'task-clock' ? 'CPU time (no counters here)' : 'Instructions'} | Variant | Median | × plain | Range over rounds |`, '|---|---|---|---|---|', ...instructionRows].join('\n');
// CPU seconds by kind of process, for the first round's runs.
const cpu = Object.fromEntries(
  readdirSync(output)
    .filter((name) => /^cpu-1-.*\.json$/.test(name))
    .map((name) => [name.slice(6, -5), JSON.parse(readFileSync(join(output, name), 'utf8'))]),
);
const cpuKinds = [...new Set(Object.values(cpu).flatMap((totals) => Object.keys(totals)))].sort();
const cpuTable = Object.keys(cpu).length === 0 ? '' : [
  '',
  `| CPU s, round 1 | ${Object.keys(cpu).join(' | ')} |`,
  `|---|${Object.keys(cpu).map(() => '---').join('|')}|`,
  ...cpuKinds.map((kind) => `| ${kind} | ${Object.values(cpu).map((totals) => (totals[kind] ?? 0).toFixed(1)).join(' | ')} |`),
].join('\n');
// Whether the binaries measured alike: each suite's answers, round against
// round for one binary and binary against binary in a round, as the number
// of lines that differ. A speed change meant to change nothing has the same
// count between binaries as between one binary's two rounds: none, where the
// suite runs alike each time.
const answerLines = (round, variant, suite) => {
  const file = join(output, 'samples', `answers-${round}-${variant}-${suite}.json`);
  return existsSync(file) ? readFileSync(file, 'utf8').split('\n') : undefined;
};
const differing = (left, right) => {
  if (!left || !right) return 'missing';
  const counts = new Map();
  for (const line of left) counts.set(line, (counts.get(line) ?? 0) + 1);
  let unmatched = 0;
  for (const line of right) {
    const count = counts.get(line) ?? 0;
    if (count > 0) counts.set(line, count - 1);
    else unmatched += 1;
  }
  return unmatched + [...counts.values()].reduce((sum, count) => sum + count, 0);
};
const answerRows = [];
for (const suite of suites.filter((entry) => !entry.build)) {
  for (const { name } of binaries)
    answerRows.push(`| ${suite.name} | ${name} round 1 | ${name} round 2 | ${differing(answerLines(1, name, suite.name), answerLines(2, name, suite.name))} |`);
  for (const { name } of binaries.slice(1))
    for (const round of [1, 2])
      answerRows.push(`| ${suite.name} | ${binaries[0].name} round ${round} | ${name} round ${round} | ${differing(answerLines(round, binaries[0].name, suite.name), answerLines(round, name, suite.name))} |`);
}
const answersTable = answerRows.length === 0 ? '' : ['', '| Answers | Run | Against | Lines that differ |', '|---|---|---|---|', ...answerRows].join('\n');
const machineFile = join(process.env.RUNNER_TEMP ?? output, 'machine.txt');
const machine = existsSync(machineFile) ? readFileSync(machineFile, 'utf8').trim().replace(/\s+/g, ' ') : 'unknown machine';
const table = `${application}: medians of ${rounds} rounds, ${description}; ${machine}.\n\n${rows.join('\n')}\n${instructionTable}\n${cpuTable}\n${answersTable}\n`;
writeFileSync(join(output, 'summary.md'), table);
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, table);
console.log(table);

import fsForHono from 'node:fs';
