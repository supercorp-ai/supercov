// Two answers files (answers.mjs) compared after the ids a non-JS run draws
// at random are named by what they stand for, and independent records sorted:
//   node scripts/speed/canonical-answers.mjs a.json b.json
// Exits 0 when equal; otherwise prints the first differences.
import { answerOrder } from './answer-order.mjs';
import { readFileSync, writeFileSync } from 'node:fs';

const RANDOM = /\b(owned-attempt|python-phase|ruby-phase|go-phase|jvm-phase|rust-phase|[a-z]+-phase|[a-z]+-attempt):[0-9a-f]{16,}\b/g;

function canonical(path) {
  const text = readFileSync(path, 'utf8');
  // Each random id becomes the one word for its kind: what it named is in
  // the record beside it (test, phase kind, operation).
  const value = JSON.parse(text.replace(RANDOM, (_, kind) => `${kind}:ID`));
  // --without-evidence: the answers alone, for binaries whose raw records
  // differ in shape.
  if (process.argv.includes('--without-evidence')) delete value.evidence;
  const sort = (node, key) => {
    if (Array.isArray(node)) return answerOrder(key, node.map((item) => sort(item, key)));
    if (node && typeof node === 'object') {
      return Object.fromEntries(Object.keys(node).sort().map((key) => [key, sort(node[key], key)]));
    }
    return node;
  };
  return JSON.stringify(sort(value), null, 1);
}

const [a, b] = process.argv.slice(2).filter((argument) => !argument.startsWith('--'));
const left = canonical(a);
const right = canonical(b);
if (left === right) {
  console.log(`IDENTICAL (canonical): ${a} ${b}`);
  process.exit(0);
}
writeFileSync(`${a}.canonical`, left);
writeFileSync(`${b}.canonical`, right);
const l = left.split('\n');
const r = right.split('\n');
let shown = 0;
for (let index = 0; index < Math.max(l.length, r.length) && shown < 40; index += 1) {
  if (l[index] !== r[index]) {
    console.log(`${index}: - ${l[index]}\n${index}: + ${r[index]}`);
    shown += 1;
  }
}
console.log(`DIFFER (canonical): ${l.length} vs ${r.length} lines`);
process.exit(1);
