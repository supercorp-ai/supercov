import assert from 'node:assert/strict';
import { stripVTControlCharacters } from 'node:util';

export const urlSuite = (project) => project === 'rust-url' || project === 'rust-url-tarpaulin';

// Libtest runs cases concurrently. Two binaries can also have the same test
// name. Preserve the groups, even if Cargo starts them in a different order.
function sorted(groups) {
  return groups.map((group) => JSON.stringify(group.sort())).sort();
}

export function rustGroups(log, titles = false) {
  const groups = [];
  let cases = [];
  let skipped = 0;
  for (const line of stripVTControlCharacters(log).split(/\r?\n/)) {
    if (line.startsWith('test result:')) {
      const totals = /^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; 0 filtered out\b/.exec(line);
      if (!totals || Number(totals[1]) !== cases.length - skipped || Number(totals[2]) !== skipped) return;
      // Older versions also printed an empty libtest summary for url_wpt.
      if (cases.length) groups.push(cases);
      cases = [];
      skipped = 0;
    } else if (line.startsWith('test ') && line.includes(' ... ')) {
      const result = /^test (.+) \.\.\. (ok|ignored(?:, .*)?)$/.exec(line);
      if (!result) return;
      const name = titles ? result[1].replace(/ - should panic$/, '') : result[1];
      const passed = result[2] === 'ok';
      if (!passed) skipped++;
      cases.push([name, passed ? 'passed' : 'skipped']);
    }
  }
  if (!cases.length && groups.length) return sorted(groups);
}

// The test index includes the binary's source path. Libtest prints only the
// name, so compare groups here and keep the full IDs for cross-run checks.
export function rustSaved(project, log, tests) {
  const files = new Map();
  const ids = new Set();
  const custom = [];
  for (const { id, name, outcome, provenance } of tests) {
    assert.ok(id && id === name && !ids.has(id), 'missing, inconsistent or duplicate Rust test ID');
    ids.add(id);
    if (provenance.runner === 'rust-custom') {
      custom.push([id, outcome]);
      continue;
    }
    assert.equal(provenance.runner, 'rust-libtest');
    const split = id.indexOf('::');
    assert.ok(split > 0 && split + 2 < id.length, 'missing Rust test file or name');
    const file = id.slice(0, split);
    if (!files.has(file)) files.set(file, []);
    files.get(file).push([id.slice(split + 2), outcome]);
  }
  assert.deepEqual(custom, urlSuite(project) ? [['url/tests/wpt.rs::url_wpt', 'passed']] : []);
  assert.deepEqual(sorted([...files.values()]), rustGroups(log, true), 'saved Rust tests differ from libtest');
  return tests.map(({ id, outcome }) => [id, outcome]).sort();
}
