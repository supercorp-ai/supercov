import { answerOrder } from './answer-order.mjs';
import { readFileSync } from 'node:fs';

const RANDOM = /\b(owned-attempt|python-phase|ruby-phase|go-phase|jvm-phase|rust-phase|[a-z]+-phase|[a-z]+-attempt):[0-9a-f]{16,}\b/g;

export function normalized(path, withoutEvidence = false) {
  const text = readFileSync(path, 'utf8');
  // Each random id becomes the one word for its kind: what it named is in
  // the record beside it (test, phase kind, operation).
  const value = JSON.parse(text.replace(RANDOM, (_, kind) => `${kind}:ID`));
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

export function canonical(path, withoutEvidence) {
  return JSON.stringify(normalized(path, withoutEvidence), null, 1);
}
