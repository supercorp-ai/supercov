import { once } from 'node:events';
import assert from 'node:assert/strict';
import * as runtime from '../../runtime/javascript/runtime.mjs';
import { eventsOfColumns } from '../../runtime/javascript/snapshots.mjs';

let stamp = 0;
const clock = Date.now;
let records = 0, events = 0, packed = 0, total = 0, decisionEvents = 0, phased = 0;
const scope = { version: 1, runId: 'replay', workerId: 'w', testId: 't', testKey: 't', retry: 0, attemptId: 't-0' };
runtime.enableRuntimeSnapshotEvidence(true);
function replay(snapshot, execution) {
  total++;
  if (!snapshot.eventRuns) return snapshot;
  const expected = eventsOfColumns(snapshot);
  const defs = new Map(), places = new Map(), selections = new Map();
  for (const { id, vectors } of expected.logicals) selections.set(id, vectors);
  for (const {id, vector} of expected.events) {
    if (!id.startsWith("~")) continue;
    const [, key, at] = /^~[pd](.+)\.(\d+)$/.exec(id);
    const i = Number(at);
    if (!defs.has(key)) defs.set(key,{ key, points: 0, decisionWidths: [], pointAliases: [] });
    const file = defs.get(key);
    if (vector) file.decisionWidths[i] = vector.values.length;
    else file.points = Math.max(file.points, i + 1);
    places.set(id,[file,i]);
  }
  for (const [id, vectors] of selections) {
    const [file,i] = places.get(id);
    const start = vectors[0].right ? i - 2 : i;
    const def = { key: file.key, points: start+4, decisionWidths: [], selectionPoints: [start,1], pointAliases: [i+1,i] };
    def.probe = runtime.registerProbeV2(def);
    places.set(id,[def,i]);
  }
  for (const file of defs.values()) file.probe = runtime.registerProbeV2(file);
  runtime.resetCoverage('t');
  try {
    Date.now = () => stamp;
    for (const event of expected.events) {
      events++;
      if (event.phaseId) phased++;

      stamp = event.timestampMs;
      runtime.withCoverageCarrier({scope:execution ?? scope,phaseId:event.phaseId}, () => {
        if (!event.id.startsWith("~")) {
          assert.equal(event.type,"hit");
          runtime.coverageHit(event.id);
          return;
        }
        const [{probe},i] = places.get(event.id);
        if (event.type === 'hit') {
          const outcomes = selections.get(event.id);
          if (outcomes) {
            for (const outcome of outcomes) probe.hit(i + Number(outcome.truthy));
          } else probe.hit(i);
        } else {
          decisionEvents++;
          const {values,outcome} = event.vector;
          const encoded = values.reduceRight((n,v)=>n*3+(v===null ? 0 : v ? 2 : 1),0);
          runtime.mcdcEndV2(probe,i,encoded,outcome);
        }
      });
    }
  } finally { Date.now = clock; }
  const compact = runtime.coverageSnapshotColumns(true);
  if (compact.probeRuns) packed++;
  if (snapshot.comparisons) compact.comparisons = snapshot.comparisons;
  const actual = eventsOfColumns(compact);
  for (const field of ['hits','decisions','logicals','events','comparisons']) {
    try { assert.deepEqual(actual[field],expected[field]); }
    catch (error) {
      console.error('Mismatch on',field,records, String(error.message).slice(0,1000));
      process.exit(1);
    }
  }
  return compact;
}
// U+2028 and U+2029 inside JSON strings belong to a Hono test title.
async function* lines() {
  let tail = '';
  for await (const chunk of process.stdin.setEncoding('utf8')) {
    const rows = (tail + chunk).split('\n');
    tail = rows.pop();
    yield* rows;
  }
  if (tail) yield tail;
}
for await (const line of lines()) {
  if (!line) continue;
  const original = JSON.parse(line);
  if (!original.runtime?.length || original.provenance.runner !== 'vitest') continue;
  records++;
  const candidate = {...original, runtime: original.runtime.map(s=>replay(s,original.scope))};
  if (!process.stdout.write(JSON.stringify([original,candidate])+'\n')) await once(process.stdout,'drain');
}
console.error(JSON.stringify({ records, total, packed, events, decisionEvents, phased }));
assert.ok(packed>0 && events>0 && decisionEvents>0);
