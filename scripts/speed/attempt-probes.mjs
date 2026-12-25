// What a number in an attempt's tables names (runtime.mjs, probeNumbers), read
// here apart from the runtime that writes it and the engine that reads it. Its
// two lowest bits say which: one of the table's own probes, or a module's, for
// which `modules` lists `[key, points, decisions]`.
const DECISION_KEYS = 2916;

export function numbered({ modules, probes }, number) {
  const rest = Math.floor(number / 4);
  if (number % 4 === 3) return probes[rest];
  const place = (count, at) => {
    for (const module of modules) {
      if (at < module[count]) return `${module[0]}.${at}`;
      at -= module[count];
    }
    throw new Error(`no module holds ${number}`);
  };
  if (number % 4 === 0) return { type: 'hit', id: `~p${place(1, rest)}` };
  if (number % 4 === 1) return { type: 'logical', id: `~p${place(1, Math.floor(rest / 4))}`, outcome: ['SF', 'ST', 'RF', 'RT'][rest % 4] };
  const key = rest % DECISION_KEYS;
  // Base three under a leading 1, the first condition lowest.
  const digits = Math.floor(key / 2).toString(3).slice(1);
  return {
    type: 'decision', id: `~d${place(2, Math.floor(rest / DECISION_KEYS))}`,
    vector: { values: [...digits].reverse().map((digit) => [null, false, true][digit]), outcome: key % 2 === 1 },
  };
}
