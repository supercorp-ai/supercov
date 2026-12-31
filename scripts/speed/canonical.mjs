import { answerOrder } from './answer-order.mjs';
import { readFileSync } from 'node:fs';

const RANDOM = /\b(owned-attempt|python-phase|ruby-phase|go-phase|jvm-phase|rust-phase|[a-z]+-phase|[a-z]+-attempt):[0-9a-f]{16,}\b/g;

// A Vue export exceeds V8's limit for a string. At the same depth as
// answerChunks, parse each record separately. Replace each object or array
// at this depth with its index in brackets. Scalars stay as written, so no
// string or number in the answer can be mistaken for an index. JSON.parse
// still checks the syntax both within and between records.
export function readAnswers(bytes) {
  const parse = text => JSON.parse(text.replace(RANDOM, (_, kind) => `${kind}:ID`));
  const records = [];
  const parts = [];
  let depth = 0, quoted = false, start = 0, next = 0;
  for (let at = 0; at < bytes.length; at++) {
    const byte = bytes[at];
    if (quoted && byte === 92) at++; // escaped character
    else if (byte === 34) quoted = !quoted;
    else if (!quoted) {
      if (byte === 123 || byte === 91) { // { or [
        if (depth++ === 3) start = at;
      } else if (byte === 125 || byte === 93) { // } or ]
        if (--depth !== 3) continue;
        parts.push(bytes.toString('utf8', next, start), `[${records.length}]`);
        records.push(parse(bytes.toString('utf8', start, at + 1)));
        next = at + 1;
      }
    }
  }
  parts.push(bytes.toString('utf8', next));
  function restore(node, level) {
    if (!node || typeof node !== 'object') return node;
    if (level === 3) return records[node[0]];
    for (const key of Object.keys(node)) node[key] = restore(node[key], level + 1);
    return node;
  }
  return restore(parse(parts.join('')), 0);
}

export function normalized(path, withoutEvidence = false) {
  const value = readAnswers(readFileSync(path));
  // Without evidence, compare the answers alone, for binaries whose raw records
  // differ in shape.
  if (withoutEvidence) delete value.evidence;
  const sort = (node, key) => {
    if (Array.isArray(node)) return answerOrder(key, node.map((item) => sort(item, key)));
    if (node && typeof node === 'object') {
      return Object.fromEntries(Object.keys(node).sort().map((key) => [key, sort(node[key], key)]));
    }
    return node;
  };
  return sort(value);
}
