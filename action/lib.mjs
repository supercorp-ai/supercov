// What the action does that needs no runner: choosing a native package, reading it out of an npm
// archive, and writing the comment. `main.mjs` does the rest.
import { createHash } from 'node:crypto';
import { deflateRawSync, gunzipSync, inflateRawSync } from 'node:zlib';

/// The native package for a machine, from `npm/native-targets.json`.
export function nativeTarget(targets, { platform, arch, libc }) {
  const found = targets.find(
    (target) => target.platform === platform && target.arch === arch && (target.libc ?? libc) === libc,
  );
  if (!found) throw new Error(`no Supercov release is built for ${platform}/${arch}${platform === 'linux' ? `/${libc}` : ''}`);
  return found;
}

/// Refuses an archive whose digest is not the one the registry lists for it.
export function verify(archive, integrity) {
  const [algorithm, expected] = integrity.split('-', 2);
  const actual = createHash(algorithm).update(archive).digest('base64');
  if (actual !== expected) throw new Error(`the downloaded archive does not match its ${algorithm} digest`);
}

/// One file out of a gzipped tar archive. npm archives hold plain ustar entries.
export function unpack(archive, name) {
  const tar = gunzipSync(archive);
  for (let offset = 0; offset + 512 <= tar.length; ) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) break;
    const text = (from, to) => header.subarray(from, to).toString('utf8').replace(/\0.*$/s, '');
    const prefix = text(345, 500);
    const path = prefix ? `${prefix}/${text(0, 100)}` : text(0, 100);
    const size = Number.parseInt(text(124, 136).trim() || '0', 8);
    const type = text(156, 157);
    if ((type === '0' || type === '') && path === name) return tar.subarray(offset + 512, offset + 512 + size);
    offset += 512 + Math.ceil(size / 512) * 512;
  }
  throw new Error(`the archive holds no ${name}`);
}

/// Consecutive lines as inclusive ranges.
export function ranges(lines) {
  const out = [];
  for (const line of lines) {
    const last = out.at(-1);
    if (last && last[1] + 1 === line) last[1] = line;
    else out.push([line, line]);
  }
  return out;
}

/// A percentage as the CLI prints it: two decimals, never rounded up to 100.
export function percentage(covered, total) {
  if (!total) return 'n/a';
  const hundredths = Math.floor((covered * 10000) / total);
  return `${(hundredths / 100).toFixed(2)}%`;
}

const count = (covered, total) => `${percentage(covered, total)} (${covered} of ${total})`;
/// A kind the run left out (`--metric`) has no number: not measured.
const measuredCount = (summary, kind, covered, total) =>
  (summary.notMeasured ?? []).includes(kind) ? 'not measured' : count(covered, total);

/// The `metric` input, one coverage kind a line, as the `--metric` options of
/// the measured run. A line that is no plain name is refused here, before a
/// shell reads it; the CLI refuses a name that is no kind.
export function metricOptions(value) {
  const names = value.split('\n').map((line) => line.trim()).filter((line) => line !== '');
  for (const name of names) {
    if (!/^[a-z]+$/.test(name)) throw new Error(`metric: ${JSON.stringify(name)} is no coverage kind; give one kind a line, such as lines or branches`);
  }
  return names.map((name) => `--metric ${name} `).join('');
}

/// The hidden first line that lets a later run find its own comment.
export const marker = (title) => `<!-- supercov-coverage-comment: ${title} -->`;

const inline = (text) => `\`${String(text).replaceAll('`', '')}\``;

/// Where the comment's reader learns what wrote it, and how to add it to their own repository.
export const HOME = 'https://supercov.com/docs/github-action';

const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;

/// What a test still needs on each changed line, from the files `supercov runs <id> gaps --diff
/// <base> --json` lists: each line no test ran, and each line a test ran part of with what it
/// lacks. `read` gives a file's text, for the line itself; the run's own word on it otherwise.
export function changedNeeds(gaps, read = () => undefined) {
  return (gaps ?? []).flatMap((detail) => {
    const text = read(detail.file)?.split('\n');
    return detail.gapLines
      .map((gap) => ({
        file: detail.file,
        line: gap.line,
        state: gap.state,
        source: text?.[gap.line - 1]?.trim() || gap.source,
        needs: gap.state === 'missing' ? [] : [...new Set(gap.obligations.map(obligationNeed))],
      }))
      // A line that ran, and whose only gap is outside measurement, leaves nothing for a test to do.
      .filter((need) => need.state === 'missing' || need.needs.length > 0);
  });
}

/// What no test did for one obligation, as `supercov runs <id> file` says it in short.
function obligationNeed(obligation) {
  switch (obligation.kind) {
    case 'line':
      return 'line not executed';
    case 'statement':
      return 'statement not executed';
    case 'function':
      return 'function not called';
    case 'branch':
      return obligation.missing === 'true' || obligation.missing === 'false'
        ? `decision never ${obligation.missing}`
        : `branch outcome not observed: ${obligation.missing}`;
    default:
      return `needs ${obligation.needs}`;
  }
}

/// One item of the checklist: where, what is left there, and the line itself.
function needItem(need, links) {
  const where = `${need.file}:${need.line}`;
  const address = links?.(need.file, need.line, need.line);
  const label = address ? `[${inline(where)}](${address})` : inline(where);
  const what = need.state === 'missing' ? ['not run by any test', ...need.needs] : ['partly run', ...need.needs];
  const source = need.source ? `: ${inline(need.source)}` : '';
  return `- [ ] ${label} ${what.join('; ')}${source}`;
}

/// The comment, which is also the job summary.
///
/// `links` turns a file and a range into an address, or is absent where there is no commit to
/// point at. `base` is the commit the change is measured from, for the command that lists the rest.
export function comment({ title, command, origin, version, failed, summary, changed, changedError, servers = [], floors = [], links, base, limit = 20 }) {
  const lines = [marker(title), `### ${title}`, ''];
  if (failed !== undefined) {
    lines.push(`The test command ${inline(command)} failed (exit ${failed}), so there is no coverage to report for this commit.`);
  } else {
    measured(lines, { summary, changed, changedError, links, base, limit });
    // A file is not run at all only where no run measured it: the browser
    // run does not measure the server its tests drove, which has a run of
    // its own.
    const missing = [changed, ...servers.map((server) => server.changed)]
      .filter(Boolean)
      .map((each) => new Set(each.unmeasuredFiles))
      .reduce((all, each) => (all ? new Set([...all].filter((file) => each.has(file))) : each), undefined);
    if (missing?.size) {
      lines.push('', `Changed, and not run by the test command at all: ${[...missing].map(inline).join(', ')}`);
    }
    for (const server of servers) {
      lines.push('', `#### ${server.language} server`, '');
      measured(lines, { ...server, links, base, limit });
    }
    for (const floor of floors) lines.push('', `**Below the floor:** ${floor}`);
  }
  lines.push('', footer(version, origin ?? `running ${inline(command)}`));
  return `${lines.join('\n')}\n`;
}

/// The line under every report: what wrote it, and where to add it.
export const footer = (version, what) =>
  `<sub>Measured by <a href="${HOME}">Supercov</a> ${version} ${what} · <a href="${HOME}">Add it to your repository</a></sub>`;

/// One run's changed lines: how many need a test and the checklist of them, then the run's totals.
function measured(lines, { summary, changed, changedError, links, base, limit }) {
  const coverage = summary.coverage;
  if (changed) {
    const left = changed.needs;
    if (changed.eligible === 0) {
      lines.push('**Changed lines:** nothing executable changed.');
    } else if (left.length === 0) {
      lines.push(`**Every changed line is tested:** all ${plural(changed.eligible, 'changed line', 'changed lines')} ran in a test, every branch and condition on them included.`);
    } else {
      lines.push(
        `**${plural(left.length, 'changed line needs a test', 'changed lines need a test')}.** ${changed.covered} of ${changed.eligible} changed lines ran in a test (${percentage(changed.covered, changed.eligible)}).`,
        '',
      );
      for (const need of left.slice(0, limit)) lines.push(needItem(need, links));
      if (left.length > limit) {
        const rest = `npx supercov runs latest gaps --diff ${base ? base.slice(0, 12) : '<base>'}`;
        lines.push('', `${plural(left.length - limit, 'more line', 'more lines')}: ${inline(rest)} lists every one.`);
      }
    }
    lines.push('');
  } else if (changedError) {
    lines.push(`Changed lines could not be read: ${changedError}`, '');
  }
  lines.push('| Lines | Branches | MC/DC | Tests |', '| --- | --- | --- | --- |');
  lines.push(
    `| ${count(coverage.lines.covered, coverage.lines.total)} | ${measuredCount(summary, 'branches', coverage.branches.covered, coverage.branches.total)} | ${measuredCount(summary, 'mcdc', coverage.coveredConditions, coverage.conditions)} | ${summary.tests} |`,
  );
}

const property = (value) =>
  value.replaceAll('%', '%25').replaceAll('\r', '%0D').replaceAll('\n', '%0A').replaceAll(':', '%3A').replaceAll(',', '%2C');
const message = (value) => value.replaceAll('%', '%25').replaceAll('\r', '%0D').replaceAll('\n', '%0A');

/// A workflow command that marks lines in the pull request's diff.
export function annotation(file, start, end) {
  const where = start === end ? `line ${start}` : `lines ${start} to ${end}`;
  return `::warning file=${property(file)},line=${start},endLine=${end},title=Not covered::Changed ${where} not run by any test.`;
}

/// A changed line a test ran without all of it, marked with what is left.
export function partAnnotation(file, line, needs) {
  return `::warning file=${property(file)},line=${line},endLine=${line},title=Partly tested::Changed line ${line}: ${message(needs.join('; '))}.`;
}

/// The annotations for what a test still needs: adjacent lines no test ran as one range, and each
/// line a test ran part of on its own, at most `limit` of them.
export function needAnnotations(left, inRepository, limit = 30) {
  const out = [];
  const byFile = Map.groupBy(left, (need) => need.file);
  for (const [file, needs] of byFile) {
    const missing = needs.filter((need) => need.state === 'missing').map((need) => need.line);
    for (const [start, end] of ranges(missing)) out.push(annotation(inRepository(file), start, end));
    for (const need of needs.filter((each) => each.state !== 'missing')) out.push(partAnnotation(inRepository(file), need.line, need.needs));
  }
  return out.slice(0, limit);
}

/// An input as the runner passes it: `INPUT_` and the name in capitals.
export function input(environment, name, fallback = '') {
  const value = environment[`INPUT_${name.toUpperCase()}`];
  return value === undefined || value.trim() === '' ? fallback : value.trim();
}

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(data) {
  let c = 0xffffffff;
  for (const byte of data) c = CRC_TABLE[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/// A zip archive of the entries, each `{ name, data }`, deflated: what an artifact holds.
export function zip(entries) {
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const { name, data } of entries) {
    const path = Buffer.from(name, 'utf8');
    const packed = deflateRawSync(data);
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6);
    local.writeUInt16LE(8, 8);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(packed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(path.length, 26);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(packed.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(path.length, 28);
    central.writeUInt32LE(offset, 42);
    locals.push(local, path, packed);
    centrals.push(central, path);
    offset += local.length + path.length + packed.length;
  }
  const directory = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, directory, end]);
}

/// The files of a zip archive, by its central directory: stored and deflated entries.
export function unzip(archive) {
  let end = archive.length - 22;
  while (end >= 0 && archive.readUInt32LE(end) !== 0x06054b50) end -= 1;
  if (end < 0) throw new Error('the artifact is no zip archive');
  const count = archive.readUInt16LE(end + 10);
  let at = archive.readUInt32LE(end + 16);
  const out = [];
  for (let n = 0; n < count; n += 1) {
    if (archive.readUInt32LE(at) !== 0x02014b50) throw new Error('the artifact\'s zip directory is damaged');
    const method = archive.readUInt16LE(at + 10);
    const packedSize = archive.readUInt32LE(at + 20);
    const nameLength = archive.readUInt16LE(at + 28);
    const extraLength = archive.readUInt16LE(at + 30);
    const commentLength = archive.readUInt16LE(at + 32);
    const local = archive.readUInt32LE(at + 42);
    const name = archive.subarray(at + 46, at + 46 + nameLength).toString('utf8');
    const start = local + 30 + archive.readUInt16LE(local + 26) + archive.readUInt16LE(local + 28);
    const packed = archive.subarray(start, start + packedSize);
    if (!name.endsWith('/')) {
      if (method !== 0 && method !== 8) throw new Error(`${name}: zip method ${method} is not read`);
      out.push({ name, data: method === 8 ? inflateRawSync(packed) : Buffer.from(packed) });
    }
    at += 46 + nameLength + extraLength + commentLength;
  }
  return out;
}

/// The workflow run and job the artifact service knows this job by, from the runtime token's scope.
export function backendIds(token) {
  const payload = JSON.parse(Buffer.from(token.split('.')[1], 'base64url').toString('utf8'));
  for (const scope of String(payload.scp ?? '').split(' ')) {
    const [kind, workflowRunBackendId, workflowJobRunBackendId] = scope.split(':');
    if (kind === 'Actions.Results' && workflowRunBackendId && workflowJobRunBackendId) return { workflowRunBackendId, workflowJobRunBackendId };
  }
  throw new Error('the runtime token names no workflow run for artifacts');
}

/// A mutation score, a fraction, as a percentage with two decimals, never rounded up; empty where
/// no mutant ran.
export function mutationScore(fraction) {
  if (typeof fraction !== 'number') return '';
  return (Math.floor(fraction * 10000) / 100).toFixed(2);
}

/// Each mutant the tests let survive, marked on its line in the pull request's diff, at most
/// `limit` of them.
export function mutantAnnotations(survivors, inRepository, limit = 30) {
  return survivors.slice(0, limit).flatMap((survivor) => {
    const at = String(survivor.place ?? '').lastIndexOf(':');
    if (at < 0) return [];
    const file = survivor.place.slice(0, at);
    const line = Number(survivor.place.slice(at + 1));
    if (!Number.isInteger(line)) return [];
    return [`::warning file=${property(inRepository(file))},line=${line},endLine=${line},title=Mutant survived::${message(`No test fails when ${survivor.change}.`)}`];
  });
}
