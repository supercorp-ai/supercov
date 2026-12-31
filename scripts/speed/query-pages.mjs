import assert from 'node:assert/strict';

// The CLI caps a JSON reply by bytes, even with --limit 0. Read by
// the offset in each reply, since the number of items can vary.
export function allPages(field, query) {
  const first = query(0);
  if (!first.pagination) return first;
  const { total } = first.pagination;
  const items = [];
  let page = first;
  for (;;) {
    assert.equal(page.pagination.offset, items.length);
    assert.equal(page.pagination.total, total);
    assert.equal(page.pagination.returned, page.data[field].length);
    for (const item of page.data[field]) items.push(item);
    if (!page.pagination.hasMore) break;
    assert.ok(page.pagination.returned > 0);
    assert.equal(page.pagination.nextOffset, items.length);
    page = query(page.pagination.nextOffset);
  }
  assert.equal(items.length, total);
  assert.equal(new Set(items.map(item => item.id)).size, total);
  return {
    ...first,
    data: { ...first.data, [field]: items },
    pagination: { offset: 0, limit: total, returned: total, total, hasMore: false },
  };
}
