#!/bin/bash
# Runs `claude plugin eval` on a copy of plugins/supercov with evals/plugin as its evals/ folder.
# The evals live outside the plugin folder because the Claude plugin directory refuses shell
# scripts (each case's fixture.sh) inside a plugin it lists.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cp -R "$root/plugins/supercov" "$work/supercov"
cp -R "$root/evals/plugin" "$work/supercov/evals"
status=0
claude plugin eval "$work/supercov" "$@" || status=$?
if [ -d "$work/supercov/evals/results" ]; then
  mkdir -p "$root/evals/plugin/results"
  cp -R "$work/supercov/evals/results/." "$root/evals/plugin/results/"
fi
exit $status
