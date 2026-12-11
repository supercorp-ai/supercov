// What every Supercov action does on the runner: installing the binary, reading the pull request,
// fetching history, asking the binary, writing to GitHub, and passing runs between jobs.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, chmodSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { backendIds, input, marker, nativeTarget, unpack, unzip, verify, zip } from './lib.mjs';

const here = dirname(fileURLToPath(import.meta.url));
export const environment = process.env;

const escapeMessage = (text) => String(text).replaceAll('%', '%25').replaceAll('\r', '%0D').replaceAll('\n', '%0A');
export const notice = (text) => console.log(`::notice title=Supercov::${escapeMessage(text)}`);
export const error = (title, text) => console.log(`::error title=${title}::${escapeMessage(text)}`);

/// Runs an action's `main`, turning what it throws into an error on the step.
export function run(main) {
  main().catch((thrown) => {
    error('Supercov', thrown.message);
    process.exit(2);
  });
}

function libc() {
  if (process.platform !== 'linux') return undefined;
  const musl = existsSync('/etc/alpine-release') || ['/lib', '/usr/lib'].some((directory) => {
    try {
      return readdirSync(directory).some((name) => name.startsWith('ld-musl-') || name.startsWith('libc.musl-'));
    } catch {
      return false;
    }
  });
  return musl ? 'musl' : 'gnu';
}

async function download(url, headers = {}) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      const reply = await fetch(url, { headers: { 'user-agent': 'supercov-action', ...headers } });
      if (reply.ok) return Buffer.from(await reply.arrayBuffer());
      if (attempt === 4 || (reply.status < 500 && reply.status !== 429)) throw new Error(`${url.split('?')[0]}: ${reply.status} ${reply.statusText}`);
    } catch (thrown) {
      if (attempt === 4 || /: 4\d\d /.test(String(thrown.message))) throw thrown;
    }
    await new Promise((done) => setTimeout(done, attempt * 2000));
  }
}

/// The binary for this machine, from the npm registry, kept in the runner's tool cache.
async function install(version) {
  const targets = JSON.parse(readFileSync(join(here, '..', 'npm', 'native-targets.json'), 'utf8')).targets;
  const target = nativeTarget(targets, { platform: process.platform, arch: process.arch, libc: libc() });
  const cache = environment.RUNNER_TOOL_CACHE || environment.RUNNER_TEMP || join(here, '..', '.cache');
  const directory = join(cache, 'supercov', version, process.arch);
  const binary = join(directory, target.executable);
  if (existsSync(binary)) return binary;
  const registry = (environment.NPM_CONFIG_REGISTRY || 'https://registry.npmjs.org').replace(/\/$/, '');
  const listed = async (which) => JSON.parse((await download(`${registry}/${target.package.replace('/', '%2F')}/${which}`)).toString('utf8'));
  let listing;
  try {
    listing = await listed(version);
  } catch (thrown) {
    if (!/: 404 /.test(thrown.message)) throw thrown;
    // A tag is pushed before its packages are published. Until they are, run the newest that is.
    listing = await listed('latest');
    notice(`Supercov ${version} is not published for this machine yet; using ${listing.version}.`);
    return install(listing.version);
  }
  const archive = await download(listing.dist.tarball);
  verify(archive, listing.dist.integrity);
  mkdirSync(directory, { recursive: true });
  // Written beside its place and renamed, so a job sharing the cache never runs half a file.
  const partial = `${binary}.${process.pid}`;
  writeFileSync(partial, unpack(archive, `package/bin/${target.executable}`));
  chmodSync(partial, 0o755);
  renameSync(partial, binary);
  return binary;
}

const versionOf = (binary, fallback) => spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout?.match(/\d+\.\d+\.\d+/)?.[0] ?? fallback;

/// The `binary` input, or the `version` input's release installed, and on the job's `PATH` for the
/// steps after this one.
export async function supercov() {
  const workspace = environment.GITHUB_WORKSPACE || process.cwd();
  const given = input(environment, 'binary');
  const version = input(environment, 'version', JSON.parse(readFileSync(join(here, '..', 'package.json'), 'utf8')).version);
  const binary = given ? resolve(workspace, given) : await install(version);
  if (environment.GITHUB_PATH) appendFileSync(environment.GITHUB_PATH, `${dirname(binary)}\n`);
  return { binary, version: versionOf(binary, version) };
}

/// Where the step runs, and what it was started for.
export function context() {
  const workspace = environment.GITHUB_WORKSPACE || process.cwd();
  const cwd = resolve(workspace, input(environment, 'working-directory', '.'));
  const event = environment.GITHUB_EVENT_PATH && existsSync(environment.GITHUB_EVENT_PATH)
    ? JSON.parse(readFileSync(environment.GITHUB_EVENT_PATH, 'utf8'))
    : {};
  const pull = event.pull_request;
  const base = input(environment, 'base', pull?.base?.sha ?? '');
  return { workspace, cwd, pull, base };
}

/// The `command` input, or with none, the one `supercov test` finds in the working directory. A
/// Supercov from before `test` was its command would run the system's `test` program instead, so it
/// is asked first whether it has the command.
export function testCommand(binary, cwd, version) {
  const given = input(environment, 'command');
  if (given) return given;
  const known = spawnSync(binary, ['help', 'test'], { cwd, encoding: 'utf8' });
  if (known.status !== 0) {
    throw new Error(`Supercov ${version} cannot find the test command: give it with the \`command\` input, such as \`npm test\``);
  }
  const plan = spawnSync(binary, ['test', '--plan'], { cwd, encoding: 'utf8' });
  if (plan.status !== 0) throw new Error(`${plan.stderr.trim()}\nGive it with the \`command\` input.`);
  console.log(plan.stderr.trim());
  return plan.stdout.trim();
}

/// Runs `supercov <options> -- <command>` and says which run it recorded, by the id the run writes:
/// another step of the job may be recording a run in the same checkout at the same time.
export function measure(binary, cwd, options, command) {
  const idFile = join(environment.RUNNER_TEMP || tmpdir(), `supercov-run-id-${process.pid}`);
  console.log(`::group::supercov ${options}-- ${command}`);
  const result = spawnSync(`"${binary}" ${options}-- ${command}`, {
    cwd,
    shell: true,
    stdio: 'inherit',
    env: { ...environment, SUPERCOV_RUN_ID_FILE: idFile },
  });
  console.log('::endgroup::');
  if (result.error) throw result.error;
  // A Supercov older than 4.7.0 writes no id; its newest run is this one.
  const recorded = existsSync(idFile) ? readFileSync(idFile, 'utf8').trim() || 'latest' : 'latest';
  // Read once; a self-hosted runner's temporary directory is not emptied between jobs.
  rmSync(idFile, { force: true });
  return { exit: result.status ?? 1, recorded };
}

export const git = (cwd, ...arguments_) => spawnSync('git', arguments_, { cwd, encoding: 'utf8' });

/// Fetches history until the commit the change started from is known.
///
/// `actions/checkout` fetches one commit by default, and a change is the difference from where the
/// branch left its base, which that commit alone cannot say.
export function reachBase(cwd, base) {
  const known = () => git(cwd, 'merge-base', base, 'HEAD').status === 0;
  if (known()) return true;
  const head = git(cwd, 'rev-parse', 'HEAD').stdout.trim();
  if (git(cwd, 'rev-parse', '--is-shallow-repository').stdout.trim() !== 'true') {
    git(cwd, 'fetch', '--quiet', '--no-tags', 'origin', base);
    return known();
  }
  for (const depth of [1, 10, 50, 200, 1000]) {
    git(cwd, 'fetch', '--quiet', '--no-tags', `--deepen=${depth}`, 'origin', base, head);
    if (known()) return true;
  }
  git(cwd, 'fetch', '--quiet', '--no-tags', '--unshallow', 'origin');
  return known();
}

/// One query's JSON answer, with the status it exited with.
export function query(binary, cwd, arguments_) {
  const result = spawnSync(binary, [...arguments_, '--json'], { cwd, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 });
  let reply;
  try {
    reply = JSON.parse(result.stdout);
  } catch {
    throw new Error(`supercov ${arguments_.join(' ')}: ${(result.stderr || result.stdout).trim()}`);
  }
  return { status: result.status, data: reply.data ?? reply, reply };
}

async function github(path, options = {}) {
  const reply = await fetch(`${environment.GITHUB_API_URL || 'https://api.github.com'}${path}`, {
    ...options,
    headers: {
      accept: 'application/vnd.github+json',
      authorization: `Bearer ${input(environment, 'token')}`,
      'content-type': 'application/json',
      'user-agent': 'supercov-action',
      'x-github-api-version': '2022-11-28',
    },
  });
  if (!reply.ok) throw Object.assign(new Error(`${options.method || 'GET'} ${path}: ${reply.status} ${await reply.text()}`), { status: reply.status });
  return reply.json();
}

/// Writes the comment, over the one an earlier run left if there is one.
async function post(repository, number, title, body) {
  const first = marker(title);
  for (let page = 1; page <= 10; page += 1) {
    const comments = await github(`/repos/${repository}/issues/${number}/comments?per_page=100&page=${page}`);
    const mine = comments.find((each) => each.body?.startsWith(first));
    if (mine) {
      await github(`/repos/${repository}/issues/comments/${mine.id}`, { method: 'PATCH', body: JSON.stringify({ body }) });
      return;
    }
    if (comments.length < 100) break;
  }
  await github(`/repos/${repository}/issues/${number}/comments`, { method: 'POST', body: JSON.stringify({ body }) });
}

/// The report in the job summary, the outputs, and the comment on the pull request when the
/// `comment` input asks for one.
export async function publish({ pull, title, body, outputs = {}, what = 'coverage', comment = input(environment, 'comment', 'true') === 'true' }) {
  if (environment.GITHUB_STEP_SUMMARY) appendFileSync(environment.GITHUB_STEP_SUMMARY, body.split('\n').slice(1).join('\n'));
  if (environment.GITHUB_OUTPUT) {
    appendFileSync(environment.GITHUB_OUTPUT, Object.entries(outputs).map(([name, value]) => `${name}=${value}\n`).join(''));
  }
  if (!pull || !comment) return;
  try {
    await post(environment.GITHUB_REPOSITORY, pull.number, title, body);
  } catch (thrown) {
    // A pull request from a fork runs with a token that may not write. The summary has the same text.
    if (thrown.status === 403 || thrown.status === 401 || thrown.status === 404) {
      notice(`The ${what} comment was not posted: the token may not write to pull requests (grant \`pull-requests: write\`; a pull request from a fork never can). The job summary has the same report.`);
    } else {
      throw thrown;
    }
  }
}

/// The directory a run is kept in: the project's `.supercov/runs`, in the working directory or
/// above it, no higher than the workspace.
export function runDirectory(cwd, workspace, id) {
  for (let directory = cwd; ; directory = dirname(directory)) {
    const candidate = join(directory, '.supercov', 'runs', id);
    if (existsSync(join(candidate, 'run.json'))) return candidate;
    if (directory === workspace || dirname(directory) === directory) return undefined;
  }
}

/// The workflow run's artifact service, as `actions/upload-artifact` and
/// `actions/download-artifact` reach it: with the job's runtime token, given to every action.
function artifactService() {
  const token = environment.ACTIONS_RUNTIME_TOKEN;
  const url = environment.ACTIONS_RESULTS_URL;
  if (!token || !url) throw new Error('the artifact service is not reachable from this step: runs pass between jobs only on GitHub Actions');
  const ids = backendIds(token);
  const call = async (method, body) => {
    const reply = await fetch(`${new URL(url).origin}/twirp/github.actions.results.api.v1.ArtifactService/${method}`, {
      method: 'POST',
      headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json', 'user-agent': 'supercov-action' },
      body: JSON.stringify(body),
    });
    if (!reply.ok) throw new Error(`artifact service ${method} ${JSON.stringify(body)}: ${reply.status} ${await reply.text()}`);
    return camel(await reply.json());
  };
  return { ids, call };
}

/// The service answers in either spelling of a field: `signed_upload_url` or `signedUploadUrl`.
const camel = (value) => {
  if (Array.isArray(value)) return value.map(camel);
  if (value === null || typeof value !== 'object') return value;
  return Object.fromEntries(Object.entries(value).map(([key, each]) => [key.replace(/_([a-z])/g, (_, letter) => letter.toUpperCase()), camel(each)]));
};

/// Uploads one run's directory as the workflow run's artifact `name`.
export async function uploadRun(name, directory) {
  const { ids, call } = artifactService();
  const id = directory.split(/[\\/]/).at(-1);
  const entries = readdirSync(directory, { withFileTypes: true })
    // A merge reads the original evidence. Its inputs' query indexes
    // are rebuilt on demand if a reviewer opens a part separately.
    .filter((each) => each.isFile() && !['query-index.v1.bin', 'query-index.v1.bin.verified'].includes(each.name))
    .map((each) => ({ name: `${id}/${each.name}`, data: readFileSync(join(directory, each.name)) }));
  const archive = zip(entries);
  const created = await call('CreateArtifact', { ...ids, name, version: 4 });
  if (!created.ok) throw new Error(`the artifact ${name} could not be created`);
  const put = await fetch(created.signedUploadUrl, {
    method: 'PUT',
    headers: { 'x-ms-blob-type': 'BlockBlob', 'x-ms-version': '2023-11-03', 'content-type': 'application/zip' },
    body: archive,
  });
  if (!put.ok) throw new Error(`the artifact ${name} could not be uploaded: ${put.status} ${await put.text()}`);
  const finished = await call('FinalizeArtifact', { ...ids, name, size: String(archive.length), hash: `sha256:${createHash('sha256').update(archive).digest('hex')}` });
  if (!finished.ok) throw new Error(`the artifact ${name} could not be finished`);
}

/// Downloads every artifact of this workflow run whose name starts with `prefix`, each a run's
/// directory, into `runs`. Returns the ids of the runs, by artifact name.
export async function downloadRuns(prefix, runs) {
  const { ids, call } = artifactService();
  const listed = (await call('ListArtifacts', ids)).artifacts ?? [];
  // An artifact uploaded again under the same name in a re-run is listed once per upload: the newest wins.
  const newest = new Map();
  for (const artifact of listed.filter((each) => each.name.startsWith(prefix))) {
    const known = newest.get(artifact.name);
    if (!known || Number(artifact.databaseId) > Number(known.databaseId)) newest.set(artifact.name, artifact);
  }
  const found = [];
  for (const artifact of [...newest.values()].sort((a, b) => a.name.localeCompare(b.name))) {
    // Asked by the job that uploaded it, as `actions/download-artifact` asks.
    const signed = await call('GetSignedArtifactURL', {
      workflowRunBackendId: artifact.workflowRunBackendId,
      workflowJobRunBackendId: artifact.workflowJobRunBackendId,
      name: artifact.name,
    });
    const archive = await download(signed.signedUrl);
    let id;
    for (const entry of unzip(archive)) {
      const [directory, file, ...rest] = entry.name.split('/');
      if (!/^run_[0-9a-f]+$/.test(directory) || !file || rest.length > 0 || file.startsWith('.')) continue;
      id = directory;
      mkdirSync(join(runs, directory), { recursive: true });
      writeFileSync(join(runs, directory, file), entry.data);
    }
    if (id) found.push({ name: artifact.name, id });
  }
  return found;
}
