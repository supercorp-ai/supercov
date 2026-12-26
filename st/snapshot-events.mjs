// A test's snapshot with its events, hits and vectors written out, each as a
// page's runtime builds it, however its writer packed them: by column (a
// page's), as numbers in a log (Mocha's, Vitest's and Jest's), or in runs (what
// Rust's runner writes, and those three wrote up to 5.2.13). Anything else is
// returned as it is.
import { eventsOfColumns } from '../runtime/javascript/snapshots.mjs';
import { logRecords } from '../scripts/speed/log-records.mjs';

export function unpacked(snapshot) {
  if (snapshot?.log) return ofLog(snapshot);
  if (snapshot?.eventRuns) return ofRuns(snapshot);
  return eventsOfColumns(snapshot);
}

function ofLog({ log, ...rest }) {
  const hits = new Set();
  const events = [];
  // By id, each distinct vector once, in the order they were seen.
  const vectors = { decision: new Map(), logical: new Map() };
  const keep = (type, id, vector) => {
    if (!vectors[type].has(id)) vectors[type].set(id, new Map());
    vectors[type].get(id).set(JSON.stringify(vector), vector);
  };
  const kept = (type) => [...vectors[type]].map(([id, seen]) => ({ id, vectors: [...seen.values()] }));
  for (const { type, id, vector, outcome, timestampMs, phaseId } of logRecords(log)) {
    if (type === 'logical') {
      keep(type, id, { right: outcome[0] === 'R', truthy: outcome[1] === 'T' });
      continue;
    }
    if (type === 'hit') hits.add(id);
    else if (type === 'decision') keep(type, id, vector);
    else throw new Error(`a snapshot's log holds a ${type}`);
    events.push({
      type, id, ...(type === 'hit' ? {} : { vector }), timestampMs, ...(phaseId === undefined ? {} : { phaseId }), environment: 'server',
    });
  }
  return { ...rest, decisions: kept('decision'), hits: [...hits], events, logicals: kept('logical') };
}

function ofRuns({ eventRuns: { data, phases, decisions, logicals }, ...rest }) {
  rest.decisions = decisions.map(([id, keys]) => ({ id, vectors: keys.map((key) => {
    const values = [];
    let digits = Math.floor(key / 2);
    while (digits > 1) {
      values.push([null, false, true][digits % 3]);
      digits = Math.floor(digits / 3);
    }
    if (digits !== 1 || values.length > 30 || !Number.isSafeInteger(key)) throw new Error('invalid decision key');
    return { values, outcome: key % 2 === 1 };
  }) }));
  rest.logicals = logicals.map(([id, keys]) => ({ id, vectors: keys.map((key) => {
    if (!Number.isInteger(key) || key < 0 || key > 3) throw new Error('invalid logical outcome');
    return { right: key >= 2, truthy: key % 2 === 1 };
  }) }));
  const vectors = rest.decisions.flatMap(({ id, vectors: seen }) => seen.map((vector) => ({ id, vector })));
  const events = [];
  let timestampMs = 0;
  for (let at = 0; at < data.length;) {
    const delta = data[at++];
    timestampMs += delta;
    const phase = data[at++];
    const count = data[at++];
    if (!Number.isSafeInteger(delta) || !Number.isSafeInteger(timestampMs) ||
        !Number.isSafeInteger(count) || count < 1 || count > data.length - at ||
        !Number.isSafeInteger(phase) || phase < -1 || phase >= phases.length) throw new Error('invalid event run');
    for (const end = at + count; at < end; at += 1) {
      const index = data[at];
      const event = index < 0 ? { type: 'decision', ...vectors[-1 - index] } : { type: 'hit', id: rest.hits[index] };
      if (!Number.isSafeInteger(index) || event.id === undefined) throw new Error('invalid event reference');
      events.push({ ...event, timestampMs, ...(phase === -1 ? {} : { phaseId: phases[phase] }), environment: 'server' });
    }
  }
  return { ...rest, events };
}
