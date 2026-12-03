#!/usr/bin/env node
// Changelog fragments: each pull request adds its own file under
// changelog.d/<kind>/ instead of editing CHANGELOG.md, so two pull requests
// never change the same lines and the merge queue never drops one for a
// conflict under "Unreleased". A release assembles them.
//
//   node scripts/changelog.mjs preview
//     Prints "Unreleased" as it would read with every fragment in it.
//   node scripts/changelog.mjs release <version>
//     Writes "## <version>" into CHANGELOG.md from "## Unreleased" (if any)
//     and every fragment, each kind's bullets under one heading, and deletes
//     the fragments. Run in the release pull request.
//   node scripts/changelog.mjs check   (CI, with BASE, TITLE and BRANCH)
//     Fails a pull request that edits CHANGELOG.md without being a release,
//     or adds a fragment of an unknown kind or without a bullet.
//
// A fragment is changelog.d/<kind>/<any-name>.md holding one or more `- `
// bullets, as they would read in CHANGELOG.md. <kind> is one of KINDS.
import { existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const repository = resolve(import.meta.dirname, '..');
const FRAGMENTS = join(repository, 'changelog.d');
// The headings a release's notes use, in the order they are printed.
export const KINDS = { added: 'Added', changed: 'Changed', fixed: 'Fixed', removed: 'Removed' };

/** Every fragment: [{kind, name, bullets}], in name order within each kind. */
export function readFragments(directory = FRAGMENTS) {
  const fragments = [];
  for (const kind of Object.keys(KINDS)) {
    const folder = join(directory, kind);
    if (!existsSync(folder)) continue;
    for (const name of readdirSync(folder).filter((file) => file.endsWith('.md')).sort()) {
      const bullets = readFileSync(join(folder, name), 'utf8').replace(/\r\n?/g, '\n').trim();
      if (bullets !== '') fragments.push({ kind, name, bullets });
    }
  }
  return fragments;
}

/**
 * The changelog with "## Unreleased" and the fragments made into one
 * section, headed `## <heading>`: each kind's bullets under one `**Kind**`,
 * the section's own first, then the fragments'. A kind the section names
 * twice (two pull requests each adding the heading) is merged into one.
 */
export function assemble(changelog, heading, fragments) {
  const lines = changelog.replace(/\r\n?/g, '\n').split('\n');
  const start = lines.findIndex((line) => line.trim() === '## Unreleased');
  let before;
  let section = [];
  let after;
  if (start === -1) {
    const first = lines.findIndex((line) => line.startsWith('## '));
    before = first === -1 ? lines : lines.slice(0, first);
    after = first === -1 ? [] : lines.slice(first);
  } else {
    const rest = lines.slice(start + 1);
    const end = rest.findIndex((line) => line.startsWith('## '));
    before = lines.slice(0, start);
    section = end === -1 ? rest : rest.slice(0, end);
    after = end === -1 ? [] : rest.slice(end);
  }
  // The section's bullets by kind, in the order its headings came; text
  // before any heading stays first.
  const order = [];
  const byKind = new Map();
  let current = '';
  for (const line of section) {
    const named = /^\*\*(.+)\*\*\s*$/u.exec(line.trim());
    if (named) {
      current = named[1];
      if (!byKind.has(current)) {
        byKind.set(current, []);
        order.push(current);
      }
      continue;
    }
    if (!byKind.has(current)) {
      byKind.set(current, []);
      order.push(current);
    }
    byKind.get(current).push(line);
  }
  for (const fragment of fragments) {
    const title = KINDS[fragment.kind];
    if (!byKind.has(title)) {
      byKind.set(title, []);
      order.push(title);
    }
    byKind.get(title).push(fragment.bullets);
  }
  const body = [];
  for (const title of order) {
    // One list per kind: bullets (and their indented continuation lines)
    // with no blank line between them.
    const text = byKind.get(title).join('\n').split('\n').filter((line) => line.trim() !== '').join('\n');
    if (text === '') continue;
    if (title !== '') body.push(`**${title}**`, '');
    body.push(text, '');
  }
  const out = [...before];
  while (out.length > 0 && out[out.length - 1].trim() === '') out.pop();
  out.push('', `## ${heading}`, '', ...body);
  if (after.length > 0) out.push(...after);
  return `${out.join('\n').replace(/\n{3,}/gu, '\n\n').trimEnd()}\n`;
}

/**
 * What is wrong with a pull request's changelog, from the paths it changes
 * (with `read` giving a changed path's text): an edit to CHANGELOG.md
 * outside a release, or a fragment of an unknown kind or with no bullet.
 * An empty list means nothing is wrong.
 */
export function checkChange({ paths, release, read }) {
  const problems = [];
  if (!release && paths.includes('CHANGELOG.md')) {
    problems.push(
      'CHANGELOG.md is edited only by a release. Put this pull request\'s entry in a new file ' +
        'changelog.d/<added|changed|fixed|removed>/<short-name>.md instead (changelog.d/README.md): ' +
        'edits under "Unreleased" conflict with every other pull request in the merge queue.',
    );
  }
  for (const path of paths) {
    const parts = path.split('/');
    if (parts[0] !== 'changelog.d' || path === 'changelog.d/README.md') continue;
    const text = read(path);
    if (text === null) continue; // deleted, as a release does
    if (parts.length !== 3 || !(parts[1] in KINDS) || !parts[2].endsWith('.md')) {
      problems.push(`${path}: a fragment is changelog.d/<${Object.keys(KINDS).join('|')}>/<name>.md.`);
      continue;
    }
    if (!/^- \S/mu.test(text)) problems.push(`${path}: a fragment holds one or more "- " bullets.`);
  }
  return problems;
}

/** A release pull request, as ci.yml's `release` job tells one. */
export function isReleasePullRequest({ title, branch }) {
  return /^Release \d+\.\d+\.\d+/u.test(title ?? '') || (branch ?? '').startsWith('release/');
}

if (process.argv[1] === new URL(import.meta.url).pathname) {
  const [command, version] = process.argv.slice(2);
  if (command === 'check') {
    // In a pull request's CI: BASE is the base commit, TITLE and BRANCH the
    // pull request's.
    const { execFileSync } = await import('node:child_process');
    const git = (...args) => execFileSync('git', args, { cwd: repository, encoding: 'utf8' });
    const base = process.env.BASE;
    if (!base) {
      console.error('changelog.mjs check needs BASE, the pull request\'s base commit');
      process.exit(2);
    }
    const mergeBase = git('merge-base', base, 'HEAD').trim();
    const paths = git('diff', '--name-only', `${mergeBase}...HEAD`).split('\n').filter(Boolean);
    const problems = checkChange({
      paths,
      release: isReleasePullRequest({ title: process.env.TITLE, branch: process.env.BRANCH }),
      read: (path) => (existsSync(join(repository, path)) ? readFileSync(join(repository, path), 'utf8') : null),
    });
    for (const problem of problems) console.error(`::error::${problem}`);
    process.exit(problems.length === 0 ? 0 : 1);
  }
  const path = join(repository, 'CHANGELOG.md');
  const fragments = readFragments();
  if (command === 'preview') {
    const text = assemble(readFileSync(path, 'utf8'), 'Unreleased', fragments);
    const start = text.indexOf('## Unreleased');
    const end = text.indexOf('\n## ', start + 1);
    process.stdout.write(`${text.slice(start, end === -1 ? undefined : end).trim()}\n`);
  } else if (command === 'release' && version) {
    writeFileSync(path, assemble(readFileSync(path, 'utf8'), version, fragments));
    for (const fragment of fragments) rmSync(join(FRAGMENTS, fragment.kind, fragment.name));
    console.log(`CHANGELOG.md: ## ${version} from "Unreleased" and ${fragments.length} fragment(s), which are removed`);
  } else {
    console.error('usage: changelog.mjs preview | release <version> | check');
    process.exit(2);
  }
}
