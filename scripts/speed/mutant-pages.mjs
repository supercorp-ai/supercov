import assert from 'node:assert/strict';

// The CLI caps a JSON reply by bytes, even with --limit 0. Timing fields
// can move a mutant to another page between otherwise identical runs.
export function allMutants(query) {
  const args = ['mutants', '--limit', '0'];
  const first = query(args);
  if (!first.pagination) return first;
  const { total } = first.pagination;
  const mutants = [];
  let page = first;
  for (;;) {
    assert.equal(page.pagination.offset, mutants.length);
    assert.equal(page.pagination.total, total);
    assert.equal(page.pagination.returned, page.data.mutants.length);
    for (const mutant of page.data.mutants) mutants.push(mutant);
    if (!page.pagination.hasMore) break;
    assert.ok(page.pagination.returned > 0);
    assert.equal(page.pagination.nextOffset, mutants.length);
    page = query([...args, '--offset', String(page.pagination.nextOffset)]);
  }
  assert.equal(mutants.length, total);
  assert.equal(new Set(mutants.map(m => m.id)).size, total);
  return {
    ...first,
    data: { ...first.data, mutants },
    pagination: { offset: 0, limit: total, returned: total, total, hasMore: false },
  };
}
