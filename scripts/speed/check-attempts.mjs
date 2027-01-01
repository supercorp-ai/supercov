import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';

// stable_ids.rs ends each part with a zero byte, including the last one.
function id(prefix, ...parts) {
  return `${prefix}:${createHash('sha256').update(parts.join('\0') + '\0').digest('hex').slice(0, 24)}`;
}

// Canonical comparisons replace run and attempt IDs. Before that happens,
// make sure each saved attempt belongs to this run and to this test.
export function checkAttempts(evidence, run) {
  const seen = new Set();
  for (const [path, records] of Object.entries(evidence)) {
    if (!/^results\/\d+\/mcdc\.json$/.test(path)) continue;
    for (const result of records) {
      const { scope } = result;
      assert.ok(scope?.attemptId, `missing attempt in ${path}`);
      const { testId, workerId, retry, attemptId, testKey } = scope;
      assert.equal(scope.runId, run, `wrong run in ${path}`);
      assert.equal(testId, result.testId, `wrong test in ${path}`);
      assert.equal(retry, result.retry, `wrong retry in ${path}`);
      assert.ok(!seen.has(attemptId), `repeated attempt in ${path}`);
      seen.add(attemptId);

      // owned_evidence.rs stores the package in the worker field. Python
      // and Ruby keep their own test IDs, separate from the display name.
      const owner = /^(owned|python|ruby)-test:/.exec(testKey)?.[1]
        ?? /^(owned|python|ruby)-attempt:/.exec(attemptId)?.[1];
      if (owner) {
        const name = owner === 'owned' ? result.test : testId;
        if (owner === 'owned') assert.equal(testId, `${workerId}::${name}`, `wrong package or test in ${path}`);
        assert.equal(testKey, id(`${owner}-test`, workerId, name), `wrong test key in ${path}`);
        assert.equal(attemptId, id(`${owner}-attempt`, run, workerId, name, retry), `wrong attempt in ${path}`);
      } else if (testKey?.startsWith('owned-background:') || attemptId.startsWith('owned-background-attempt:')) {
        assert.equal(result.role, 'background', `wrong background role in ${path}`);
        assert.equal(workerId, 'background', `wrong background worker in ${path}`);
        assert.equal(retry, 0, `wrong background retry in ${path}`);
        assert.equal(testKey, id('owned-background', run), `wrong background key in ${path}`);
        assert.equal(attemptId, id('owned-background-attempt', run), `wrong background attempt in ${path}`);
      }
    }
  }
}
