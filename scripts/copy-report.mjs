// How many of the JavaScript files a job instrumented Supercov could not lay
// its edits into (the file then runs as written, unmeasured), read from the
// report every Supercov process of the job appended to
// (`SUPERCOV_COPY_REPORT_FILE`, one line per instrumented file):
//
//   node scripts/copy-report.mjs <report.tsv> [label]
//
// It prints the count, the reasons with the most files first, and every
// such file, and adds them to the job's summary. It never fails the job:
// the count is measured here, not gated.
import { appendFileSync, existsSync, readFileSync } from 'node:fs';

const [path, label = 'this job'] = process.argv.slice(2);
if (!path) throw new Error('usage: node scripts/copy-report.mjs <report.tsv> [label]');

// A file is counted once, however many processes and rounds instrumented it:
// as unmeasured if any of them could not lay it out.
const outcomes = new Map();
if (existsSync(path)) {
  for (const line of readFileSync(path, 'utf8').split('\n')) {
    const [outcome, file, reason] = line.split('\t');
    if (!file) continue;
    if (outcome === 'unmeasured') outcomes.set(file, reason ?? '');
    else if (!outcomes.has(file)) outcomes.set(file, null);
  }
}
const fallbacks = [...outcomes].filter(([, reason]) => reason !== null).sort(([left], [right]) => left.localeCompare(right));
const byReason = new Map();
for (const [file, reason] of fallbacks) {
  const key = reason.replace(/\d+/g, 'N').slice(0, 160);
  const entry = byReason.get(key) ?? { count: 0, example: file };
  entry.count += 1;
  byReason.set(key, entry);
}
const lines = [
  `[copy] ${label}: edits not laid out, unmeasured: ${fallbacks.length} of ${outcomes.size} files`,
  ...[...byReason]
    .sort(([, left], [, right]) => right.count - left.count)
    .map(([reason, { count, example }]) => `[copy]   ${count} ${reason} (e.g. ${example})`),
  ...fallbacks.slice(0, 200).map(([file, reason]) => `[copy] unmeasured ${file}: ${reason}`),
];
for (const line of lines) console.log(line);
if (process.env.GITHUB_STEP_SUMMARY)
  appendFileSync(
    process.env.GITHUB_STEP_SUMMARY,
    `### Edits not laid out (${label})\n\n\`\`\`\n${lines.join('\n')}\n\`\`\`\n`,
  );
