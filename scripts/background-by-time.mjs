// A request a test causes indirectly is credited to that test.
//
//   node scripts/background-by-time.mjs
//
// The app's webhook is called by a mock payment server, a separate process
// Supercov does not measure (as a stripe-mock binary is), so the call
// carries no test identity: the test asks the app to check out, the app asks
// the mock, and the mock calls the app's webhook on its own. The webhook's
// code ran while one test, and only one, was running, so it is that test's
// -- credited by time, and said to be.
//
// And a request that names its test, whose handler reads the body: Node
// emits the body's events outside the handler, and that work was no test's.
//
// The app server records the values its comparisons see, credited as its
// hits are: a boundary mutant in either handler is decided from them, not
// left unknown for having run outside the test process.
//
// Two tests that do the same each have what they did: a second checkout its
// own webhook, which reaches only lines the first one's did, and a second
// test that calls the project's code in the worker, after an `await`, that
// code.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { freePorts } from './free-ports.mjs';

const repository = resolve(import.meta.dirname, '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`);
// Inside the repository, so the suite finds its Playwright.
const root = resolve(repository, 'target', `background-by-time-${process.pid}-${Date.now()}`);
const [app, stripe, ...workerPorts] = await freePorts(6);
const workers = [workerPorts.slice(0, 2), workerPorts.slice(2, 4)];

const files = {
  'package.json': '{ "name": "background-by-time", "private": true, "type": "module" }\n',
  'src/webhook.js': "export function settle(event) {\n  if (event.type.length > 3 && event.type === 'charge.succeeded') return 'paid';\n  return 'ignored';\n}\n",
  'src/price.js': "export function price(cents) {\n  if (cents > 99) return '$' + cents / 100;\n  return cents + 'c';\n}\n",
  'src/note.js': "export function note(body) {\n  if (body.text && body.text.length < 200) return body.text.trim();\n  return '';\n}\n",
  'src/server.js': `import { createServer } from 'node:http';\nimport { settle } from './webhook.js';\nimport { note } from './note.js';\n\nlet state = 'none';\ncreateServer((request, response) => {\n  if (request.url === '/ready') return response.end('ready');\n  if (request.url === '/note') {\n    let body = '';\n    request.on('data', (chunk) => (body += chunk));\n    request.on('end', () => response.end(note(JSON.parse(body))));\n    return;\n  }\n  if (request.url === '/state') return response.end(state);\n  if (request.url === '/checkout') {\n    state = 'pending';\n    fetch('http://127.0.0.1:' + (process.argv[3] ?? ${stripe}) + '/charge', { method: 'POST' }).then(() => response.end('started'));\n    return;\n  }\n  if (request.url === '/webhook') {\n    let body = '';\n    request.on('data', (chunk) => (body += chunk));\n    request.on('end', () => { state = settle(JSON.parse(body)); response.end('ok'); });\n    return;\n  }\n  response.end('?');\n}).listen(Number(process.argv[2] ?? ${app}), '127.0.0.1');\n`,
  // The mock: answers the charge, then calls the app's webhook by itself.
  'mocks/stripe.mjs': `import { createServer } from 'node:http';\n\ncreateServer((request, response) => {\n  if (request.url === '/charge') {\n    response.end('{}');\n    setTimeout(() => fetch('http://127.0.0.1:' + (process.argv[3] ?? ${app}) + '/webhook', { method: 'POST', body: JSON.stringify({ type: 'charge.succeeded' }) }), 100);\n    return;\n  }\n  response.end('ready');\n}).listen(Number(process.argv[2] ?? ${stripe}), '127.0.0.1');\n`,
  'playwright.config.js': `export default {\n  testDir: 'tests',\n  workers: 1,\n  reporter: 'line',\n  use: { baseURL: 'http://127.0.0.1:${app}' },\n  webServer: [\n    { command: 'node src/server.js', url: 'http://127.0.0.1:${app}/ready', reuseExistingServer: false },\n    // Started without Supercov, as an external mock binary would be.
    { command: 'env -u NODE_OPTIONS node mocks/stripe.mjs', url: 'http://127.0.0.1:${stripe}/', reuseExistingServer: false },\n  ],\n};\n`,
  // Two workers, each with its own app server and mock, as a suite that
  // starts a server per worker does; their checkouts overlap in time.
  'parallel/playwright.config.js': "export default { testDir: '.', workers: 2, fullyParallel: true, reporter: 'line' };\n",
  'parallel/fixture.js': `import { test as base } from '@playwright/test';\nimport { spawn } from 'node:child_process';\nimport { connect } from 'node:net';\n\n// A measured process passes Supercov on to what it spawns; \`env -u\` is how\n// a mock binary Supercov does not measure is stood in for. Ready once its\n// port takes a connection: on a loaded runner the measured server took more\n// than the 800 ms once waited here, and the test's first request was refused.\nconst started = (args, env, port) => new Promise((ready, failed) => {\n  const child = spawn('env', args, { env, stdio: 'ignore' });\n  child.once('exit', (code) => failed(new Error(args.join(' ') + ' exited with ' + code + ' before it listened')));\n  const knock = () => {\n    const socket = connect(port, '127.0.0.1');\n    socket.once('connect', () => {\n      socket.destroy();\n      child.removeAllListeners('exit');\n      ready(child);\n    });\n    socket.once('error', () => setTimeout(knock, 50));\n  };\n  knock();\n});\nexport const test = base.extend({\n  app: [async ({}, use, workerInfo) => {\n    const [port, mock] = ${JSON.stringify(workers)}[workerInfo.workerIndex];\n    const unmeasured = Object.fromEntries(Object.entries(process.env).filter(([name]) => name !== 'NODE_OPTIONS' && !name.startsWith('SUPERCOV_')));\n    unmeasured.PATH = (unmeasured.PATH ?? '').split(':').filter((entry) => !entry.includes('.supercov')).join(':');\n    // Measured, and owned by no test: started as a per-worker server is,\n    // outside any test's context.\n    const server = await started(['-u', 'SUPERCOV_CONTEXT', 'node', 'src/server.js', String(port), String(mock)], process.env, port);\n    const payments = await started(['-u', 'NODE_OPTIONS', 'node', 'mocks/stripe.mjs', String(mock), String(port)], unmeasured, mock);\n    await use(\`http://127.0.0.1:\${port}\`);\n    server.kill('SIGTERM');\n    payments.kill('SIGTERM');\n    await new Promise((done) => setTimeout(done, 300));\n  }, { scope: 'worker' }],\n});\nexport { expect } from '@playwright/test';\n`,
  'parallel/one.spec.js': "import { expect, test } from './fixture.js';\n\ntest('worker one checks out', async ({ app, request }) => {\n  await request.get(`${app}/checkout`);\n  await expect.poll(async () => (await request.get(`${app}/state`)).text()).toBe('paid');\n  await new Promise((done) => setTimeout(done, 600));\n});\n",
  'parallel/two.spec.js': "import { expect, test } from './fixture.js';\n\ntest('worker two checks out', async ({ app, request }) => {\n  await request.get(`${app}/checkout`);\n  await expect.poll(async () => (await request.get(`${app}/state`)).text()).toBe('paid');\n  await new Promise((done) => setTimeout(done, 600));\n});\n",
  'tests/checkout.spec.js': "import { expect, test } from '@playwright/test';\n\ntest('a checkout is paid when the webhook arrives', async ({ request }) => {\n  await request.get('/checkout');\n  await expect.poll(async () => (await request.get('/state')).text()).toBe('paid');\n});\n\ntest('the state can be read', async ({ request }) => {\n  expect(await (await request.get('/state')).text()).toBeTruthy();\n});\n\ntest('a note is kept', async ({ request }) => {\n  expect(await (await request.post('/note', { data: { text: ' hello ' } })).text()).toBe('hello');\n});\n\ntest('a second checkout is paid too', async ({ request }) => {\n  await request.get('/checkout');\n  await expect.poll(async () => (await request.get('/state')).text()).toBe('paid');\n});\n",
  // Both in one worker, one after the other.
  'tests/price.spec.js': "import { expect, test } from '@playwright/test';\nimport { price } from '../src/price.js';\n\nfor (const name of ['a price in dollars', 'the same price again'])\n  test(name, async () => {\n    await null;\n    const shown = price(250);\n    expect(shown).toBe('$2.5');\n  });\n",
};

const run = (command, args, env = {}) => spawnSync(command, args, { cwd: root, encoding: 'utf8', env: { ...process.env, NO_COLOR: '1', CI: '1', ...env } });

try {
  for (const [file, text] of Object.entries(files)) {
    mkdirSync(dirname(resolve(root, file)), { recursive: true });
    writeFileSync(resolve(root, file), text);
  }
  const measured = run(binary, ['--', 'npx', 'playwright', 'test'], { SUPERCOV_SOURCE_ROOTS: 'src', SUPERCOV_MUTANTS: '1' });
  assert.equal(measured.status, 0, `${measured.stdout}${measured.stderr}`);
  const runId = JSON.parse(run(binary, ['runs', '--json']).stdout).data.runs[0].id;
  for (const name of ['a checkout is paid when the webhook arrives', 'a second checkout is paid too']) {
    const paid = run(binary, ['runs', runId, 'test', name]);
    assert.equal(paid.status, 0, paid.stdout + paid.stderr);
    if (process.env.SHOW) console.log(paid.stdout, run(binary, ['runs', runId]).stdout);
    assert.match(paid.stdout, /src\/webhook\.js/u, `${name}: the webhook is not its test's:\n${paid.stdout}`);
    assert.match(paid.stdout, /credited by time/u, `${name}: the test does not say how it was credited:\n${paid.stdout}`);
  }
  for (const name of ['a price in dollars', 'the same price again']) {
    const priced = run(binary, ['runs', runId, 'test', name]);
    assert.match(priced.stdout, /src\/price\.js/u, `${name}: what the test called is not its own:\n${priced.stdout}`);
    assert.doesNotMatch(priced.stdout, /credited by time/u, priced.stdout);
  }
  // The other test ran no webhook, and start-up stays no test's.
  const read = run(binary, ['runs', runId, 'test', 'the state can be read']);
  assert.doesNotMatch(read.stdout, /webhook\.js|credited by time/u, read.stdout);
  // The body a test's own request carried was read under that test.
  const kept = run(binary, ['runs', runId, 'test', 'a note is kept']);
  assert.match(kept.stdout, /src\/note\.js/u, `the note handler's body work is not the test's:\n${kept.stdout}`);
  assert.doesNotMatch(kept.stdout, /credited by time/u, kept.stdout);
  // Boundaries never crossed, in work credited by time and in a request
  // that named its test: values the server recorded say so.
  const mutants = (file) => JSON.parse(run(binary, ['runs', runId, 'mutants', file, '--json', '--limit', '0']).stdout).data.mutants;
  for (const [file, original, replacement] of [
    ['src/webhook.js', 'event.type.length > 3', 'event.type.length >= 3'],
    ['src/note.js', 'body.text.length < 200', 'body.text.length <= 200'],
  ]) {
    const listed = mutants(file);
    const boundary = listed.find((mutant) => mutant.original === original && mutant.replacement === replacement);
    assert.equal(boundary?.status, 'not-infected', `${file}: ${JSON.stringify(listed, null, 2)}`);
    assert.equal(boundary.weak.code, 'operands-never-equal', JSON.stringify(boundary));
  }
  const summary = run(binary, ['runs', runId]).stdout;
  assert.match(summary, /Attribution {6}4 exact, 2 with server work credited by time/u, summary);
  assert.match(summary, /no test {20}lines/u, summary);
  // Two workers at once, each with its own server: each server's webhook is
  // its own worker's test's, though the tests overlap.
  const parallel = run(binary, ['--', 'npx', 'playwright', 'test', '--config', 'parallel/playwright.config.js'], { SUPERCOV_SOURCE_ROOTS: 'src' });
  assert.equal(parallel.status, 0, `${parallel.stdout}${parallel.stderr}`);
  const parallelRun = JSON.parse(run(binary, ['runs', '--json']).stdout).data.runs[0].id;
  for (const name of ['worker one checks out', 'worker two checks out']) {
    const page = run(binary, ['runs', parallelRun, 'test', name]).stdout;
    assert.match(page, /src\/webhook\.js/u, `${name}: the webhook is not its test's:\n${page}`);
    assert.match(page, /credited by time/u, page);
  }
  console.log('[background-by-time] a webhook an unmeasured process sends is credited, by time, to the test running then, each time it is sent; what a test calls after an await is its own; a request body is read under its test; the values the server recorded decide its mutants');
} finally {
  if (!process.env.KEEP && root.startsWith(resolve(repository, 'target', 'background-by-time-'))) rmSync(root, { recursive: true, force: true });
}
