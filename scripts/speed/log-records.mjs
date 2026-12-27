// The records of a log (runtime.mjs, "The log"), read here apart from the
// runtime that writes it and the engine that reads it. Each is what older
// releases wrote for it: `{ type, id, … }`, when it was, and where. Its numbers
// and its modules are text; 5.2.14 wrote lists of them.
const DECISION_KEYS = 2916;

/** Each module's row: its key, its first point and how many it has, its first decision and how many it has. */
export function modulesOf(text) {
  return text.split(',').filter(Boolean).map((row) => {
    const [, key, ...numbers] = /^(.*) (\d+) (\d+) (\d+) (\d+)$/.exec(row);
    return [key, ...numbers.map(Number)];
  });
}

/** Each number of the text, with the place it starts at. */
export function* numbersOf(text) {
  let at = 0;
  let point = 0;
  let decision = 0;
  const next = () => {
    let number = 0;
    for (let digit = 1; ; digit *= 32) {
      const code = text.charCodeAt(at);
      at += 1;
      if (code >= 35 && code < 67) return number + (code - 35) * digit;
      if (!(code >= 93 && code < 125)) throw new Error(`a log's text has ${JSON.stringify(text[at - 1])} at ${at - 1}`);
      number += (code - 93) * digit;
    }
  };
  const distance = (number) => (number % 2 === 0 ? number / 2 : -(number + 1) / 2);
  while (at < text.length) {
    const start = at;
    const number = next();
    const rest = Math.floor(number / 4);
    if (number % 4 === 0) {
      point += distance(rest);
      yield [start, 4 * point];
    } else if (number % 4 === 1) {
      point += distance(Math.floor(rest / 4));
      yield [start, 4 * (4 * point + (rest % 4)) + 1];
    } else if (number % 4 === 2) {
      decision += distance(rest);
      yield [start, 4 * (DECISION_KEYS * decision + next()) + 2];
    } else {
      yield [start, number];
    }
  }
}

function described({ modules, probes }, number) {
  const rest = Math.floor(number / 4);
  if (number % 4 === 3) {
    if (probes[rest] === undefined) throw new Error(`the log describes no probe ${rest}`);
    return probes[rest];
  }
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

export function* logRecords(written) {
  const log = { ...written, modules: typeof written.modules === 'string' ? modulesOf(written.modules) : written.modules };
  const { contexts, marks, ids } = log;
  const known = new Map();
  let mark = 0;
  let timestampMs = 0;
  let context;
  for (const [position, number] of typeof ids === 'string' ? numbersOf(ids) : ids.entries()) {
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
