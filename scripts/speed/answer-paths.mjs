import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { basename } from 'node:path';

const workspace = /\/\.supercov\/workspaces\/[^"\s]*/g;

// JUnit can put a File argument in a parameterized test name. Keep the
// argument relative to the copied project, including spaces in the filename.
function junitFixture(value, project) {
  if (!value.includes('#[')) return value;
  const param = /#\[\d+\] /.exec(value);
  if (!param) return value;
  const at = param.index + param[0].length;
  const root = `${project}/.supercov/workspaces/workspace/${basename(project)}/`;
  if (!value.startsWith(root, at)) return value;
  return value.slice(0, at) + 'PROJECTWORKSPACE/' + value.slice(at + root.length);
}

export function answerPaths(value, project) {
  let text = junitFixture(value, project).replace(workspace, 'WORKSPACE').split(project).join('PROJECT');
  // PHPUnit data providers can name a fixture by its path with the
  // leading slash stripped. Keep its path inside the checkout and its
  // case number, including when a phase id embeds the test name.
  if (project.startsWith('/') && text.includes(' with data set "')) {
    text = text.replaceAll(` with data set "${project.slice(1)}/`, ' with data set "PROJECT_RELATIVE/');
  }
  return text;
}

// An owned test key includes the fixture name (owned_evidence.rs).
// Check it against the original name before changing the checkout path.
export function fixtureScope(scope, project) {
  const { testId, workerId, testKey } = scope;
  if (!testKey?.startsWith('owned-test:') || !testId) return scope;
  const prefix = workerId + '::';
  if (!testId.startsWith(prefix)) return scope;
  const name = testId.slice(prefix.length);
  const normalized = name.includes(' with data set "') ? answerPaths(name, project) : junitFixture(name, project);
  if (name === normalized) return scope;
  const key = test => 'owned-test:' + createHash('sha256')
    .update(workerId + '\0' + test + '\0').digest('hex').slice(0, 24);
  assert.equal(testKey, key(name), 'test key does not identify its fixture');
  return { ...scope, testKey: key(normalized) };
}

export function evidenceName(path) {
  // Entries named by a process or a random token are one group: their
  // records together, whoever wrote them.
  return path
    .replace(/^execution\.host\..*\.jsonl$/, 'execution.host.jsonl')
    .replace(/^server\/background\/process-.*\.jsonl$/, 'server/background/process.jsonl')
    .replace(/^playwright-(worker|status)-.*\.mcdc\.jsonl$/, 'playwright-$1.mcdc.jsonl')
    .replace(/^vitest-(worker|status)-.*\.mcdc\.jsonl$/, 'vitest-$1.mcdc.jsonl')
    .replace(/^node-test-process.*\.jsonl$/, 'node-test-process.jsonl')
    // atomic.cjs adds a random hex number and counter after the
    // process identity, which scrub has already replaced with PID.
    .replace(/^mocha-PID-[0-9a-f]{1,8}-[0-9a-z]+\.mcdc\.jsonl$/, 'mocha.mcdc.jsonl')
    .replace(/^node_test-.*\.mcdc\.jsonl$/, 'node_test.mcdc.jsonl');
}
