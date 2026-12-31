// Two answers files (answers.mjs) compared after the ids a non-JS run draws
// at random are named by what they stand for, and independent records sorted:
//   node scripts/speed/canonical-answers.mjs a.json b.json
// Exits 0 when equal; otherwise prints the first differences.
import { normalized } from './canonical.mjs';
import { answerChunks } from './write-answers.mjs';
import { writeFile } from 'node:fs/promises';

const withoutEvidence = process.argv.includes('--without-evidence');
const [a, b] = process.argv.slice(2).filter((argument) => !argument.startsWith('--'));
const left = normalized(a, withoutEvidence);
const right = normalized(b, withoutEvidence);

// A chunk can end between the name of a field and its value.
function* lines(value) {
  let tail = '';
  for (const chunk of answerChunks(value)) {
    const parts = chunk.split('\n');
    parts[0] = tail + parts[0];
    tail = parts.pop();
    yield* parts;
  }
  if (tail) yield tail;
}

const l = lines(left);
const r = lines(right);
let shown = 0, leftCount = 0, rightCount = 0;
for (let index = 0; ; index++) {
  const x = l.next();
  const y = r.next();
  if (x.done && y.done) break;
  if (!x.done) leftCount++;
  if (!y.done) rightCount++;
  if (shown < 40 && x.value !== y.value) {
    console.log(`${index}: - ${x.value}\n${index}: + ${y.value}`);
    shown++;
  }
}
if (!shown) {
  console.log(`IDENTICAL (canonical): ${a} ${b}`);
} else {
  await writeFile(`${a}.canonical`, answerChunks(left));
  await writeFile(`${b}.canonical`, answerChunks(right));
  console.log(`DIFFER (canonical): ${leftCount} vs ${rightCount} lines`);
  process.exitCode = 1;
}
