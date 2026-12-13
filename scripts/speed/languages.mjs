// How much longer a public project's tests take under Supercov than without
// it, for one non-JavaScript project (SPEED_PROJECT names one of `projects`).
// Plain and each binary of SUPERCOV_BINARIES (`name=path,...`) take turns,
// in an order that turns each round (ABBA), after one cold run of each that
// fills the caches. The project's `.supercov` is kept between runs, as an
// agent's loop keeps it, so a compiled language reuses its instrumented build
// as the plain run reuses its own. Each Supercov run writes its answers
// (answers.mjs) so binaries can be compared byte for byte.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const projects = {
  'rust-wide': {test:'cargo test'},
  'rust-semver': {
    repo: 'https://github.com/dtolnay/semver', ref: '1.0.23',
    test: 'cargo test',
  },
  'rust-ripgrep': {
    repo: 'https://github.com/BurntSushi/ripgrep', ref: '14.1.1',
    test: 'cargo test --workspace',
    rounds: 4,
  },
  'rust-bytes': {
    repo: 'https://github.com/tokio-rs/bytes', ref: 'v1.7.2',
    test: 'cargo test',
  },
  'rust-serde-json': {
    repo: 'https://github.com/serde-rs/json', ref: 'v1.0.128',
    test: 'cargo test',
  },
  'python-click': {
    repo: 'https://github.com/pallets/click', ref: '8.1.7',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  'python-h11': {
    repo: 'https://github.com/python-hyper/h11', ref: 'v0.14.0',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  'go-cobra': {
    repo: 'https://github.com/spf13/cobra', ref: 'v1.8.1',
    setup: 'go mod download',
    test: 'go test -count=1 ./...',
  },
  'go-gin': {
    repo: 'https://github.com/gin-gonic/gin', ref: 'v1.10.0',
    setup: 'go mod download',
    test: 'go test -count=1 ./...',
  },
  'ruby-rack': {
    repo: 'https://github.com/rack/rack', ref: 'v3.1.8',
    setup: 'bundle config set --local path vendor/bundle && bundle install --quiet',
    test: 'bundle exec rake test TESTOPTS=--seed=1',
  },
  'python-jinja': {
    repo: 'https://github.com/pallets/jinja', ref: '3.1.4',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3 trio',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  'ruby-liquid': {
    repo: 'https://github.com/Shopify/liquid', ref: 'v5.5.0',
    setup: 'bundle config set --local path vendor/bundle && bundle install --quiet',
    test: 'bundle exec rake base_test TESTOPTS=--seed=1',
  },
  'jvm-gson': {
    repo: 'https://github.com/google/gson', ref: 'gson-parent-2.11.0',
    setup: 'mvn -q -B -DskipTests install -pl gson -am && mvn -q -B test -pl gson',
    test: 'mvn -q -B test -pl gson',
  },
  'jvm-commons-cli': {
    repo: 'https://github.com/apache/commons-cli', ref: 'rel/commons-cli-1.9.0',
    setup: 'mvn -q -B -Drat.skip -Djapicmp.skip install',
    test: 'mvn -q -B -Drat.skip -Djapicmp.skip -Danimal.sniffer.skip -Dcheckstyle.skip -Dspotbugs.skip -Dpmd.skip test',
  },
};

const name = process.env.SPEED_PROJECT;
const project = projects[name];
assert.ok(project, `SPEED_PROJECT names no project: ${name}`);
// SPEED_ARGS gives a variant flags of its own, by label (`{"lines":
// "--metric lines"}`): one binary measured two ways is two variants.
const variantArgs = JSON.parse(process.env.SPEED_ARGS || '{}');
const binaries = (process.env.SUPERCOV_BINARIES ?? '').split(',').filter(Boolean).map((entry) => {
  const [label, path] = entry.split('=');
  return { label, path: resolve(path), args: variantArgs[label] ?? '' };
});
const rounds = projects[process.env.SPEED_PROJECT]?.rounds ?? Number(process.env.SPEED_ROUNDS ?? 2);
const output = resolve(process.env.SPEED_OUTPUT ?? 'speed-languages');
mkdirSync(join(output, 'logs'), { recursive: true });
mkdirSync(join(output, 'answers'), { recursive: true });
const answers = resolve(import.meta.dirname, 'answers.mjs');

function shell(cwd, command, label, mayFail = false) {
  const started = process.hrtime.bigint();
  const result = spawnSync('bash', ['-c', command], {
    cwd, encoding: 'utf8', timeout: 3_600_000, maxBuffer: 1 << 30,
    env: { ...process.env, CI: 'true', SUPERCOV_PHASE_TIMING: '1' },
  });
  const seconds = Number(process.hrtime.bigint() - started) / 1e9;
  writeFileSync(join(output, 'logs', `${label}.log`), `$ ${command}\nexit ${result.status}\n${result.stdout}${result.stderr}`);
  if (!mayFail) assert.equal(result.status, 0, `${label} failed (exit ${result.status}): see logs/${label}.log\n${(result.stdout + result.stderr).slice(-3000)}`);
  return { seconds, status: result.status, text: result.stdout + result.stderr };
}

// Each binary measures its own clone, so one's cache never serves another.
function clone(label) {
  const dir = resolve(output, '..', `project-${label}`);
  if (name === 'rust-wide') {
    mkdirSync(join(dir,'src'),{recursive:true});
    writeFileSync(join(dir,"Cargo.toml"),'[package]\nname="many"\nversion="0.1.0"\nedition="2021"\n');
    writeFileSync(join(dir,'src/lib.rs'),Array.from({length:600},(_,i)=> `pub fn f${i}(n:i32)->i32 { if n > 1 && n < 100 { n+${i} } else { n-1 } }\n#[test] fn case_${i}() { assert_eq!(f${i}(2), ${i+2}); }\n`).join(''));
    shell(dir,"git init -q && git add Cargo.toml src && git -c user.email=bench@example.invalid -c user.name=benchmark commit -qm fixture",`generate-${label}`);
    return dir;
  }
  if (!existsSync(dir)) {
    shell(resolve(output, '..'), `git clone -q --depth 1 --branch ${project.ref} ${project.repo} ${dir}`, `clone-${label}`);
    if (project.setup) shell(dir, project.setup, `setup-${label}`);
  }
  return dir;
}

function newestRun(dir) {
  const runs = join(dir, '.supercov', 'runs');
  if (!existsSync(runs)) return undefined;
  const entries = readdirSync(runs).filter((entry) => statSync(join(runs, entry)).isDirectory());
  entries.sort((a, b) => statSync(join(runs, b)).mtimeMs - statSync(join(runs, a)).mtimeMs);
  return entries[0];
}

function findTimings(value) {
  if (!value || typeof value !== 'object') return undefined;
  if (value.timings && typeof value.timings === 'object' && 'testCommandMs' in value.timings) return value.timings;
  for (const child of Object.values(value)) {
    const found = findTimings(child);
    if (found) return found;
  }
  return undefined;
}

function runTimings(dir, run) {
  const runDir = join(dir, '.supercov', 'runs', run);
  for (const file of readdirSync(runDir).filter((entry) => entry.endsWith('.json'))) {
    try {
      const found = findTimings(JSON.parse(readFileSync(join(runDir, file), 'utf8')));
      if (found) return found;
    } catch {}
  }
  return undefined;
}

const samples = join(output, 'samples.jsonl');
function record(sample) {
  appendFileSync(samples, `${JSON.stringify(sample)}\n`);
  console.log(JSON.stringify(sample));
}

const plainDir = clone('plain');
const dirs = Object.fromEntries(binaries.map(({ label }) => [label, clone(label)]));

function measure(variant, round, kind) {
  if (variant === 'plain') {
    const { seconds, status } = shell(plainDir, project.test, `${kind}-${round}-plain`);
    record({ project: name, variant, round, kind, seconds, status });
    return;
  }
  const binary = binaries.find(({ label }) => label === variant);
  const dir = dirs[variant];
  const { seconds, status } = shell(dir, `${binary.path} ${binary.args} -- ${project.test}`, `${kind}-${round}-${variant}`);
  const run = newestRun(dir);
  assert.ok(run, `${variant} did not produce a coverage run`);
  const timings = runTimings(dir, run);
  record({ project: name, variant, round, kind, seconds, status, run, timings });
}

const variants = ['plain', ...binaries.map(({ label }) => label)];
// The cold runs fill each clone's caches (Cargo's target, Go's build cache,
// Supercov's instrumented build) and are reported apart.
for (const variant of variants) measure(variant, 0, 'cold');
for (let round = 0; round < rounds; round += 1) {
  const order = round % 2 === 0 ? variants : [...variants].reverse();
  for (const variant of order) measure(variant, round, 'warm');
}


// Profiles and executable identities are taken after the timed rounds.
const measured=dirs.new;
for (const mode of ['plain','new']) {
  const cmd=mode==='plain'?project.test:binaries[0].path+' -- '+project.test;
  const base=join(output,'samply-'+mode);
  shell(mode==='plain'?plainDir:measured,process.env.SPEED_SAMPLY+' record --save-only --unstable-presymbolicate -o '+base+'.json.gz -- '+cmd,'sample-'+mode);
}
const names=join(output,'names');
mkdirSync(names,{recursive:true});
const tool=join(output,'check-name');
writeFileSync(tool,`#!/bin/bash
set -eu
file=$(mktemp "${names}/case.XXXXXX")
nm --defined-only "$1" | grep -E 'doctest_main|::main|rust_out4main|rust_out.*4main' > "$file" || true
exec "$@"
`,{mode:0o755});
const copy=join(measured,'.supercov/workspaces/workspace/project-new');
const recorder=join(copy,'.supercov/recorder');
const rustdir=join(measured,'.supercov/cache/rust-target');
const search='-Lcrate='+recorder+' -Ldependency='+recorder;
const env="export CARGO_TARGET_DIR='"+rustdir+"' SUPERCOV_RUST_EVIDENCE_DIR='"+join(measured,'.supercov/control')+"' RUSTFLAGS='--cap-lints=allow "+search+"' RUSTDOCFLAGS='"+search+" --test-runtool "+tool+"'; ";
const result=shell(copy,env+project.test+' --doc','names');
const files=readdirSync(names);
const symbols=files.map(f=>readFileSync(join(names,f),'utf8'));
console.log('executable count',files.length,'with id',symbols.filter(s=>s.includes('doctest_main')).length, symbols.slice(0,2));
