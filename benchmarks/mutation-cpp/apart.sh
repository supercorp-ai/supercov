#!/bin/bash
# Runs a test program in a directory and a temporary directory of its own, so that Mull's
# parallel workers do not meet in the files that tests write. The three directories above are
# private too: some tests write ../file. It must be bash: Mull switches a mutant on with a
# variable named after it (cxx_add_to_sub:/a/b.c:1:2), and dash drops such names.
shopt -s nullglob dotglob
d=$(mktemp -d "$APART/XXXXXXXX") || exit 99
mkdir "$d/tmp" "$d/root" || exit 99
IFS=/ read -ra names <<< "${PWD#/}"
kept=$((${#names[@]} < 3 ? ${#names[@]} : 3))
from=$PWD to=$d/root
for ((i = 0; i < kept; i++)); do from=${from%/*}; done
for ((i = ${#names[@]} - kept; i <= ${#names[@]}; i++)); do
  all=("$from"/*)
  ((${#all[@]})) && ln -s "${all[@]}" "$to"
  ((i == ${#names[@]})) && break
  rm "$to/${names[i]}" && mkdir "$to/${names[i]}" || exit 99
  from=$from/${names[i]} to=$to/${names[i]}
done
cd "$to" || exit 99
TMPDIR=$d/tmp TEST_TMPDIR=$d/tmp "$APART_PROGRAM" "$@"
status=$?
rm -rf "$d"
exit $status
