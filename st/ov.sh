#!/bin/bash
# ov.sh <project> <rounds>: installs the project, then rounds.py under Supercov
set -e
case $1 in
  commander-node) repo=https://github.com/tj/commander.js; ref=v15.1.0; setup='npm ci --no-audit --no-fund'; test='node --test'; native='node --test --experimental-test-coverage';;
  commander-jest) repo=https://github.com/tj/commander.js; ref=v12.1.0; setup='npm ci --no-audit --no-fund'; test='npx jest --coverage=false'; native='npx jest --coverage --coverageReporters=text';;
  express) repo=https://github.com/expressjs/express; ref=v5.1.0; setup='npm install --no-audit --no-fund && sudo sysctl -q -w net.ipv4.tcp_max_tw_buckets=0'; test='npm test'; native='npx nyc --exclude examples --exclude test --exclude benchmarks --reporter=text npm test';;
  ufo) repo=https://github.com/unjs/ufo; ref=v1.6.4; setup='corepack enable && pnpm install --frozen-lockfile'; test='npx vitest run'; native='npx vitest run --coverage --coverage.provider=v8 --coverage.reporter=text';;
esac
here=$GITHUB_WORKSPACE; out=/tmp/ov/out; mkdir -p $out
git clone -q --depth 1 --branch $ref $repo /tmp/ov/plain 2>/dev/null; (cd /tmp/ov/plain; bash -c "$setup" > $out/setup.log 2>&1)
python3 $here/st/stepfiles.py /tmp/ov/plain; cp -R /tmp/ov/plain /tmp/ov/measured; export CI=true; env -0 > /tmp/ov/env0
cd /tmp/ov/measured; $here/bin/supercov -- bash -c "$test" > $out/first.log 2>&1 || true
$here/bin/supercov -- python3 $here/st/steps.py $2 $out /tmp/ov/plain /tmp/ov/env0 "$test" "$native" $here/st/v > $out/probe.log 2>&1 || true
cat $out/probe.log | cut -c1-300
sudo chown -R $USER $out; rm -f $out/perf-*.data
ls -la $out | head -40
