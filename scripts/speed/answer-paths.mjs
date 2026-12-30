import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';

const workspace = /\/\.supercov\/workspaces\/[^"\s]*/g;

export function answerPaths(value, project) {
  let text = value.replace(workspace, 'WORKSPACE').split(project).join('PROJECT');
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
  if (!testKey?.startsWith('owned-test:') || !testId?.includes(' with data set "')) return scope;
  const prefix = workerId + '::';
  if (!testId.startsWith(prefix)) return scope;
  const name = testId.slice(prefix.length);
  const normalized = answerPaths(name, project);
  if (name === normalized) return scope;
  const key = test => 'owned-test:' + createHash('sha256')
    .update(workerId + '\0' + test + '\0').digest('hex').slice(0, 24);
  assert.equal(testKey, key(name), 'test key does not identify its fixture');
  return { ...scope, testKey: key(normalized) };
}
