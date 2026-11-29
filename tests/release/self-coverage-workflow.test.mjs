// Self Coverage's jobs state their conditions in full. A job's `if` without
// a status function is `success() && ...`, false when any earlier job in the
// chain was skipped: `due` is skipped on every event but a schedule, and from
// #400 every measurement a pull request, the merge queue or a run by hand
// asked for was skipped after the plan, and passed having measured nothing.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import test from 'node:test';

const workflow = readFileSync(resolve(import.meta.dirname, '../../.github/workflows/self-coverage.yml'), 'utf8');

/** Each job's lines, by name: the two-space keys under `jobs:`. */
function jobs(text) {
  const lines = text.slice(text.indexOf('\njobs:\n')).split('\n').slice(2);
  const found = new Map();
  let current = null;
  for (const line of lines) {
    const named = /^ {2}([a-z][a-z-]*):\s*$/u.exec(line);
    if (named) {
      current = named[1];
      found.set(current, []);
    } else if (current && /^\S/u.test(line)) {
      break;
    } else if (current) {
      found.get(current).push(line);
    }
  }
  return found;
}

test('every job after `due` states its condition in full, so a skipped `due` skips nothing', () => {
  const all = jobs(workflow);
  assert.ok(all.has('due') && all.has('plan') && all.has('measure') && all.has('merge'), [...all.keys()].join(', '));
  for (const [name, lines] of all) {
    if (name === 'due') continue;
    const condition = lines.find((line) => /^ {4}if:/u.test(line));
    assert.ok(condition, `job ${name} has no if: it would be skipped whenever \`due\` is`);
    assert.match(condition, /^ {4}if: \$\{\{ !cancelled\(\)/u, `job ${name}: ${condition.trim()}`);
  }
});

test('a measurement the plan asked for that was not made fails the run', () => {
  const measured = jobs(workflow).get('measured');
  assert.ok(measured, 'no `measured` job');
  const text = measured.join('\n');
  assert.match(text, /needs: \[plan, merge\]/u);
  assert.match(text, /measure\.run/u);
  assert.match(text, /\[ "\$MERGED" = success \] \|\| \{/u);
});
