// The complete answer for Vue exceeds V8's limit for a single string.
// Keep JSON.stringify(value, null, 1)'s bytes, including the indentation,
// but serialize the views, evidence files and their records separately.
export function* answerChunks(answers) {
  let buffer = '';
  for (const piece of pieces(answers, '')) {
    buffer += piece;
    if (buffer.length >= 65536) {
      yield buffer;
      buffer = '';
    }
  }
  yield buffer + '\n';
}

function* pieces(value, indent) {
  if (indent.length === 3 || !value || typeof value !== 'object') {
    // At this depth an array element can be undefined. JSON gives it null.
    yield JSON.stringify(value ?? null, null, 1).replaceAll('\n', '\n' + indent);
    return;
  }
  const array = Array.isArray(value);
  yield array ? '[' : '{';
  const next = indent + ' ';
  let first = true;
  for (const key of Object.keys(value)) {
    if (!array && value[key] === undefined) continue;
    yield (first ? '\n' : ',\n') + next;
    first = false;
    if (!array) yield JSON.stringify(key) + ': ';
    yield* pieces(value[key], next);
  }
  if (!first) yield '\n' + indent;
  yield array ? ']' : '}';
}
