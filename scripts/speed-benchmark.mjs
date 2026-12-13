// How much longer a real application's tests and builds take under Supercov
// than without it: the application SPEED_APP names (see `applications`) and
// its suites, such as a Vitest suite and a Playwright suite against a
// production build, or the production build alone. Each
// round runs the plain suites, then every binary named in
// SUPERCOV_BINARIES (`name=path,...`) in an order that turns each round, so
// no binary always runs on a warmer machine. A Supercov run starts with no
// `.supercov`, as on a fresh CI checkout, and ends with a merge of its two
// runs, as a pipeline that measures suites apart does.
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

// Independent observation only. Do not compare elapsed time from these runs.
function edit(file, changes) {
  const path = join(project,'packages',file);
  const lines = readFileSync(path,'utf8').split('\n');
  for (const [line, before, replacement] of changes) {
    assert.equal(lines[line-1].split(before).length,2, file+':'+line+' '+before);
    lines[line-1] = lines[line-1].replace(before,replacement);
  }
  writeFileSync(path,lines.join('\n'));
}
function operand(line, expression, name, index=0, width=1) {
  return [line,expression,'globalThis.__observeOperand("'+name+'",'+index+','+width+','+expression+')'];
}
function call(name) { return ' globalThis.__observeOperand("'+name+'",0,0,0);'; }
edit('element/src/collision.ts',[
  operand(161,'derefElement','cache',0,4),
  operand(162,'derefElement.id === element.id','cache',1,4),
  operand(163,'derefElement.version === element.version','cache',2,4),
  operand(164,'derefElement.versionNonce === element.versionNonce','cache',3,4),
  operand(166,'cachedHit','cachedReturn',0,0),
]);
edit('element/src/bounds.ts',[
  operand(598,'t1 >= 0','first',0,2),
  operand(598,'t1 <= 1','first',1,2),
  operand(602,'t2 >= 0','second',0,2),
  operand(602,'t2 <= 1','second',1,2),
]);
edit('element/src/renderElement.ts',[
  operand(316,'element.y > y1','offset'),
  operand(774,'prevElementWithCanvas','canvasReturn',0,0),
]);
edit('excalidraw/components/App.tsx',[
  operand(6155,'hitBoundTextOfElement','bound'),
  [11371,'=> {','=> {'+call('zoom')],
]);
edit('excalidraw/wysiwyg/textWysiwyg.tsx',[[1324,'=> {','=> {'+call('animation')]]);
edit('excalidraw/components/App.clipboard.ts',[[309,'=> {','=> {'+call('paste')]]);
const suite = suites.find(x=>x.name==='unit');
const hook = resolve('scripts/speed/observe-operands.cjs');
for (const {name,path} of binaries) {
  rmSync(join(project,'.supercov'), {recursive:true,force:true});
  const witness = join(logs,name+'.witness');
  if (name === 'new') {
    run(project,path,['--',...suite.command],name+'-prime-unit',{
      NODE_OPTIONS: ((process.env.NODE_OPTIONS || '')+' --require='+hook).trim(),
      WITNESS_LOG: join(logs,'prime.witness'),
    });
    const cached = join(project,'.supercov','workspaces','node-compile');
    assert.ok(readdirSync(cached).length);
    writeFileSync(join(cached,'check-retained'),'yes');
  }
  run(project,path,['--',...suite.command],name+'-observed-unit',{
    NODE_OPTIONS: ((process.env.NODE_OPTIONS || '')+' --require='+hook).trim(),
    WITNESS_LOG: witness,
  });
  const latest = JSON.parse(run(project,path,['runs','latest','--json'],name+'-latest').stdout).data;
  const id = latest.run ?? latest.id ?? latest.runId;
  assert.ok(id);
  const kept = join(output, name === 'base' ? 'base-evidence-unit' : 'evidence-unit');
  mkdirSync(kept,{recursive:true});
  for (const file of ['run.json','evidence.raw.gz'])
    copyFileSync(join(project,'.supercov/runs',id,file),join(kept,file));
  const rows = readFileSync(witness,'utf8').trim().split('\n');
  console.log('[observations]',name,rows.length);
  assert.ok(rows.length>100);
  if(name === 'new') {
    assert.equal(readFileSync(join(project,'.supercov','workspaces','node-compile','check-retained'),'utf8'),'yes');
  }
}
