# Sourced by both jobs after choosing the suite and output directory.
# The measured run's overhead: the median of five runs each of the plain
# suite, Supercov without the value probes, and Supercov with them.
median() { sort -n | awk '{ value[NR] = $1 } END { print value[int((NR + 1) / 2)] }'; }
time_runs() {
  local series=$1 from i
  shift
  local elapsed=()
  for i in 1 2 3 4 5; do
    from=$(seconds)
    "$@" > "$out/$series-$i.log" 2>&1 || { echo "$series run $i failed" >&2; return 1; }
    elapsed+=("$(echo "$(seconds) - $from" | bc)")
  done
  printf '%s\n' "${elapsed[@]}" | median
}
plain_seconds=$(time_runs plain timeout 120 "${command[@]}")
unprobed_seconds=$(time_runs unprobed timeout 120 "$SUPERCOV_BIN" -- "${command[@]}")
probed_seconds=$(time_runs probed timeout 120 env SUPERCOV_MUTANTS=1 "$SUPERCOV_BIN" -- "${command[@]}")
# Supercov's own split of one run each: the test command's share (`tests=`)
# apart from setting up and publishing.
timeout 120 "$SUPERCOV_BIN" -- "${command[@]}" > "$out/unprobed.log" 2>&1
SUPERCOV_MUTANTS=1 timeout 120 "$SUPERCOV_BIN" -- "${command[@]}" > "$out/probed.log" 2>&1
