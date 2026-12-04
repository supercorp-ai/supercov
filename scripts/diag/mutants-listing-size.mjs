// Diagnostic only: what fills `runs <id> mutants --limit 0 --json`.
import { readFileSync } from 'node:fs';
const text = readFileSync(process.argv[2], 'utf8');
console.log('bytes', text.length);
const answer = JSON.parse(text);
const mutants = answer.data?.mutants ?? [];
console.log('mutants', mutants.length);
const fields = {};
for (const mutant of mutants)
  for (const [key, value] of Object.entries(mutant)) fields[key] = (fields[key] ?? 0) + JSON.stringify(value ?? null).length;
console.log('bytes by field', JSON.stringify(Object.entries(fields).sort((a, b) => b[1] - a[1])));
const byFile = {};
for (const mutant of mutants) byFile[mutant.file] = (byFile[mutant.file] ?? 0) + JSON.stringify(mutant).length;
console.log('bytes by file (top 15)', JSON.stringify(Object.entries(byFile).sort((a, b) => b[1] - a[1]).slice(0, 15)));
const byMutator = {};
for (const mutant of mutants) byMutator[mutant.mutator] = (byMutator[mutant.mutator] ?? 0) + (mutant.original?.length ?? 0);
console.log('original bytes by mutator', JSON.stringify(Object.entries(byMutator).sort((a, b) => b[1] - a[1])));
const largest = [...mutants].sort((a, b) => (b.original?.length ?? 0) - (a.original?.length ?? 0)).slice(0, 20);
for (const mutant of largest) console.log('large', mutant.original?.length, mutant.id.slice(0, 160));
console.log('top-level bytes', JSON.stringify(Object.fromEntries(Object.entries(answer.data ?? {}).map(([k, v]) => [k, JSON.stringify(v ?? null).length]))));
