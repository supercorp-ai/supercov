import fs from 'node:fs';
import { logRecords } from '../../../scripts/speed/log-records.mjs';

// The records of a finished attempt, from the log the runtime hands to the
// test's own evidence record (flushBufferedServerEvidence), or from that
// record, which says whose they are.
export function attemptEvents({ log }, scope) {
  return [...logRecords(log)].map((record) => ({ ...record, scope }));
}

// The records of a journal, its writers' headers among them: each line
// without a scope is of the line before it.
export function journalEvents(file) {
  let current;
  return fs.readFileSync(file, 'utf8').split('\n').filter(Boolean).flatMap((line) => {
    const { scope = current, log, ...record } = JSON.parse(line);
    current = scope;
    const records = log ? [...logRecords(log)] : [record];
    return records.map((each) => (scope === undefined ? each : { ...each, scope }));
  });
}
