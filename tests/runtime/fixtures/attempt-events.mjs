import { numbered } from '../../../scripts/speed/attempt-probes.mjs';

// The records of a completed attempt, from the tables the runtime hands to the
// test's own evidence record (flushBufferedServerEvidence).
export function attemptEvents({ scope, modules, probes, ids, times, spans }) {
  let span = 0;
  return ids.map((id, position) => {
    if (spans[span + 1]?.start === position) span += 1;
    const { phaseId } = spans[span];
    return { ...numbered({ modules, probes }, id), timestampMs: times[position], ...(phaseId === undefined ? {} : { phaseId }), scope };
  });
}

// The same records as written in the test's line of its journal.
export function writtenEvents({ scope, blocks }) {
  return blocks.flatMap(({ modules, probes, phases, rows }) => rows.flatMap(([phase, timestampMs, ids]) =>
    ids.map((id) => ({ ...numbered({ modules, probes }, id), timestampMs, ...(phases[phase] === null ? {} : { phaseId: phases[phase] }), scope }))));
}
