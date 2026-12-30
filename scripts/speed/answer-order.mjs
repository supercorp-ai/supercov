// Scheduling can reorder independent records. Positions inside a record
// can carry meaning, even for an array of objects (conditions, witnesses)
// or strings (the lookup tables addressed by ~p and ~d in JavaScript).
const ordered = new Set(['conditions', 'values', 'witness', 'span', 'start', 'end']);

export function answerOrder(key, items) {
  if (items.length < 2 || ordered.has(key)) return items;
  // Keep scalar lists and tuples in their original order unless we know
  // they are independent hits. The outer list of tuples may still sort.
  if (key !== 'hits' && items.some((item) => item === null || typeof item !== 'object')) return items;
  return items.map((item) => [JSON.stringify(item), item])
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([, item]) => item);
}
