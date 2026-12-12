// The action, run as the runner runs it: inputs in the environment, a pull request's event in a
// file, and a local server where the GitHub API would be.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
import { annotation, backendIds, changedNeeds, comment, input, marker, mutantAnnotations, mutationScore, nativeTarget, needAnnotations, partAnnotation, percentage, ranges, unpack, unzip, verify, metricOptions, zip } from '../../action/lib.mjs';

const repository = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`);
const targets = JSON.parse(readFileSync(join(repository, 'npm/native-targets.json'), 'utf8')).targets;

// Every temporary directory these tests make is removed as the file's process
// exits, passed or failed: left behind, each run added hundreds. `KEEP=1`
// leaves them to look at.
const temporaries = [];
process.on('exit', () => {
  if (process.env.KEEP) return;
  for (const directory of temporaries) {
    try {
      rmSync(directory, { recursive: true, force: true });
    } catch {
      // A process still holding a file on Windows; the system's cleaner takes it.
    }
  }
});
function temporary(prefix) {
  const directory = realpathSync.native(mkdtempSync(join(tmpdir(), prefix)));
  temporaries.push(directory);
  return directory;
}

function entry(name, content) {
  const header = Buffer.alloc(512);
  header.write(name, 0);
  header.write(content.length.toString(8).padStart(11, '0'), 124);
  header.write('0', 156);
  const padded = Buffer.alloc(Math.ceil(content.length / 512) * 512);
  content.copy(padded);
  return Buffer.concat([header, padded]);
}

test('each machine a release is built for has one native package', () => {
  assert.equal(nativeTarget(targets, { platform: 'linux', arch: 'x64', libc: 'gnu' }).package, '@supercov/cli-linux-x64-gnu');
  assert.equal(nativeTarget(targets, { platform: 'linux', arch: 'arm64', libc: 'musl' }).package, '@supercov/cli-linux-arm64-musl');
  assert.equal(nativeTarget(targets, { platform: 'darwin', arch: 'arm64' }).package, '@supercov/cli-darwin-arm64');
  assert.equal(nativeTarget(targets, { platform: 'win32', arch: 'x64' }).executable, 'supercov.exe');
  assert.throws(() => nativeTarget(targets, { platform: 'freebsd', arch: 'x64' }), /no Supercov release is built for freebsd\/x64/);
});

test('the binary is read out of the archive, and an archive that does not match its digest is refused', () => {
  const body = Buffer.from('#!/bin/sh\necho supercov\n'.repeat(60));
  const archive = gzipSync(Buffer.concat([entry('package/LICENSE', Buffer.from('MIT')), entry('package/bin/supercov', body), Buffer.alloc(1024)]));
  assert.deepEqual(unpack(archive, 'package/bin/supercov'), body);
  assert.throws(() => unpack(archive, 'package/bin/supercov.exe'), /holds no package\/bin\/supercov.exe/);
  const integrity = `sha512-${createHash('sha512').update(archive).digest('base64')}`;
  verify(archive, integrity);
  assert.throws(() => verify(Buffer.concat([archive, Buffer.from('x')]), integrity), /does not match its sha512 digest/);
});

test('lines are grouped, and a percentage is never rounded up', () => {
  assert.deepEqual(ranges([3, 4, 5, 9, 11, 12]), [[3, 5], [9, 9], [11, 12]]);
  assert.equal(percentage(9999, 10000), '99.99%');
  assert.equal(percentage(199999, 200000), '99.99%');
  assert.equal(percentage(2, 3), '66.66%');
  assert.equal(percentage(0, 0), 'n/a');
});

test('the metric input is one kind a line, each a --metric, and anything else is refused before a shell reads it', () => {
  assert.equal(metricOptions(''), '');
  assert.equal(metricOptions('lines\n\n  branches \n'), '--metric lines --metric branches ');
  assert.throws(() => metricOptions('lines; rm -rf /'), /is no coverage kind/);
  assert.throws(() => metricOptions('lines,branches'), /one kind a line/);
});

test('a kind the run did not measure reads as not measured, never as a percentage', () => {
  const body = comment({
    title: 'Coverage',
    command: 'npm test',
    version: '1.0.0',
    summary: { tests: 3, notMeasured: ['branches', 'mcdc'], coverage: { lines: { covered: 1, total: 2 }, branches: { covered: 0, total: 0 }, coveredConditions: 0, conditions: 0 } },
  });
  assert.match(body, /\| 50\.00% \(1 of 2\) \| not measured \| not measured \| 3 \|/);
});

test('inputs are read as the runner names them', () => {
  assert.equal(input({ 'INPUT_WORKING-DIRECTORY': ' web ' }, 'working-directory', '.'), 'web');
  assert.equal(input({ 'INPUT_WORKING-DIRECTORY': '' }, 'working-directory', '.'), '.');
});

test('a failing command is said, with no coverage beside it', () => {
  const body = comment({ title: 'Coverage', command: 'npm test', version: '4.4.0', failed: 1 });
  assert.ok(body.startsWith(marker('Coverage')));
  assert.match(body, /The test command `npm test` failed \(exit 1\)/);
  assert.doesNotMatch(body, /\| Lines \|/);
});

test('a server the tests drove has its own section, and a file it measured is not missing', () => {
  const coverage = (covered, total) => ({ lines: { covered, total }, branches: { covered: 1, total: 2 }, coveredConditions: 0, conditions: 0 });
  const body = comment({
    title: 'Coverage',
    command: 'npx playwright test',
    version: '4.9.0',
    summary: { coverage: coverage(7, 7), tests: 5 },
    changed: { eligible: 2, covered: 2, needs: [], unmeasuredFiles: ['app/views.py', 'docs/notes.py'] },
    servers: [
      {
        language: 'Python',
        summary: { coverage: coverage(28, 30), tests: 5 },
        changed: { eligible: 4, covered: 3, needs: [{ file: 'app/views.py', line: 12, state: 'missing', needs: [] }], unmeasuredFiles: ['src/front.js', 'docs/notes.py'] },
      },
    ],
  });
  assert.match(body, /#### Python server\n\n\*\*1 changed line needs a test\.\*\* 3 of 4 changed lines ran in a test \(75\.00%\)\.\n\n- \[ \] `app\/views\.py:12` not run by any test\n/);
  assert.match(body, /\*\*Every changed line is tested:\*\* all 2 changed lines ran in a test/);
  // Missing only where no run measured it.
  assert.match(body, /not run by the test command at all: `docs\/notes\.py`\n/);
  assert.doesNotMatch(body, /at all: .*views\.py/);
});

test('what a test still needs is a checklist, cut at the limit with the command for the rest', () => {
  const coverage = { lines: { covered: 1, total: 4 }, branches: { covered: 0, total: 2 }, coveredConditions: 0, conditions: 1 };
  const needs = [
    { file: 'src/a.js', line: 3, state: 'part', source: 'if (a) {', needs: ['decision never true'] },
    { file: 'src/a.js', line: 4, state: 'missing', source: 'return 1;', needs: [] },
    { file: 'src/b.js', line: 9, state: 'missing', needs: ['function not called'] },
  ];
  const body = comment({
    title: 'Coverage',
    command: 'npm test',
    version: '4.34.0',
    summary: { coverage, tests: 1 },
    changed: { eligible: 4, covered: 2, needs, unmeasuredFiles: [] },
    base: '0123456789abcdef',
    links: (file, start) => `https://example.com/${file}#L${start}`,
    limit: 2,
  });
  assert.match(body, /\*\*3 changed lines need a test\.\*\* 2 of 4 changed lines ran in a test \(50\.00%\)\./);
  assert.ok(body.includes('- [ ] [`src/a.js:3`](https://example.com/src/a.js#L3) partly run; decision never true: `if (a) {`\n'), body);
  assert.ok(body.includes('- [ ] [`src/a.js:4`](https://example.com/src/a.js#L4) not run by any test: `return 1;`\n'), body);
  assert.ok(body.includes('1 more line: `npx supercov runs latest gaps --diff 0123456789ab` lists every one.'), body);
  assert.doesNotMatch(body, /src\/b\.js/);
  const none = comment({ title: 'Coverage', command: 'npm test', version: '4.34.0', summary: { coverage, tests: 1 }, changed: { eligible: 0, covered: 0, needs: [], unmeasuredFiles: [] } });
  assert.match(none, /\*\*Changed lines:\*\* nothing executable changed\./);
  const many = comment({ title: 'Coverage', command: 'npm test', version: '4.34.0', summary: { coverage, tests: 1 }, changed: { eligible: 30, covered: 0, needs: Array.from({ length: 23 }, (_, line) => ({ file: 'a.js', line, state: 'missing', needs: [] })), unmeasuredFiles: [] }, limit: 20 });
  assert.ok(many.includes('3 more lines: `npx supercov runs latest gaps --diff <base>` lists every one.'), many);
  assert.match(none, /<a href="https:\/\/supercov\.com\/docs\/github-action">Add it to your repository<\/a><\/sub>\n$/);
  // What `gaps --diff --json` lists, as items: the line itself where the file can be read, and
  // a line whose only gap is outside measurement is no item.
  const gaps = [
    {
      file: 'x.js',
      gapLines: [
        { line: 2, state: 'missing', source: 'rate', obligations: [{ kind: 'function' }, { kind: 'line' }] },
        { line: 3, state: 'part', source: 'c ? 1 : 0', obligations: [{ kind: 'branch', missing: 'true' }, { kind: 'branch', missing: 'true' }, { kind: 'branch', missing: 'catch entered' }, { kind: 'mcdc', needs: '`c` true' }, { kind: 'statement' }, { kind: 'line' }] },
        { line: 4, state: 'limited', obligations: [] },
      ],
    },
  ];
  assert.deepEqual(changedNeeds(gaps, () => 'one\n  function rate() {\n'), [
    { file: 'x.js', line: 2, state: 'missing', source: 'function rate() {', needs: [] },
    { file: 'x.js', line: 3, state: 'part', source: 'c ? 1 : 0', needs: ['decision never true', 'branch outcome not observed: catch entered', 'needs `c` true', 'statement not executed', 'line not executed'] },
  ]);
  assert.deepEqual(changedNeeds(undefined), []);
});

test('lines no test ran are marked as ranges, and a line run in part with what it lacks', () => {
  const left = [
    { file: 'a.js', line: 3, state: 'missing', needs: [] },
    { file: 'a.js', line: 4, state: 'missing', needs: [] },
    { file: 'a.js', line: 6, state: 'part', needs: ['decision never true', '`x` was never 100%'] },
    { file: 'b.js', line: 1, state: 'missing', needs: [] },
  ];
  assert.deepEqual(needAnnotations(left, (file) => `web/${file}`), [
    '::warning file=web/a.js,line=3,endLine=4,title=Not covered::Changed lines 3 to 4 not run by any test.',
    '::warning file=web/a.js,line=6,endLine=6,title=Partly tested::Changed line 6: decision never true; `x` was never 100%25.',
    '::warning file=web/b.js,line=1,endLine=1,title=Not covered::Changed line 1 not run by any test.',
  ]);
  assert.equal(needAnnotations(left, (file) => file, 1).length, 1);
  assert.equal(partAnnotation('a,b.js', 2, ['a\nb']), '::warning file=a%2Cb.js,line=2,endLine=2,title=Partly tested::Changed line 2: a%0Ab.');
});

test('an annotation escapes what would end the command', () => {
  assert.equal(
    annotation('src/a,b:c.js', 4, 6),
    '::warning file=src/a%2Cb%3Ac.js,line=4,endLine=6,title=Not covered::Changed lines 4 to 6 not run by any test.',
  );
});

const git = (cwd, ...arguments_) => execFileSync('git', arguments_, { cwd, encoding: 'utf8', env: { ...process.env, GIT_AUTHOR_NAME: 't', GIT_AUTHOR_EMAIL: 't@example.com', GIT_COMMITTER_NAME: 't', GIT_COMMITTER_EMAIL: 't@example.com' } }).trim();

/// A project with a tested function, and a change that adds one half of which no test runs.
function project() {
  const root = temporary('supercov-action-');
  const web = join(root, 'web');
  mkdirSync(join(web, 'src'), { recursive: true });
  mkdirSync(join(web, 'test'), { recursive: true });
  writeFileSync(join(web, 'package.json'), JSON.stringify({ name: 'web', type: 'module', private: true }));
  writeFileSync(join(web, 'src/price.js'), 'export function total(price, quantity) {\n  return price * quantity;\n}\n');
  writeFileSync(join(web, 'test/price.test.js'), "import assert from 'node:assert/strict';\nimport test from 'node:test';\nimport { total } from '../src/price.js';\n\ntest('total', () => {\n  assert.equal(total(2, 3), 6);\n});\n");
  writeFileSync(join(root, '.gitignore'), '.supercov\n');
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'add', '-A');
  git(root, 'commit', '-q', '-m', 'A price');
  const base = git(root, 'rev-parse', 'HEAD');
  writeFileSync(
    join(web, 'src/price.js'),
    'export function total(price, quantity) {\n  return price * quantity;\n}\n\nexport function discounted(price, code) {\n  if (code === "half") {\n    return price / 2;\n  }\n  return price;\n}\n',
  );
  writeFileSync(
    join(web, 'test/price.test.js'),
    "import assert from 'node:assert/strict';\nimport test from 'node:test';\nimport { discounted, total } from '../src/price.js';\n\ntest('total', () => {\n  assert.equal(total(2, 3), 6);\n});\n\ntest('no code', () => {\n  assert.equal(discounted(10, ''), 10);\n});\n",
  );
  git(root, 'add', '-A');
  git(root, 'commit', '-q', '-m', 'A discount');
  return { root, base, head: git(root, 'rev-parse', 'HEAD') };
}

/// Stands where the GitHub API would, keeping the comments it is given.
async function api(status = 200) {
  const comments = [];
  const calls = [];
  const server = http.createServer((request, reply) => {
    const chunks = [];
    request.on('data', (chunk) => chunks.push(chunk));
    request.on('end', () => {
      const body = chunks.length > 0 ? JSON.parse(Buffer.concat(chunks).toString('utf8')) : undefined;
      calls.push({ method: request.method, url: request.url, authorization: request.headers.authorization });
      reply.setHeader('content-type', 'application/json');
      if (status !== 200) {
        reply.writeHead(status);
        reply.end('{"message":"Resource not accessible by integration"}');
      } else if (request.method === 'GET') {
        reply.end(JSON.stringify(comments));
      } else if (request.method === 'POST') {
        comments.push({ id: comments.length + 1, body: body.body });
        reply.end(JSON.stringify(comments.at(-1)));
      } else {
        const id = Number(request.url.split('/').at(-1));
        comments.find((each) => each.id === id).body = body.body;
        reply.end('{}');
      }
    });
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  return { comments, calls, url: `http://127.0.0.1:${server.address().port}`, close: () => server.close() };
}

function act({ root, base, head }, url, inputs = {}, entry = 'action/main.mjs') {
  const files = temporary('supercov-action-files-');
  const event = join(files, 'event.json');
  writeFileSync(event, JSON.stringify({ pull_request: { number: 7, base: { sha: base }, head: { sha: head } } }));
  const environment = {
    ...Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('INPUT_') && !name.startsWith('GITHUB_') && name !== 'NODE_TEST_CONTEXT')),
    GITHUB_WORKSPACE: root,
    GITHUB_EVENT_PATH: event,
    GITHUB_REPOSITORY: 'acme/shop',
    GITHUB_API_URL: url,
    GITHUB_STEP_SUMMARY: join(files, 'summary.md'),
    GITHUB_OUTPUT: join(files, 'output'),
    GITHUB_PATH: join(files, 'path'),
    INPUT_COMMAND: 'node --test',
    'INPUT_WORKING-DIRECTORY': 'web',
    INPUT_BINARY: binary,
    INPUT_TOKEN: 'a-token',
    INPUT_COMMENT: 'true',
    INPUT_ANNOTATE: 'true',
    INPUT_TITLE: 'Coverage',
    ...inputs,
  };
  return new Promise((done) => {
    const child = spawn(process.execPath, [join(repository, entry)], { cwd: root, env: environment });
    let output = '';
    child.stdout.on('data', (chunk) => (output += chunk));
    child.stderr.on('data', (chunk) => (output += chunk));
    child.on('close', (status) => {
      const read = (name) => (existsSync(join(files, name)) ? readFileSync(join(files, name), 'utf8') : '');
      done({ status, output, summary: read('summary.md'), outputs: read('output'), path: read('path') });
    });
  });
}

test('a pull request is told which changed lines no test ran, in one comment kept up to date', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const github = await api();
  try {
    const first = await act(change, github.url);
    assert.equal(first.status, 0, first.output);
    assert.equal(github.comments.length, 1);
    const body = github.comments[0].body;
    assert.ok(body.startsWith('<!-- supercov-coverage-comment: Coverage -->\n### Coverage\n'), body);
    assert.match(body, /\*\*2 changed lines need a test\.\*\* 3 of 4 changed lines ran in a test \(75\.00%\)\./);
    assert.match(body, /- \[ \] \[`src\/price\.js:6`\]\([^)]+#L6\) partly run; decision never true/);
    assert.match(body, /\| Lines \| Branches \| MC\/DC \| Tests \|\n\| --- \| --- \| --- \| --- \|\n\| 83\.33% \(5 of 6\) \| 50\.00% \(1 of 2\) \| [^|]+ \| 2 \|/);
    // The file is named from where the tests ran, and linked from the repository's root at the pull request's commit.
    assert.ok(body.includes(`- [ ] [\`src/price.js:7\`](https://github.com/acme/shop/blob/${change.head}/web/src/price.js#L7) not run by any test: \`return price / 2;\`\n`), body);
    assert.match(body, /Measured by <a href="https:\/\/supercov\.com\/docs\/github-action">Supercov<\/a> \d+\.\d+\.\d+ running `node --test` · <a href="https:\/\/supercov\.com\/docs\/github-action">Add it to your repository<\/a>/);
    assert.ok(first.output.includes('::warning file=web/src/price.js,line=7,endLine=7,title=Not covered::Changed line 7 not run by any test.'), first.output);
    assert.ok(first.output.includes('::warning file=web/src/price.js,line=6,endLine=6,title=Partly tested::Changed line 6: decision never true'), first.output);
    assert.ok(first.summary.startsWith('### Coverage\n'), first.summary);
    assert.match(first.outputs, /^run-id=run_\w+\nlines=83\.33\nbranches=50\.00\nchanged-lines=75\.00\n$/);
    assert.equal(first.path.trim(), dirname(binary));
    assert.ok(github.calls.every((call) => call.authorization === 'Bearer a-token'));

    // A second push rewrites that comment and adds none.
    const second = await act(change, github.url);
    assert.equal(second.status, 0, second.output);
    assert.equal(github.comments.length, 1);
    assert.deepEqual(github.calls.map((call) => call.method), ['GET', 'POST', 'GET', 'PATCH']);

    // Another job's comment, under its own title, stands beside it.
    await act(change, github.url, { INPUT_TITLE: 'Coverage (web)' });
    assert.equal(github.comments.length, 2);
  } finally {
    github.close();
  }
});

test('a floor the change misses fails the step and is said in the comment', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const github = await api();
  try {
    const result = await act(change, github.url, { 'INPUT_MIN-CHANGED-LINES': '80', 'INPUT_MIN-BRANCHES': '90' });
    assert.equal(result.status, 1, result.output);
    const body = github.comments[0].body;
    assert.match(body, /\*\*Below the floor:\*\* branches 50\.00%, below 90%/);
    assert.match(body, /\*\*Below the floor:\*\* changed lines 75\.00%, below 80%/);
    assert.match(result.output, /::error title=Coverage below the floor::changed lines 75\.00%25, below 80%25/);
  } finally {
    github.close();
  }
});

test('a failing test command fails the step with its own status, and the comment says so', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  writeFileSync(join(change.root, 'web/test/broken.test.js'), "import test from 'node:test';\ntest('broken', () => { throw new Error('no'); });\n");
  const github = await api();
  try {
    const result = await act(change, github.url);
    assert.equal(result.status, 1, result.output);
    assert.match(github.comments[0].body, /The test command `node --test` failed \(exit 1\), so there is no coverage to report/);
    assert.equal(result.outputs, '');
  } finally {
    github.close();
  }
});

test('a token that may not comment leaves the summary and does not fail the step', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const github = await api(403);
  try {
    const result = await act(change, github.url);
    assert.equal(result.status, 0, result.output);
    assert.match(result.output, /::notice title=Supercov::The coverage comment was not posted/);
    assert.match(result.summary, /\*\*2 changed lines need a test\.\*\*/);
  } finally {
    github.close();
  }
});

test('with no command given, the one supercov test finds is measured and named', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const github = await api();
  try {
    const manifest = join(change.root, 'web/package.json');
    writeFileSync(manifest, JSON.stringify({ name: 'web', type: 'module', private: true, scripts: { test: 'node --test' } }));
    const found = await act(change, github.url, { INPUT_COMMAND: '' });
    assert.equal(found.status, 0, found.output);
    assert.match(found.output, /\[supercov\] from the test script in package\.json, run with npm/);
    assert.match(github.comments[0].body, /running `npm test`/);

    // Nothing that says how the tests run: the step fails, saying so.
    writeFileSync(manifest, JSON.stringify({ name: 'web', type: 'module', private: true }));
    const nothing = await act(change, github.url, { INPUT_COMMAND: '' });
    assert.equal(nothing.status, 2, nothing.output);
    assert.match(nothing.output, /::error title=Supercov::\[supercov\] No test command found here.*Give it with the `command` input\./);
  } finally {
    github.close();
  }
});

test('a Supercov from before supercov test is not asked to find the command', { skip: process.platform === 'win32' && 'the stand-in is a shell script' }, async () => {
  const change = project();
  const github = await api();
  try {
    const old = join(temporary('supercov-old-'), 'supercov');
    writeFileSync(old, '#!/bin/sh\nif [ "$1" = "--version" ]; then echo "supercov 4.31.0"; exit 0; fi\nexit 2\n', { mode: 0o755 });
    const result = await act(change, github.url, { INPUT_COMMAND: '', INPUT_BINARY: old });
    assert.equal(result.status, 2, result.output);
    assert.match(result.output, /::error title=Supercov::Supercov 4\.31\.0 cannot find the test command: give it with the `command` input/);
    assert.equal(github.comments.length, 0);
  } finally {
    github.close();
  }
});

test('a run passes between jobs as a zip archive, read back file for file', () => {
  const entries = [
    { name: 'run_0123abcd/run.json', data: Buffer.from('{"run":"run_0123abcd"}') },
    { name: 'run_0123abcd/evidence.raw.gz', data: gzipSync(Buffer.from('evidence '.repeat(4000))) },
    { name: 'run_0123abcd/empty', data: Buffer.alloc(0) },
  ];
  const archive = zip(entries);
  assert.deepEqual(unzip(archive).map(({ name, data }) => [name, data.toString('base64')]), entries.map(({ name, data }) => [name, data.toString('base64')]));
  assert.throws(() => unzip(Buffer.from('not a zip archive at all, nothing in it')), /no zip archive/);
});

const runtimeToken = (scope) => `e30.${Buffer.from(JSON.stringify({ scp: scope })).toString('base64url')}.signature`;

test('the artifact service knows the job by the runtime token\'s scope', () => {
  assert.deepEqual(backendIds(runtimeToken('Actions.ExampleScope Actions.Results:run-1:job-2')), { workflowRunBackendId: 'run-1', workflowJobRunBackendId: 'job-2' });
  assert.throws(() => backendIds(runtimeToken('Actions.ExampleScope')), /names no workflow run/);
});

test('a surviving mutant is marked on its line, and a score is never rounded up', () => {
  assert.deepEqual(mutantAnnotations([{ place: 'src/a.js:8', change: 'a === b → false' }, { place: 'nowhere' }], (file) => `web/${file}`), [
    '::warning file=web/src/a.js,line=8,endLine=8,title=Mutant survived::No test fails when a === b → false.',
  ]);
  assert.equal(mutationScore(2 / 3), '66.66');
  assert.equal(mutationScore(1), '100.00');
  assert.equal(mutationScore(null), '');
});

/// Stands where the workflow run's artifact service and its blob storage would.
async function artifactService() {
  const artifacts = new Map();
  const server = http.createServer((request, reply) => {
    const chunks = [];
    request.on('data', (chunk) => chunks.push(chunk));
    request.on('end', () => {
      const body = Buffer.concat(chunks);
      const url = `http://127.0.0.1:${server.address().port}`;
      const [, kind, name] = request.url.split('/');
      if (kind === 'blob') {
        if (request.method === 'PUT') {
          assert.equal(request.headers['x-ms-blob-type'], 'BlockBlob');
          artifacts.get(decodeURIComponent(name)).data = body;
          reply.end();
        } else {
          reply.end(artifacts.get(decodeURIComponent(name)).data);
        }
        return;
      }
      assert.equal(request.headers.authorization, `Bearer ${service.token}`);
      const call = JSON.parse(body.toString('utf8'));
      const method = request.url.split('/').at(-1);
      reply.setHeader('content-type', 'application/json');
      if (method === 'CreateArtifact') {
        assert.equal(call.workflowRunBackendId, 'run-1');
        artifacts.set(call.name, { name: call.name, job: `job-${artifacts.size + 2}`, id: artifacts.size + 1 });
        reply.end(JSON.stringify({ ok: true, signedUploadUrl: `${url}/blob/${encodeURIComponent(call.name)}` }));
      } else if (method === 'FinalizeArtifact') {
        const artifact = artifacts.get(call.name);
        assert.equal(Number(call.size), artifact.data.length);
        assert.equal(call.hash, `sha256:${createHash('sha256').update(artifact.data).digest('hex')}`);
        reply.end(JSON.stringify({ ok: true, artifactId: String(artifact.id) }));
      } else if (method === 'ListArtifacts') {
        reply.end(JSON.stringify({ artifacts: [...artifacts.values()].map((each) => ({ workflow_run_backend_id: 'run-1', workflow_job_run_backend_id: each.job, database_id: String(each.id), name: each.name })) }));
      } else if (method === 'GetSignedArtifactURL') {
        // Asked by the job that uploaded it.
        assert.equal(call.workflowJobRunBackendId, artifacts.get(call.name).job);
        reply.end(JSON.stringify({ signedUrl: `${url}/blob/${encodeURIComponent(call.name)}` }));
      } else {
        reply.writeHead(404);
        reply.end('{}');
      }
    });
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  const service = {
    artifacts,
    token: runtimeToken('Actions.Results:run-1:job-1'),
    url: `http://127.0.0.1:${server.address().port}/`,
    close: () => server.close(),
  };
  return service;
}

test('the parts of a suite, each uploaded by its job, are reported as one run', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const github = await api();
  const service = await artifactService();
  try {
    const job = (inputs) => ({ ACTIONS_RUNTIME_TOKEN: service.token, ACTIONS_RESULTS_URL: service.url, ...inputs });
    writeFileSync(join(change.root, 'web/test/total.test.js'), "import assert from 'node:assert/strict';\nimport test from 'node:test';\nimport { discounted } from '../src/price.js';\n\ntest('half', () => {\n  assert.equal(discounted(10, 'half'), 5);\n});\n");
    const first = await act(change, github.url, job({ INPUT_PART: 'one', INPUT_COMMAND: 'node --test test/price.test.js' }));
    assert.equal(first.status, 0, first.output);
    const second = await act(change, github.url, job({ INPUT_PART: 'two', INPUT_COMMAND: 'node --test test/total.test.js' }));
    assert.equal(second.status, 0, second.output);
    assert.deepEqual([...service.artifacts.keys()], ['supercov-part-one', 'supercov-part-two']);
    for (const artifact of service.artifacts.values()) {
      const names = unzip(artifact.data).map((entry) => entry.name.split('/').at(-1));
      assert.ok(names.includes('evidence.raw.gz'));
      assert.ok(!names.includes('query-index.v1.bin'));
      assert.ok(!names.includes('query-index.v1.bin.verified'));
    }
    // A part writes no comment; its summary is its own.
    assert.equal(github.comments.length, 0);
    assert.match(first.summary, /### Coverage \(one\)/);

    // The merging job starts from a checkout with no run of its own.
    rmSync(join(change.root, 'web/.supercov'), { recursive: true, force: true });
    const merged = await act(change, github.url, job({ INPUT_COMMAND: '' }), 'merge/main.mjs');
    assert.equal(merged.status, 0, merged.output);
    assert.equal(github.comments.length, 1);
    const body = github.comments[0].body;
    assert.match(body, /merging 2 parts \(one, two\)/);
    // Each part ran one half of the change; together they ran all of it.
    assert.match(body, /Every changed line is tested/);
    assert.match(merged.outputs, /^changed-lines=100\.00$/m);
  } finally {
    github.close();
    service.close();
  }
});

test('a merge with no part to merge says how to give it one', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const github = await api();
  const service = await artifactService();
  try {
    const result = await act(change, github.url, { ACTIONS_RUNTIME_TOKEN: service.token, ACTIONS_RESULTS_URL: service.url }, 'merge/main.mjs');
    assert.equal(result.status, 2);
    assert.match(result.output, /no part to merge: give each job of the suite the coverage action with `part`/);
  } finally {
    github.close();
    service.close();
  }
});

test('the mutants on a change are tested, and the ones no test catches are said and marked', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const github = await api();
  try {
    const result = await act(change, github.url, { INPUT_TITLE: 'Mutants' }, 'mutants/main.mjs');
    assert.equal(result.status, 0, result.output);
    assert.equal(github.comments.length, 1);
    const body = github.comments[0].body;
    assert.ok(body.startsWith(marker('Mutants')));
    assert.match(body, /### Mutants\n\n\*\*\d+ mutants\*\* on/);
    assert.match(body, /survived/);
    assert.match(body, /testing `node --test` with mutants/);
    assert.match(result.output, /::warning file=web\/src\/price\.js,line=\d+,endLine=\d+,title=Mutant survived::/);
    assert.match(result.outputs, /^survived=[1-9]\d*$/m);
    assert.match(result.outputs, /^score=\d+\.\d\d$/m);

    const gated = await act(change, github.url, { INPUT_TITLE: 'Mutants', 'INPUT_FAIL-ON': 'survived' }, 'mutants/main.mjs');
    assert.equal(gated.status, 1, gated.output);
    assert.match(gated.output, /::error title=Mutants the tests do not catch::/);
    // The same comment, written over.
    assert.equal(github.comments.length, 1);
  } finally {
    github.close();
  }
});

test('a mutants input a shell would read is refused before one does', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const github = await api();
  try {
    const result = await act(change, github.url, { 'INPUT_FAIL-ON': 'survived; touch x' }, 'mutants/main.mjs');
    assert.equal(result.status, 2);
    assert.match(result.output, /fail-on: .* is no list of verdicts/);
  } finally {
    github.close();
  }
});

test('setup puts the binary on the path and says which', { skip: !existsSync(binary) && `no binary at ${binary}` }, async () => {
  const change = project();
  const result = await act(change, 'http://127.0.0.1:9', {}, 'setup/main.mjs');
  assert.equal(result.status, 0, result.output);
  assert.equal(result.path.trim(), dirname(binary));
  assert.match(result.outputs, /^version=\d+\.\d+\.\d+$/m);
});

test('no action description holds an expression or an unquoted colon the runner would read', () => {
  for (const file of ['action.yml', 'mutants/action.yml', 'merge/action.yml', 'setup/action.yml']) {
    for (const line of readFileSync(join(repository, file), 'utf8').split('\n')) {
      const description = line.match(/^\s+description: (.*)$/)?.[1];
      if (description === undefined) continue;
      assert.doesNotMatch(description, /\$\{\{/, `${file}: ${line}`);
      if (!description.startsWith("'")) assert.doesNotMatch(description, /: /, `${file}: ${line}`);
    }
  }
});
