#!/bin/sh
# Runs a test program in a directory and a temporary directory of its own, so that Mull's
# parallel workers do not meet in the files that tests write
d=$(mktemp -d "$APART/XXXXXXXX") || exit 99
mkdir "$d/tmp" && ln -s "$PWD"/* "$d" 2>/dev/null
cd "$d" || exit 99
TMPDIR=$d/tmp TEST_TMPDIR=$d/tmp "$APART_PROGRAM" "$@"
status=$?
rm -rf "$d"
exit $status
