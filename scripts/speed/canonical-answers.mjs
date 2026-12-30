// Two answers files (answers.mjs) compared after the ids a non-JS run draws
// at random are named by what they stand for, and independent records sorted:
//   node scripts/speed/canonical-answers.mjs a.json b.json
// Exits 0 when equal; otherwise prints the first differences.
import { canonical } from './canonical.mjs';
import { writeFileSync } from 'node:fs';

const withoutEvidence = process.argv.includes('--without-evidence');
const [a, b] = process.argv.slice(2).filter((argument) => !argument.startsWith('--'));
const left = canonical(a, withoutEvidence);
const right = canonical(b, withoutEvidence);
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
