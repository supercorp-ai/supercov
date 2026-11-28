// Changelog fragments assembled at a release: each kind's bullets under one
// heading, "Unreleased" first, and the older sections left as they were.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { assemble, checkChange, isReleasePullRequest, readFragments } from '../../scripts/changelog.mjs';
import { releaseNotes } from '../../scripts/release-notes.mjs';

const changelog = `# Changelog

## Unreleased

**Fixed**

- An older fix.

**Changed**

- One change.

**Changed**

- A second change, under a heading added again.

## 4.29.12

**Fixed**

- Last release's fix.
`;

const fragments = [
  { kind: 'added', name: 'a.md', bullets: '- A new thing.' },
  { kind: 'fixed', name: 'b.md', bullets: '- A fragment fix.' },
  { kind: 'fixed', name: 'c.md', bullets: '- Another fragment fix,\n  over two lines.' },
];

test('a release makes "Unreleased" and the fragments its section, one heading per kind', () => {
  const released = assemble(changelog, '4.30.0', fragments);
  assert.equal(released.includes('## Unreleased'), false);
  assert.equal(releaseNotes('4.30.0', released), [
    '**Fixed**', '', '- An older fix.', '- A fragment fix.', '- Another fragment fix,\n  over two lines.', '',
    '**Changed**', '', '- One change.', '- A second change, under a heading added again.', '',
    '**Added**', '', '- A new thing.',
  ].join('\n'));
  // The older sections are left as they were.
  assert.equal(releaseNotes('4.29.12', released), "**Fixed**\n\n- Last release's fix.");
});

test('with no "Unreleased" section, the fragments alone make the release, above the last one', () => {
  const plain = changelog.replace(/## Unreleased[\s\S]*?(?=## 4\.29\.12)/u, '');
  const released = assemble(plain, '4.30.0', fragments.slice(0, 1));
  assert.ok(released.indexOf('## 4.30.0') < released.indexOf('## 4.29.12'));
  assert.equal(releaseNotes('4.30.0', released), '**Added**\n\n- A new thing.');
});

test('fragments are read by kind, in name order, and an empty or unknown one is left out', () => {
  const directory = mkdtempSync(join(tmpdir(), 'changelog-'));
  try {
    mkdirSync(join(directory, 'fixed'));
    mkdirSync(join(directory, 'added'));
    mkdirSync(join(directory, 'misc'));
    writeFileSync(join(directory, 'fixed', 'b.md'), '- B.\n');
    writeFileSync(join(directory, 'fixed', 'a.md'), '- A.\r\n');
    writeFileSync(join(directory, 'added', 'empty.md'), '\n');
    writeFileSync(join(directory, 'misc', 'x.md'), '- Not a kind.\n');
    writeFileSync(join(directory, 'README.md'), '# not a fragment\n');
    assert.deepEqual(readFragments(directory), [
      { kind: 'fixed', name: 'a.md', bullets: '- A.' },
      { kind: 'fixed', name: 'b.md', bullets: '- B.' },
    ]);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('a pull request that is not a release may not edit CHANGELOG.md', () => {
  const read = () => '- An entry.\n';
  assert.equal(checkChange({ paths: ['src/a.rs', 'CHANGELOG.md'], release: false, read }).length, 1);
  assert.deepEqual(checkChange({ paths: ['src/a.rs', 'CHANGELOG.md'], release: true, read }), []);
  assert.deepEqual(checkChange({ paths: ['src/a.rs', 'changelog.d/fixed/a.md'], release: false, read }), []);
});

test('a fragment has a known kind and a bullet', () => {
  const texts = {
    'changelog.d/fixed/ok.md': '- A fix.\n',
    'changelog.d/fixes/wrong-kind.md': '- A fix.\n',
    'changelog.d/fixed/no-bullet.md': 'A fix without a bullet.\n',
    'changelog.d/added/nested/deep.md': '- Too deep.\n',
    'changelog.d/README.md': 'How to write one.\n',
  };
  const read = (path) => texts[path] ?? null;
  const problems = checkChange({ paths: Object.keys(texts), release: false, read });
  assert.equal(problems.length, 3);
  assert.ok(problems.some((problem) => problem.startsWith('changelog.d/fixes/wrong-kind.md')));
  assert.ok(problems.some((problem) => problem.startsWith('changelog.d/fixed/no-bullet.md')));
  assert.ok(problems.some((problem) => problem.startsWith('changelog.d/added/nested/deep.md')));
  // A release deletes its fragments: a deleted one is not checked.
  assert.deepEqual(checkChange({ paths: ['changelog.d/fixed/gone.md'], release: true, read: () => null }), []);
});

test('a release pull request is told by its title or branch', () => {
  assert.equal(isReleasePullRequest({ title: 'Release 4.30.0', branch: 'feat/x' }), true);
  assert.equal(isReleasePullRequest({ title: 'Faster merge', branch: 'release/4.30.0' }), true);
  assert.equal(isReleasePullRequest({ title: 'Release notes wording', branch: 'docs/notes' }), false);
});
