// The records of a log (runtime.mjs, "The log"), read here apart from the
// runtime that writes it and the engine that reads it. Each is what older
// releases wrote for it: `{ type, id, … }`, when it was, and where.
const DECISION_KEYS = 2916;

function described({ modules, probes }, number) {
  const rest = Math.floor(number / 4);
  if (number % 4 === 3) {
    if (probes[rest] === undefined) throw new Error(`the log describes no probe ${rest}`);
    return probes[rest];
  }
  // A module's row: its key, its first point and how many it has, its first
  // decision and how many it has.
  const place = (at, first) => {
    const module = modules.find((row) => at >= row[first] && at < row[first] + row[first + 1]);
    if (module === undefined) throw new Error(`no module of the log has ${number}`);
    return `${module[0]}.${at - module[first]}`;
  };
  if (number % 4 === 0) return { type: 'hit', id: `~p${place(rest, 1)}` };
  if (number % 4 === 1) return { type: 'logical', id: `~p${place(Math.floor(rest / 4), 1)}`, outcome: ['SF', 'ST', 'RF', 'RT'][rest % 4] };
  const key = rest % DECISION_KEYS;
  // Base three under a leading 1, the first condition lowest.
  const digits = Math.floor(key / 2).toString(3).slice(1);
  return {
    type: 'decision', id: `~d${place(Math.floor(rest / DECISION_KEYS), 3)}`,
    vector: { values: [...digits].reverse().map((digit) => [null, false, true][digit]), outcome: key % 2 === 1 },
  };
}

export function* logRecords(log) {
  const { contexts, marks, ids } = log;
  const known = new Map();
  let mark = 0;
  let timestampMs = 0;
  let context;
  for (const [position, number] of ids.entries()) {
    if (marks[mark]?.[0] === position) {
      context = contexts[marks[mark][1]];
      timestampMs += marks[mark][2];
      mark += 1;
    }
    if (context === undefined) throw new Error(`the log says nothing of where record ${position} was`);
    if (!known.has(number)) known.set(number, described(log, number));
    yield { ...known.get(number), timestampMs, ...context };
  }
  if (mark !== marks.length) throw new Error('the log has a mark after its last record');
}
