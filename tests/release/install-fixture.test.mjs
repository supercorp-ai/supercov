import assert from 'node:assert/strict';
import { test } from 'node:test';
import { installFixture } from '../../scripts/install-fixture.mjs';

const ok = { status: 0 };
const outage = { status: 1, stderr: 'npm error code ECONNRESET' };

function attempts(t, ...results) {
  const before = process.env.GITHUB_ACTIONS;
  process.env.GITHUB_ACTIONS = 'true';
  t.after(() => {
    if (before === undefined) delete process.env.GITHUB_ACTIONS;
    else process.env.GITHUB_ACTIONS = before;
  });
  t.mock.method(console, 'warn', () => {});
  const calls = [];
  const install = () => installFixture('shop', ['tap@16'], (cmd, args, options) => {
    assert.equal(options.cwd, 'shop');
    calls.push([cmd, ...args]);
    return results.shift();
  });
  return { calls, install };
}

test('a successful fixture install makes one request with errors visible', (t) => {
  const { calls, install } = attempts(t, ok);
  install();
  assert.equal(calls.length, 1);
  assert.ok(calls[0].includes('--loglevel=error'));
  assert.ok(calls[0].includes('tap@16'));
});

test('a download failure locks the same packages before invoking the CI mirror fallback', (t) => {
  const { calls, install } = attempts(t, outage, ok, ok);
  install();
  assert.equal(calls.length, 3);
  assert.ok(calls[1].includes('--package-lock-only'));
  assert.ok(calls[1].includes('--ignore-scripts'));
  assert.ok(calls[1].includes('tap@16'));
  assert.equal(calls[2][0], 'bash');
  assert.match(calls[2][1], /npm-ci\.sh$/u);
});

test('a failed resolution never reaches a mirror', (t) => {
  const { calls, install } = attempts(t, outage, { status: 1, stderr: 'npm error code ERESOLVE' });
  assert.throws(install, /ERESOLVE/u);
  assert.equal(calls.length, 2);
});

test('a missing version fails immediately with the original error', (t) => {
  const stderr = 'npm error code ETARGET\nnpm error notarget No matching version found for @babel/helpers@^7.29.20.';
  const { calls, install } = attempts(t, { status: 1, stderr });
  assert.throws(install, (error) => error.message.includes(stderr));
  assert.equal(calls.length, 1);
});

test('failure after the mirror attempts still fails the fixture', (t) => {
  const { install } = attempts(t, outage, ok, { status: 1 });
  assert.throws(install, /tap@16 failed/u);
});
