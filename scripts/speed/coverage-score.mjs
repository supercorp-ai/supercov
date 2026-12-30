// One row per runner. Compare the test runner's summaries, not the number
// of records in a coverage report (one CTest program can run many tests).
import { stripVTControlCharacters } from 'node:util';

export function languageOf(project, edit) {
  const family = project.split('-')[0];
  if (family === 'js') return edit?.endsWith('.ts') ? 'TypeScript' : 'JavaScript';
  if (family === 'jvm') return edit?.endsWith('.kt') ? 'Kotlin' : 'Java';
  if (family === 'cpp') return edit?.endsWith('.c') ? 'C' : 'C++';
  if (project.startsWith('dart-flutter-')) return 'Flutter';
  return { csharp: 'C#', dart: 'Dart', go: 'Go', php: 'PHP', python: 'Python', ruby: 'Ruby', rust: 'Rust', swift: 'Swift' }[family];
}

// Keep counts of skipped and failed tests as well where printed. A missing
// summary is different from a suite that ran no tests.
export function testCounts(project, log) {
  const text = stripVTControlCharacters(log);
  const add = (pattern) => {
    const matches = [...text.matchAll(pattern)];
    if (!matches.length) return undefined;
    return matches.reduce((totals, match) => match.slice(1).map((count, i) => (totals[i] ?? 0) + Number(count ?? 0)), []);
  };
  switch (project.split('-')[0]) {
    case 'jvm': return add(/^JUnit totals: (\d+) (\d+) (\d+) (\d+)$/gm);
    case 'swift': {
      // XCTest prints each nested suite, then one overall total per
      // bundle. Swift Testing has its own total, frequently zero even
      // when XCTest ran hundreds.
      const xctest = add(/^Test Suite 'All tests' (?:passed|failed)[^\n]*\n\s*Executed (\d+) tests?, with (?:(\d+) tests? skipped and )?(\d+) failures?/gm);
      const swift = add(/Test run with (\d+) tests? (?:in .*? )?passed/g);
      if (xctest || swift) return [...(xctest ?? [0, 0, 0]), swift?.[0] ?? 0];
      return undefined;
    }
    case 'rust':
      return add(/^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out/gm);
    case 'cpp':
      return add(/^\d+% tests passed, (\d+) tests failed out of (\d+)/gm);
    case 'csharp':
      return add(/Failed:\s*(\d+), Passed:\s*(\d+), Skipped:\s*(\d+), Total:\s*(\d+)/g);
    case 'ruby':
      return add(/^(\d+) runs?, (\d+) assertions?, (\d+) failures?, (\d+) errors?, (\d+) skips?/gm)
        ?? add(/^(\d+) examples?, (\d+) failures?(?:, (\d+) pending)?/gm);
    case 'php':
      return add(/^OK \((\d+) tests?, (\d+) assertions?\)/gm)
        ?? add(/^Tests: (\d+), Assertions: (\d+)(?:, Skipped: (\d+))?/gm);
    case 'python':
      return add(/^(\d+) passed(?:, (\d+) skipped)?(?:, (\d+) xfailed)?[^\n]* in [\d.]+s/gm)
        ?? add(/^Ran (\d+) tests? in /gm);
    case 'dart':
      return add(/(\d+) tests? passed(?:, (\d+) skipped)?\./g);
    case 'js':
      // tap prints a plan for each file and a top-level one. Compare
      // the actual assertions (including nested test points) as well.
      if (project === 'js-semver') {
        const points = text.match(/^ *ok \d+\b/gm);
        if (points) return [points.length, (text.match(/^ok \d+\b/gm) ?? []).length];
        return undefined;
      }
      return add(/^\s*Tests:?\s+(?:(\d+) skipped, )?(\d+) passed(?: \| (\d+) skipped)?/gm)
        ?? add(/^\s*(\d+) passing \(/gm)
        ?? add(/^\s*(\d+) tests? passed\s*$/gm)
        ?? add(/^[ℹ#] pass (\d+)\n[ℹ#] fail (\d+)\n[ℹ#] cancelled (\d+)\n[ℹ#] skipped (\d+)\n[ℹ#] todo (\d+)/gm)
        ?? add(/^ *(\d+) pass\n(?: *(\d+) skip\n)? *(\d+) fail$/gm);
    default:
      return undefined;
  }
}

// The Maven and Gradle commands are quiet. Read what Surefire and Gradle
// wrote for each suite, including tests skipped by either runner.
export function junitCounts(reports) {
  const sums = [0, 0, 0, 0];
  for (const xml of reports) {
    const suite = xml.match(/<testsuite\s[^>]*>/)?.[0];
    const fields = ['tests', 'skipped', 'failures', 'errors'];
    for (const [i, field] of fields.entries()) {
      const match = suite?.match(new RegExp(`\\s${field}="(\\d+)"`));
      if (!match) throw new Error(`missing ${field} in JUnit report`);
      sums[i] += Number(match[1]);
    }
  }
  return sums;
}

// Go prints the packages that ran, but only names tests with -json or -v.
// Compare those names and outcomes in a separate run outside the timings.
export function goPackages(text) {
  return [...text.matchAll(/^ok\s+(\S+)/gm)].map((match) => match[1]).sort();
}

// Testify formats Go values into subtest names. Preserve types, pointer
// equality within the name, and the two identical time.Now() arguments.
function goTestName(pkg, name) {
  if (pkg !== 'github.com/stretchr/testify/assert') return name;
  const seen = new Map();
  return name.replace(/(\((?:\*[\w.]+|func\(\)(?:_[\w.]+)?)\))\((0x[\da-f]+)\)/g, (_, type, address) => {
    if (!seen.has(address)) seen.set(address, seen.size);
    return `${type}(@${seen.get(address)})`;
  }).replace(/^(TestObjectsAreEqualValues\/ObjectsAreEqualValues\()(time\.Date\([^)]+,_time\.Local\)),_\2\)$/, '$1now,_now)');
}

export function goResults(text) {
  const results = [];
  for (const line of text.split('\n')) {
    if (!line.startsWith('{')) continue;
    const { Test, Package, Action } = JSON.parse(line);
    if (Test && ['pass', 'fail', 'skip'].includes(Action)) results.push([Package, goTestName(Package, Test), Action]);
  }
  return results.sort();
}

export const kinds = ['cold', 'warm', 'edited'];
export const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};

// Keep the first failure of each command. A competing tool can fail
// throughout a run in which a later Supercov or plain test also fails.
export function failedCommands(project, edit, samples) {
  const failures = new Map();
  for (const { variant, status, kind, round } of samples) {
    if (status === 0 || failures.has(variant)) continue;
    const failure = status == null ? 'did not exit normally' : `exited ${status}`;
    failures.set(variant, `${kind} ${round} ${variant} ${failure}`);
  }
  if (failures.size) return { project, language: languageOf(project, edit), reason: [...failures.values()].join(', ') };
}

// Use unrounded seconds from a complete job. Never pool timings across
// machines or let one missing sample change the mix of rounds for a tool.
export function score(project, edit, samples, readLog, expected = {}) {
  const variants = ['plain', 'native', 'supercov'];
  if (samples.some(({ variant }) => variant === 'before')) variants.push('before');
  const compare = (tools) => scoreVariants(project, edit, samples, readLog, expected, tools);
  const row = compare(variants);
  // A native coverage failure still fails the job and excludes this case
  // from every ranking. A complete, independently checked pair can answer
  // how far Supercov is from plain tests on that project.
  if (row.reason && samples.some(({ variant, status }) => variant === 'native' && status !== 0)) {
    const pair = compare(variants.filter((variant) => variant !== 'native'));
    if (!pair.reason && pair.countsChecked) row.plainPair = pair;
  }
  return row;
}

function scoreVariants(project, edit, samples, readLog, expected, variants) {
  const language = languageOf(project, edit);
  const row = { project, language, countsChecked: true };
  const omit = (reason) => ({ project, language, reason });
  if (!language) return omit('unrecognized language');
  const failed = failedCommands(project, edit, samples.filter((run) => variants.includes(run.variant)));
  if (failed) return failed;
  // The warm-up for the repeat median still has to run the same tests.
  for (const kind of [...kinds, 'second']) {
    const runs = samples.filter((run) => run.kind === kind);
    const rounds = new Map();
    for (const { variant, seconds, round } of runs) {
      if (!variants.includes(variant)) continue;
      if (!(seconds > 0 && Number.isFinite(seconds))) return omit(`invalid time for ${variant}`);
      if (!rounds.has(round)) rounds.set(round, new Map());
      const set = rounds.get(round);
      if (set.has(variant)) return omit(`duplicate ${kind} ${round} ${variant}`);
      set.set(variant, seconds);
    }
    if (!rounds.size) return omit(`missing ${kind} runs`);
    if (expected[kind] !== undefined && rounds.size !== expected[kind]) {
      return omit(`expected ${expected[kind]} ${kind} rounds, found ${rounds.size}`);
    }
    for (const [round, set] of rounds) {
      if (set.size !== variants.length) return omit(`incomplete ${kind} round ${round}`);
      const logs = variants.map((variant) => readLog(`${kind}-${round}-${variant}`));
      if (language === 'Go') {
        const packages = logs.map(goPackages);
        if (!packages[0].length || new Set(packages.map(String)).size !== 1) {
          return omit(`check Go packages in ${kind} round ${round}`);
        }
      }
      const counts = logs.map((log) => testCounts(project, log));
      if (counts.some((value) => !value)) row.countsChecked = false;
      const seen = new Set(counts.filter(Boolean).map(String));
      if (seen.size > 1 || counts.some((value) => value?.every((n) => n === 0))) {
        const results = variants.map((variant, i) => `${variant} ${counts[i] ?? '?'}`).join(' / ');
        return omit(`check test counts in ${kind} round ${round} (${results})`);
      }
    }
    if (kind === 'second') continue;
    row[kind] = Object.fromEntries(variants.map((variant) =>
      [variant, median([...rounds.values()].map((set) => set.get(variant)))]));
  }
  return row;
}
