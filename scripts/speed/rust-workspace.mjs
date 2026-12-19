// Compare the same Rust integration suite with its assertions in one file
// or many modules. Every pair starts cold, then reruns with its own cache.
// node scripts/speed/rust-workspace.mjs dense coverage <directory containing {base,candidate}/supercov>
import { allMutants } from './mutant-pages.mjs';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { appendFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';

const [shape, probes, binaries] = process.argv.slice(2);
assert.ok(['dense', 'spread', 'skew', 'dependency'].includes(shape));
assert.ok(['coverage', 'mutations'].includes(probes));
const root = mkdtempSync(join(tmpdir(), 'rust-workspace-'));
const tests = 48;
const checks = shape === 'skew' ? 1 : 40;
function run(cwd, binary, args, env = {}) {
  const started = performance.now();
  const result = spawnSync(binary, args, {
    cwd, encoding: 'utf8', maxBuffer: 128 << 20, env: { ...process.env, ...env },
  });
  const ms = Math.round(performance.now() - started);
  assert.equal(result.status, 0, [result.error, result.stdout, result.stderr].join('\n').slice(-4000));
  return { ...result, ms };
}

function fixture(dir) {
  function write(path, text) {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  }
  write('Cargo.toml', '[workspace]\nmembers = ["rules", "suite"]\nresolver = "2"\n');
  for (const name of ['rules', 'suite']) {
    write(name + '/Cargo.toml', '[package]\nname = "' + name + '"\nversion = "0.1.0"\nedition = "2021"\n' +
      (name === 'suite' ? '[dev-dependencies]\nrules = {path = "../rules"}\n' : ''));
  }
  if (shape === 'dependency') {
    // Change the probe layout after a warm build. Only the workspace
    // should recompile. The library it uses has no Supercov probes.
    appendFileSync(join(dir, 'rules/Cargo.toml'), '[dependencies]\nregex = "=1.13.1"\n');
  }
  const modules = [];
  const cases = [];
  for (let i = 0; i < tests; i++) {
    modules.push('pub mod rule' + i + ';');
    write('rules/src/rule' + i + '.rs',
      'pub fn allows(v: usize, open: bool) -> bool {\n    if v < ' + (i + 1) + ' && open { true } else { false }\n}\n');
    const body = ['#[test]', 'fn check_' + i + '() {'];
    // One slow integration case late in libtest order. Only warm runs
    // have history. Keep its cost out of the instrumentation comparisons.
    if (shape === 'skew') {
      const ms = i === 9 ? 1200 : 80;
      body.push('    std::thread::sleep(std::time::Duration::from_millis(' + ms + '));');
    }
    for (let j = 0; j < checks; j++) {
      const open = j % 3 !== 0;
      const n = (i + j) % (i + 3);
      body.push('    {', '        let n = std::hint::black_box(' + n + 'usize);',
        '        let accepted = rules::rule' + i + '::allows(n, ' + open + ');',
        '        assert!(accepted == ' + (open && n <= i) + ', "case ' + j + '");', '    }');
    }
    body.push('}', '');
    const code = body.join('\n');
    if (shape === 'spread') write('suite/tests/groups/g' + i + '.rs', code);
    cases.push(shape !== 'spread' ? code : 'mod g' + i + ';');
  }
  if (shape === 'dependency') {
    modules.push('pub fn number() -> bool { regex::Regex::new("[0-9]").unwrap().is_match("3") }');
    cases[0] = cases[0].replace('fn check_0() {', 'fn check_0() { assert!(rules::number());');
  }
  write('rules/src/lib.rs', modules.join('\n') + '\n');
  write('suite/tests/groups.rs', shape !== 'spread' ? cases.join('\n') : 'mod groups {\n' + cases.join('\n') + '\n}\n');
  write('.gitignore', '/target/\n/.supercov/\n');
  if (shape === 'dependency') run(dir, 'cargo', ['fetch']);
  run(dir, 'cargo', ['generate-lockfile', '--offline']);
  run(dir, 'git', ['init', '-q']);
  run(dir, 'git', ['add', '.']);
}

let referenceVerdicts;
const samples = [];
for (const [round, order] of [['A', ['base', 'candidate']], ['B', ['candidate', 'base']]]) {
  for (const variant of order) {
    const binary = resolve(binaries, variant, 'supercov');
    const dir = join(root, round, variant, 'project');
    fixture(dir);
    let built;
    for (const kind of ['cold', 'warm', 'edit']) {
      if (kind === 'edit') {
        const path = join(dir, 'rules/src/rule0.rs');
        const before = readFileSync(path, 'utf8');
        writeFileSync(path, shape === 'dependency'
          ? before.replace('if v < 1', 'let value = v;\n    if value < 1')
          : before.replace('v < 1', 'v <= 0'));
      }
      const measured = run(dir, binary, ['--', 'cargo', 'test', '--workspace', '--tests', '--offline'], {
        SUPERCOV_PHASE_TIMING: '1', RUST_TEST_THREADS: '4',
        ...(probes === 'mutations' ? { SUPERCOV_MUTANTS: '1' } : {}),
      });
      if (shape === 'dependency') {
        const deps = join(dir, '.supercov/cache/rust-target/debug/deps');
        const libraries = readdirSync(deps).filter(f => /^libregex-.*\.rlib$/.test(f))
          .sort().map(f => [f, statSync(join(deps, f)).mtimeMs]);
        assert.ok(libraries.length > 0);
        built ??= libraries;
        console.log(round, variant, kind, 'unchanged regex build', JSON.stringify(libraries) === JSON.stringify(built));
        if (variant === 'candidate') assert.deepEqual(libraries, built);
      }
      const timing = measured.stderr.split('\n').filter(line => line.includes('timings'));
      console.log(round, variant, kind, measured.ms, 'ms', ...timing);
      assert.match(measured.stderr, new RegExp('Rust coverage: ' + tests + ' test'));
      if (kind === 'warm') assert.match(measured.stderr, /reusing authenticated instrumented workspace/);
      if (kind === 'edit') assert.doesNotMatch(measured.stderr, /reusing authenticated instrumented workspace/);
      const id = JSON.parse(run(dir, binary, ['runs', '--json']).stdout).data.runs[0].id;
      // What each test ran is recorded by the first query that needs it.
      run(dir, binary, ['runs', id, 'tests', 'affected', '--json']);
      const records = JSON.parse(readFileSync(join(dir, '.supercov/runs', id, 'test-executions.json'))).tests;
      assert.equal(records.length, tests);
      assert.ok(records.every(record => record.passed && record.attribution === 'exact'));
      assert.equal(new Set(records.map(r => r.test.name)).size, tests);
      if (kind === 'edit' && probes === 'mutations') {
        const strong = run(dir, binary, ['runs', id, 'mutants', 'test', '--json']);
        const listed = allMutants(args => JSON.parse(run(dir, binary, ['runs', id, ...args, '--json']).stdout));
        const verdicts = listed.data.mutants.map(m => [m.id, m.strong?.status, m.strong?.killedBy])
          .sort(([a], [b]) => a.localeCompare(b));
        assert.ok(verdicts.some(([, status]) => status === 'killed'));
        assert.ok(verdicts.every(([, status]) => status && !['timeout', 'error'].includes(status)));
        referenceVerdicts ??= verdicts;
        assert.deepEqual(verdicts, referenceVerdicts);
        console.log(round, variant, 'strong', strong.ms, 'ms', verdicts.length, 'verdicts');
      }
      samples.push([round, variant, kind, measured.ms, timing.join(' ').match(/instrument=([\d.]+)ms/)?.[1]]);
      const out = join(root, [round, kind, variant].join('-') + '.json');
      run(dir, process.execPath, [join(import.meta.dirname, 'answers.mjs'), binary, dir, id, out, '--quick']);
      const answer = JSON.parse(readFileSync(out));
      assert.ok(Object.keys(answer.evidence).length >= tests);
      assert.ok(answer.summary.data && answer.files.data && answer.mutants.data);
      const reference = join(root, 'A-' + kind + '-base.json');
      if (out !== reference) {
        const compared = run(dir, process.execPath, [join(import.meta.dirname, 'canonical-answers.mjs'), reference, out]);
        console.log(compared.stdout.trim());
      }
    }
  }
}
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY,
  ['### ' + shape + ' / ' + probes + ' / ' + tests + ' tests', '',
    '| Pair | Binary | Cache | Wall ms | Instrument ms |', '|---|---|---|---:|---:|',
    ...samples.map(row => '| ' + row.join(' | ') + ' |'), ''].join('\n'));
