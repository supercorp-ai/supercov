#!/bin/bash
# t.sh <project> <runs>
set -e
S=$PWD/st; mkdir -p /tmp/tl/out
case $1 in
  commander-node) git clone -q --depth 1 --branch v15.1.0 https://github.com/tj/commander.js /tmp/tl/p; (cd /tmp/tl/p && npm ci --no-audit --no-fund --silent); export TIMED="node --test";;
  express) git clone -q --depth 1 --branch v5.1.0 https://github.com/expressjs/express /tmp/tl/p; (cd /tmp/tl/p && npm install --no-audit --no-fund --silent); export TIMED="npm test";;
esac
sudo sysctl -q -w kernel.perf_event_paranoid=-1 kernel.kptr_restrict=0 kernel.perf_event_max_sample_rate=20000 kernel.perf_event_mlock_kb=8192 || true
python3 $S/timeline.py $PWD/target/release/supercov /tmp/tl/p $2 /tmp/tl/out
