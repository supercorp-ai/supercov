import assert from 'node:assert/strict';
import { checkAttempts } from './check-attempts.mjs';

// Our pinned Dart commands run each file in declaration order. Files can
// run concurrently. Reserve literal titles before numbering repeated ones.
function named(file, tests) {
  const count = new Map();
  for (const { name } of tests) count.set(name, (count.get(name) ?? 0) + 1);
  const next = new Map();
  return tests.map(({ name, outcome }) => {
    if (count.get(name) === 1) return [file, name, outcome];
    let index = next.get(name) ?? 1;
    while (count.has(`${name} [${index}]`)) index++;
    next.set(name, index + 1);
    return [file, `${name} [${index}]`, outcome];
  });
}

function sorted(rows) {
  assert.ok(rows.length, 'no Dart tests');
  // JSON distinguishes commas in a path from commas in a title.
  return rows.map(row => JSON.stringify(row)).sort();
}

// Use package:test's structured events. Summary lines do not identify
// skipped tests, and a title or a skip reason may span several lines.
export function dartResults(stdout) {
  const suites = new Map();
  const active = new Map();
  let done = false;
  for (const line of stdout.trim().split(/\r?\n/)) {
    assert.ok(!done, 'output after Dart finished');
    const event = JSON.parse(line);
    if (event.type === 'suite') {
      const { id, path } = event.suite;
      assert.ok(path && !suites.has(id), 'invalid Dart suite');
      suites.set(id, { file: path, tests: [] });
    } else if (event.type === 'testStart') {
      const { id, suiteID, name } = event.test;
      assert.ok(!active.has(id) && suites.has(suiteID), 'invalid Dart test');
      active.set(id, { suiteID, name });
    } else if (event.type === 'testDone') {
      const test = active.get(event.testID);
      assert.ok(active.delete(event.testID), 'Dart test ended without a start');
      if (event.hidden || event.retried) continue;
      assert.equal(event.result, 'success', `Dart test failed: ${test.name}`);
      suites.get(test.suiteID).tests.push({ name: test.name, outcome: event.skipped ? 'skipped' : 'passed' });
    } else if (event.type === 'done') {
      assert.equal(event.success, true, 'Dart command failed');
      done = true;
    }
  }
  assert.ok(done && !active.size, 'incomplete Dart test report');
  return sorted([...suites.values()].flatMap(({ file, tests }) => named(file, tests)));
}

// Read each timed run's own records before its workspace is reused. Keep
// setup separate by role, even if a real test has the same name.
export function dartSaved(entries, run) {
  const evidence = {};
  const tests = [];
  for (const { path, bytes } of entries) {
    if (!/^results\/\d+\/mcdc\.json$/.test(path)) continue;
    assert.ok(!Object.hasOwn(evidence, path), `duplicate Dart record ${path}`);
    const result = JSON.parse(bytes.toString());
    evidence[path] = [result];
    if (result.role === 'setup') continue;
    assert.equal(result.role, 'test');
    assert.equal(result.testFile, result.scope.workerId);
    tests.push([result.testFile, result.test, result.status]);
  }
  checkAttempts(evidence, run);
  return sorted(tests);
}
