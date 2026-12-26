#!/usr/bin/env bash
# The target runner Self Coverage measures through (self-coverage.yml):
# Supercov runs each test as its binary given `--exact NAME`, and this times
# each, appending its name, seconds and processor seconds to $TEST_SECONDS.
# Given only on the command line, it reaches no project a test runs Cargo in
# itself. Committed, not written by each job: the build job and every slice
# name it by the same path, so the slices reuse the build job's instrumented
# build (Supercov keys a build on the command before its `--`).
#
# One that has not ended after half an hour never will, and is stopped: it
# fails by name, where it held its slice until the job's two hours were over
# (a browser that never answered, 2026-12-25). The longest that ends is a gate
# of about twelve minutes. macOS has no `timeout`.
name=""; previous=""
for argument in "$@"; do
  [ "$argument" = --list ] && exec "$@"
  [ "$previous" = --exact ] && name=$argument
  previous=$argument
done
[ -n "$name" ] && [ -n "${TEST_SECONDS:-}" ] || exec "$@"
# Its seconds and the processor seconds it and its children used: tests run
# side by side, so what one costs a slice is the latter. Then when it started
# and ended (epoch seconds): a test that took minutes of wall time on seconds
# of processor time waited on something, and what else of its slice ran then
# says what (three gates each waited over three minutes beside a twelve-minute
# Worker build on 2026-12-03, and the seconds alone could not say why).
TIMEFORMAT='%R %U %S'
report=$(mktemp)
started=$(date +%s.%N)
command -v timeout > /dev/null && set -- timeout -k 60 1800 "$@"
{ time "$@" 2>&3; } 3>&2 2>"$report"
status=$?
ended=$(date +%s.%N)
read -r real user system < "$report"
rm -f "$report"
awk -v name="$name" -v real="$real" -v cpu="$(awk -v u="$user" -v s="$system" 'BEGIN { print u + s }')" \
  -v started="$started" -v ended="$ended" \
  'BEGIN { printf "%s\t%.1f\t%.1f\t%.1f\t%.1f\n", name, real, cpu, started, ended }' >> "$TEST_SECONDS"
exit $status
