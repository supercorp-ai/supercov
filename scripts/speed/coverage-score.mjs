// One row per runner. Compare runner summaries across tools and rounds.
// Check the saved outcomes separately where both count individual tests.
import { stripVTControlCharacters } from 'node:util';
import { rustGroups, urlSuite } from './rust-results.mjs';

export function languageOf(project, edit) {
  const family = project.split('-')[0];
  if (family === 'js') return edit?.endsWith('.ts') ? 'TypeScript' : 'JavaScript';
  if (family === 'jvm') return edit?.endsWith('.kt') ? 'Kotlin' : 'Java';
  if (family === 'cpp') return edit?.endsWith('.c') ? 'C' : 'C++';
  if (project.startsWith('dart-flutter-')) return 'Flutter';
  return { csharp: 'C#', dart: 'Dart', go: 'Go', php: 'PHP', python: 'Python', ruby: 'Ruby', rust: 'Rust', swift: 'Swift' }[family];
}

const isRack = (project) => project === 'ruby-rack' || project === 'ruby-rack-lines';
const minitest = /^(\d+) runs?, (\d+) assertions?, (\d+) failures?, (\d+) errors?, (\d+) skips?$/gm;

// The pinned commands using this check have one summary per invocation.
function singleSummary(text, ...patterns) {
  const matches = patterns.flatMap((pattern) => [...text.matchAll(pattern)]);
  if (matches.length === 1) return matches[0].slice(1).map((count) => Number(count ?? 0));
}

// Rack's Rake task runs the suite once together and again file by file.
// Supercov reports one outcome per test. Check both passes, including
// which file produced each summary, without counting every test twice.
function rackResults(log) {
  const [suite, ...parts] = stripVTControlCharacters(log).split(/^(?:\S+\/)?ruby -w (test\/spec_\S+\.rb)$/m);
  const total = singleSummary(suite, minitest);
  if (!total || !parts.length) return undefined;
  const files = new Map();
  const sum = total.map(() => 0);
  for (let i = 0; i < parts.length; i += 2) {
    const file = parts[i];
    const counts = singleSummary(parts[i + 1], minitest);
    if (!counts || files.has(file)) return undefined;
    files.set(file, counts);
    counts.forEach((count, j) => { sum[j] += count; });
  }
  if (sum.some((count, i) => count !== total[i])) return undefined;
  return { total, files: [...files].sort() };
}

// SwiftPM can run several XCTest and Swift Testing bundles. Compare each
// bundle separately, preserving repeated names and the number of cases in
// parameterized tests. The order of bundles and concurrent tests may vary.
function swiftGroups(log) {
  const lines = stripVTControlCharacters(log).split(/\r?\n/);
  const groups = [];
  let xctest = [], swift = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.startsWith("Test Suite 'All tests' failed")) return;
    if (line.startsWith("Test Suite 'All tests' passed")) {
      const total = /^\s*Executed (\d+) tests?, with (?:(\d+) tests? skipped and )?0 failures?\b/.exec(lines[++i]);
      if (!total || Number(total[1]) !== xctest.length ||
          Number(total[2] ?? 0) !== xctest.filter(([, outcome]) => outcome === 'skipped').length) return;
      groups.push(JSON.stringify(['XCTest', xctest.sort()]));
      xctest = [];
    } else if (line.startsWith('✔ Test run with ')) {
      const total = /^✔ Test run with (\d+) tests? (?:in .*? )?passed\b/.exec(line);
      if (!total || Number(total[1]) !== swift.length) return;
      groups.push(JSON.stringify(['Swift Testing', swift.sort()]));
      swift = [];
    } else if (line.startsWith("Test Case '")) {
      const result = /^Test Case '(.+)' (passed|skipped|failed) /.exec(line);
      if (result?.[2] === 'failed') return;
      if (result) xctest.push(result.slice(1));
    } else if (line.startsWith('✔ Test ')) {
      const result = /^✔ Test (.+) passed after /.exec(line);
      if (result) swift.push(result[1]);
    }
  }
  if (!xctest.length && !swift.length && groups.length) return groups.sort();
}

// Each CMake benchmark runs one parallel CTest suite. The number after
// '#' identifies the program. The fraction counts completions in arrival
// order, which can differ even on consecutive runs of the same build.
function ctestPrograms(log, counts) {
  if (!counts || counts[0] !== 0 || !counts[1]) return;
  const count = counts[1];
  const started = new Map();
  const passed = new Set();
  let complete = false;
  for (const line of stripVTControlCharacters(log).split(/\r?\n/)) {
    if (/^ *Start +\d+:/.test(line)) {
      const start = /^ *Start +(\d+): (.+)$/.exec(line);
      if (!start || complete || started.has(start[1])) return;
      started.set(start[1], start[2]);
    } else if (/^ *\d+\/\d+ Test\b/.test(line)) {
      const end = /^ *(\d+)\/(\d+) Test +#(\d+): (.+?) \.+ +Passed +\d+(?:\.\d+)? sec *$/.exec(line);
      if (!end || complete) return;
      const [, position, total, id, name] = end;
      if (started.get(id) !== name || passed.has(name)) return;
      passed.add(name);
      if (Number(position) !== passed.size || Number(total) !== count) return;
    } else if (/^\d+% tests passed,/.test(line)) {
      if (complete || line !== `100% tests passed, 0 tests failed out of ${count}`) return;
      complete = true;
    }
  }
  if (complete && count === started.size && count === passed.size) return [...passed].sort();
}

// Python-Markdown uses unittest. Its total includes skips and expected
// failures, unlike pytest's pass count. Keep the two kinds of skip distinct
// when comparing rounds, even though both are saved as skipped.
function pythonCounts(project, text) {
  if (project !== 'python-markdown') {
    if (text.match(/^\d+ (?:failed|errors?|passed)\b/gm)?.length !== 1) return;
    return singleSummary(text,
      /^(\d+) passed(?:, (\d+) skipped)?(?:, (\d+) xfailed)?(?:, \d+ warnings?)? in \d+(?:\.\d+)?s(?: \([\d:]+\))?$/gm);
  }
  if (text.match(/^Ran \d+ tests? in /gm)?.length !== 1 || text.match(/^(?:OK|FAILED)\b/gm)?.length !== 1) return;
  const counts = singleSummary(text,
    /^Ran (\d+) tests? in \d+(?:\.\d+)?s\r?\n\r?\nOK(?: \(skipped=(\d+)(?:, expected failures=(\d+))?\)| \(expected failures=(\d+)\))?$/gm);
  if (!counts) return;
  const [total, skipped, withSkips, alone] = counts;
  const expected = withSkips + alone;
  if (skipped + expected <= total) return [total - skipped - expected, skipped, expected];
}

// Both pinned runners print one character per result in test order.
// Check it against the summary and compare the sequence across commands.
function pythonProgress(project, log, counts) {
  const pattern = project === 'python-markdown' ? /^([.sxFEu]+)$/gm : /^([.sxFEX]+) +\[ *\d+%\]$/gm;
  const marks = [...stripVTControlCharacters(log).matchAll(pattern)].map((match) => match[1]).join('');
  const remaining = [...counts];
  for (const mark of marks) {
    const index = '.sx'.indexOf(mark);
    if (index < 0) return;
    remaining[index]--;
  }
  if (marks && remaining.every((n) => n === 0)) return marks;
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
    case 'csharp': {
      const totals = add(/Failed:\s*(\d+), Passed:\s*(\d+), Skipped:\s*(\d+), Total:\s*(\d+)/g);
      // VSTest can list explicit NUnit cases as skipped but leave them
      // out of its summary. Keep its summary and the larger list count.
      const listed = text.match(/^ +Skipped .+ \[.+\]\s*$/gm)?.length ?? 0;
      if (totals && listed > totals[2]) totals.push(listed);
      return totals;
    }
    case 'ruby':
      if (isRack(project)) return rackResults(text)?.total;
      return singleSummary(text, minitest, /^(\d+) examples?, (\d+) failures?(?:, (\d+) pending)?$/gm);
    case 'php':
      return singleSummary(text, /^OK \((\d+) tests?, (\d+) assertions?\)$/gm,
        /^Tests: (\d+), Assertions: (\d+)(?:, Skipped: (\d+))?(?:, Incomplete: (\d+))?\.$/gm);
    case 'python': return pythonCounts(project, text);
    case 'dart':
      return add(/(\d+) tests? passed(?:, (\d+) skipped)?\./g)
        ?? add(/\+(\d+)(?: ~(\d+))?: All (?:other )?tests passed!/g);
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

// These commands use -count=1. A cached result or a package that ran no
// tests can still say "ok", but neither is a timing for the suite.
export function goPackages(text) {
  const packages = new Set();
  for (const line of stripVTControlCharacters(text).split(/\r?\n/)) {
    if (/^FAIL(?:\s|$)/.test(line)) return undefined;
    if (!/^ok(?:\s|$)/.test(line)) continue;
    const match = line.match(/^ok\s+(\S+)\s+\d+(?:\.\d+)?s(?:\s+coverage: (?:\d+(?:\.\d+)?% of statements|\[no statements\]))?\s*$/);
    if (!match || packages.has(match[1])) return undefined;
    packages.add(match[1]);
  }
  return [...packages].sort();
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

function* goOutcomes(text) {
  for (const line of text.split('\n')) {
    if (!line.startsWith('{')) continue;
    const event = JSON.parse(line);
    if (['pass', 'fail', 'skip'].includes(event.Action)) yield event;
  }
}

// Testify deliberately runs failing subtests. Keep those outcomes for
// comparison, but use the final package result to tell whether it passed.
function verifiedGoPackages(text) {
  const tested = new Set();
  const ended = new Set();
  for (const { Test, Package, Action } of goOutcomes(text)) {
    if (typeof Package !== 'string' || !Package || ended.has(Package)) return undefined;
    if (Test) tested.add(Package);
    else {
      if (Action === 'fail' || (Action === 'pass') !== tested.has(Package)) return undefined;
      ended.add(Package);
    }
  }
  if (!tested.size || [...tested].some((pkg) => !ended.has(pkg))) return undefined;
  return [...tested].sort();
}

export function goResults(text) {
  const results = [];
  for (const { Test, Package, Action } of goOutcomes(text)) {
    if (Test) results.push([Package, goTestName(Package, Test), Action]);
  }
  return results.sort();
}

// The Go recorder keeps each declared test and its subtests together.
// testing.RunTests can also emit internal cases with no slash in the name.
// Keep comparing every event in goResults, but use go test -list to identify
// the declarations that should each have their own saved record.
export function goTopLevel(results, modulePath, listing) {
  const declared = new Set();
  for (const line of listing.split('\n')) {
    if (!line.startsWith('{')) continue;
    const { Action, Package, Output, Test } = JSON.parse(line);
    if (Action !== 'output' || Test || !/^(?:Test|Fuzz|Example)\S*\r?\n$/.test(Output)) continue;
    const name = Output.trimEnd();
    const id = `${Package}::${name}`;
    if (declared.has(id)) throw new Error(`Go listed ${id} twice`);
    declared.add(id);
  }
  const pending = new Set(declared);
  const top = [];
  for (const [pkg, name, action] of results) {
    if (pkg !== modulePath && !pkg.startsWith(modulePath + '/')) throw new Error(`unexpected Go package ${pkg}`);
    const id = `${pkg}::${name}`;
    if (!declared.has(id)) continue;
    if (!pending.delete(id)) throw new Error(`Go reported ${id} twice`);
    const directory = pkg === modulePath ? '.' : pkg.slice(modulePath.length + 1);
    top.push([`${directory}::${name}`, name, { pass: 'passed', fail: 'failed', skip: 'skipped' }[action]]);
  }
  if (pending.size) throw new Error(`Go did not report results for ${[...pending].join(', ')}`);
  return top.sort();
}

// The background record holds unattributed probes and has no go test event.
export function goSaved(tests) {
  return tests.filter(({ id }) => id !== 'go::background').map(({ id, name, outcome }) => [id, name, outcome]).sort();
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

// The benchmark already times the first query of every Supercov run.
// Read it after timing, including the warm-up and both builds of a trial.
function measurement(sample, readLog) {
  const { kind, round, variant, run } = sample;
  let reply;
  try {
    const log = readLog(`${kind}-${round}-${variant}-first-query`);
    reply = JSON.parse(log.replace(/^\$ [^\n]+\nexit 0\n/, ''));
  } catch {
    return { reason: 'missing or malformed first query' };
  }
  const data = reply?.data;
  if (!run || reply?.command !== 'coverage.summary' || reply.ok !== true || data?.run !== run ||
      data.valid !== true || data.stale !== false || data.testExitCode !== 0) {
    return { reason: 'invalid or stale coverage run' };
  }
  const { measurement: status, testOutcomes: tests } = data;
  if (status?.evidenceCorruptions !== 0 || !(data.coverage?.lines?.covered > 0) ||
      !Number.isSafeInteger(status.blocking) || status.blocking < 0 ||
      status.complete !== (status.blocking === 0)) {
    return { reason: 'missing or corrupt coverage evidence' };
  }
  if (!(tests?.passed > 0) || ['failed', 'flaky', 'timedOut', 'interrupted', 'unknown', 'unstarted'].some((k) => tests[k] !== 0)) {
    return { reason: 'unsuccessful or unfinished tests in coverage report' };
  }
  const outcomes = [tests.passed, tests.skipped, tests.todo];
  if (!outcomes.every((n) => Number.isSafeInteger(n) && n >= 0) ||
      data.tests !== tests.passed + tests.skipped + tests.todo) {
    return { reason: 'inconsistent test outcomes in coverage report' };
  }
  return { blocking: status.blocking, outcomes };
}

// Passed and skipped, in that order. CTest counts programs, TAP can
// count assertions, and custom harnesses can run outside libtest. A total
// with different units cannot verify per-test outcomes.
function runnerOutcomes(project, counts) {
  const [a, b, c, d] = counts;
  switch (project.split('-')[0]) {
    case 'dart': return [a, b];
    case 'ruby': {
      // Minitest includes skips in runs and RSpec includes pending examples.
      const skipped = counts.at(-1);
      return [a - skipped, skipped];
    }
    case 'php': {
      // Supercov records both skipped and incomplete PHPUnit cases as skipped.
      const skipped = (c ?? 0) + (d ?? 0);
      return [a - skipped, skipped];
    }
    case 'csharp': return [b, counts[4] ?? c];
    case 'jvm': return [a - b - c - d, b];
    case 'swift': return [a - b - c + d, b];
    case 'python': return [a, b + c];
    // The pinned URL suite also runs one custom binary outside libtest.
    case 'rust': return [a + Number(urlSuite(project)), c];
    case 'js':
      // Jest and Vitest put the skip count on opposite sides of passes.
      if (counts.length === 3) return [b, a + c];
      // node:test prints pass, fail, cancelled, skipped and todo.
      if (counts.length === 5 && !counts[4]) return [a, d];
      break;
  }
}

function scoreVariants(project, edit, samples, readLog, expected, variants) {
  const language = languageOf(project, edit);
  const row = { project, language, countsChecked: true, blocking: 0 };
  const omit = (reason) => ({ project, language, reason });
  if (!language) return omit('unrecognized language');
  const failed = failedCommands(project, edit, samples.filter((run) => variants.includes(run.variant)));
  if (failed) return failed;
  // Every phase runs the same suite. Comparing only within a round misses a
  // whole round that lost tests, even when all tools agree on that round.
  const reference = new Map();
  if (language === 'Go') {
    // A package missing from every timed command would pass a comparison
    // between rounds. Use the independent, untimed plain Go test results.
    let packages;
    try {
      packages = verifiedGoPackages(readLog('verify-plain'));
    } catch {
      return omit('missing or malformed Go verification results');
    }
    if (!packages) return omit('incomplete or failed Go verification results');
    reference.set('packages', JSON.stringify(packages));
  }
  let printed, saved;
  const matchesSuite = (key, rows) => {
    const values = rows.map((value) => JSON.stringify(value));
    if (!reference.has(key)) reference.set(key, values[0]);
    return values.every((value) => value === reference.get(key));
  };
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
        if (!matchesSuite('packages', packages)) {
          return omit(`check Go packages in ${kind} round ${round}`);
        }
      }
      if (language === 'Rust') {
        const groups = logs.map((log) => rustGroups(log));
        if (!groups[0] || !matchesSuite('libtest', groups)) {
          return omit(`check Rust test names and outcomes in ${kind} round ${round}`);
        }
      }
      if (urlSuite(project)) {
        // url_wpt uses its own main, so none of its cases appear in the
        // libtest summary. The order of the setter tests varies per process.
        const cases = logs.map((log) => stripVTControlCharacters(log).split(/\r?\n/)
          .filter((line) => /^<.*> \.\.\. (?:✅|🟠|❌)/u.test(line)).sort());
        if (!cases[0].length || !matchesSuite('cases', cases)) {
          return omit(`check URL web-platform tests in ${kind} round ${round} (${cases.map((rows) => rows.length).join(' / ')})`);
        }
      }
      const rack = isRack(project) ? logs.map(rackResults) : undefined;
      if (rack && (rack.some((result) => !result) || !matchesSuite('Rack files', rack.map((result) => result.files)))) {
        return omit(`check Rack file summaries in ${kind} round ${round}`);
      }
      const counts = rack ? rack.map((result) => result.total) : logs.map((log) => testCounts(project, log));
      if (language === 'C' || language === 'C++') {
        const programs = logs.map((log, i) => ctestPrograms(log, counts[i]));
        if (!programs[0] || !matchesSuite('CTest', programs)) {
          return omit(`check CTest program names and outcomes in ${kind} round ${round}`);
        }
      }
      if (counts.some((value) => !value)) {
        if (language === 'Swift') return omit(`check Swift test counts in ${kind} round ${round}`);
        if (['Ruby', 'PHP', 'Python'].includes(language)) return omit(`check ${language} summary in ${kind} round ${round}`);
        row.countsChecked = false;
      }
      if (language === 'Ruby' && counts.some((value) => value.length === 5 ? value[2] || value[3] : value[1])) {
        return omit(`Ruby reported failures or errors in ${kind} round ${round}`);
      }
      if (counts[0]) printed ??= runnerOutcomes(project, counts[0]);
      if (!matchesSuite('counts', counts) || counts.some((value) => value?.every((n) => n === 0))) {
        const results = variants.map((variant, i) => `${variant} ${counts[i] ?? '?'}`).join(' / ');
        return omit(`check test counts in ${kind} round ${round} (${results}, first plain ${reference.get('counts') ?? '?'})`);
      }
      if (language === 'Python') {
        const progress = logs.map((log, i) => pythonProgress(project, log, counts[i]));
        if (!progress[0] || !matchesSuite('Python', progress)) {
          return omit(`check Python test outcomes in ${kind} round ${round}`);
        }
      }
      if (language === 'Swift') {
        const groups = logs.map(swiftGroups);
        if (!groups[0] || !matchesSuite('Swift', groups)) {
          return omit(`check Swift test names and outcomes in ${kind} round ${round}`);
        }
      }
    }
    const limits = new Map();
    for (const sample of runs.filter(({ variant }) => variant === 'supercov' || variant === 'before')) {
      const result = measurement(sample, readLog);
      if (result.reason) return omit(`${kind} ${sample.round} ${sample.variant}: ${result.reason}`);
      if (!matchesSuite('outcomes', [result.outcomes])) {
        return omit(`saved outcomes changed in ${kind} round ${sample.round} ${sample.variant} (${result.outcomes}, first ${reference.get('outcomes')})`);
      }
      saved ??= result.outcomes;
      if (!limits.has(sample.round)) limits.set(sample.round, {});
      limits.get(sample.round)[sample.variant] = result.blocking;
    }
    for (const [round, { supercov, before }] of limits) {
      if (before !== undefined && supercov > before) {
        return omit(`more blocking limits in ${kind} round ${round} (before ${before}, supercov ${supercov})`);
      }
      row.blocking = Math.max(row.blocking, supercov);
    }
    if (kind === 'second') continue;
    row[kind] = Object.fromEntries(variants.map((variant) =>
      [variant, median([...rounds.values()].map((set) => set.get(variant)))]));
  }
  // Every round can lose the same tests. Compare the two stable sets of
  // totals after checking the individual rounds, including the warm-up.
  if (printed) {
    const [passed, skipped, todo] = saved;
    if (passed !== printed[0] || skipped !== printed[1] || todo !== 0) {
      return omit(`runner reported ${printed[0]} passed and ${printed[1]} skipped, coverage saved ${passed} passed, ${skipped} skipped and ${todo} todo`);
    }
  }
  return row;
}
