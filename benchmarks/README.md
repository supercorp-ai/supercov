# Compare coverage and mutation testing

Run the workflows from the repository root with GitHub CLI. A fork with Actions
enabled also works. Record the workflow URL and revision with each result. A
project name selects a pinned checkout, its test command and a comparison tool.

## Coverage

The target for each language is at most 1.05x the plain test time. For a small
comparison of the current code on main with the previous release, run

```sh
node scripts/speed/languages.mjs --projects
gh workflow run coverage-competitors.yml --ref main \
  -f projects='swift-rainbow python-jinja-slipcover' \
  -f before_ref="$(git describe --tags --match 'v[0-9]*.[0-9]*.[0-9]*' --abbrev=0)" \
  -f rounds=5
```

Omit `projects` for the whole matrix. Omit `before_ref` to compare plain
tests, the other tool and one Supercov revision. The revision defaults to
the dispatch commit. Set `supercov_ref` to test another revision with the
same [benchmark commands](../scripts/speed/languages.mjs).

Every project and tool pair runs on one Linux machine. The order reverses
each round. Read first runs, repeats and edits separately. First runs start
from the checkout and relevant caches as setup left them. Repeats keep builds.
Each edit changes one source file. The report uses the median for each
command and the geometric mean of the per-case ratios for each language.
A language can meet the target while some projects still miss it. The
summary counts languages both ways, by their average and by requiring
every included case to meet the target. The last column requires all
three timings to meet it. A separate count includes only cases with
checked test totals and no reported measurement limits.

The workflow summary lists exclusions, test count checks and milliseconds
to save on first runs, repeats and edits. It ranks cases by the largest
gap in any phase. To regenerate it, set `RUN` to the run number in
the Actions URL and use the checkout that supplied the workflow.

```sh
scores=$(mktemp -d)
gh run download "$RUN" --pattern 'score-*' --dir "$scores"
cp "$scores"/score-*/score-*.json "$scores/"
PROJECTS=$(node scripts/speed/languages.mjs --projects | jq -R . | jq -cs .) \
  node scripts/speed/coverage-summary.mjs "$scores"
```

For a subset, set `PROJECTS` to a JSON array of the cases requested. A failed
command, a missing round or inconsistent totals cannot establish a win. Go
checks package names while timing and compares individual test outcomes in
a separate, untimed run.

Every recorded coverage summary must account for its total number of tests.
The saved counts of passed, skipped and todo tests must stay the same across
builds, rounds and edits, including warm-ups. Where both count individual
tests, the benchmark also checks passes and skips against the runner. This
covers Dart, Flutter, JUnit, VSTest, Swift, pytest, standard libtest suites,
Jest, Vitest and Node’s test runner without todo cases. A mismatch excludes
the case even when all timed commands printed the same result. CTest counts
programs and TAP can count assertions. Those totals are compared across
commands separately from the outcomes saved by Supercov.

### Check the answers

When `before_ref` is set, the workflow compares the normalized exports
after timing. It checks the first two repeat samples from each build. It
also compares each test separately so that changes in one test cannot be
hidden by variation in another. If the same test varies, the comparison
checks individual hits, decision vectors, logical vectors and test outcomes.
For example, a test may take a random branch in every run yet consistently
lose coverage of a different line. A hit present in both samples from one
build and absent in both from the other counts as a difference.

A difference that repeats in both samples excludes that case from the
ranking. When only one sample per build is available, a difference in
that pair also excludes the case. The summary distinguishes single
matches and variation within a build. Inspect variation before claiming
a speedup. Two samples can differ by chance, especially in randomized
suites. Neither an exclusion nor a timing proves an accuracy regression.

Download the project artifact as well. This example compares both repeat
samples of Rainbow when `before_ref` was set.

```sh
out=$(mktemp -d)
gh run download "$RUN" --name swift-rainbow --dir "$out"
for suffix in '' '-2'; do
  node scripts/speed/canonical-answers.mjs \
    "$out/answers/before$suffix.json" "$out/answers/supercov$suffix.json"
done
```

A difference needs investigation. Compare the two samples from each build
with one another too. Check which test, phase, hit or ordered decision vector
changed. Randomized inputs and concurrent tests may require a separate replay
with fixed inputs. Matching test totals alone cannot establish equal coverage.
The quick export checks saved attempts before normalizing their IDs. It
includes the test index, even skipped tests and tests without hits. For
individual line, decision and test queries, follow [the full comparison](../docs/performance.md#prove-a-speed-up-changes-nothing).

## Mutation testing

Use a complete measured run plus the strong pass. Check how many changes
each tool tried and compare the verdicts for the same changes. A different
set of mutants, a missing verdict or a timeout can affect the comparison.
The [results and known disagreements](../docs/mutation.md#compared-with-the-established-tools)
describe each tool's scope.

| Language or runner | Workflow | Comparison |
| --- | --- | --- |
| JavaScript and TypeScript | [mutation-vs-stryker](../.github/workflows/mutation-vs-stryker.yml) | StrykerJS |
| Python | [mutation-python](../.github/workflows/mutation-python.yml) | mutmut |
| Rust | [mutation-rust](../.github/workflows/mutation-rust.yml) | cargo-mutants |
| Java and Kotlin | [mutation-jvm](../.github/workflows/mutation-jvm.yml) | PIT |
| Go | [mutation-go](../.github/workflows/mutation-go.yml) | Gremlins |
| Ruby | [mutation-ruby](../.github/workflows/mutation-ruby.yml) | mutant |
| PHP | [mutation-php](../.github/workflows/mutation-php.yml) | Infection and Pest |
| C# | [mutation-csharp](../.github/workflows/mutation-csharp.yml) | Stryker.NET |
| Dart and Flutter | [mutation-dart](../.github/workflows/mutation-dart.yml) | mutant |
| C and C++ | [mutation-cpp](../.github/workflows/mutation-cpp.yml) | Mull |
| Swift | [mutation-swift](../.github/workflows/mutation-swift.yml) | Muter |

```sh
gh workflow run mutation-vs-stryker.yml --ref main -f project=defu -f supercov_ref=main
gh workflow run mutation-cpp.yml --ref main -f project=cJSON
gh workflow run mutation-swift.yml --ref main -f shared=true
```

On Dart and Flutter, the report rejects timings when mutant's baseline
has failing tests or excluded test files. The edit appends a comment to
one file. Supercov must report the same nonzero test count in both runs,
and each tool must repeat its own set of changes in that file. The report
compares verdicts only for changes with a unique match in both directions.

On Swift the default run measures each tool's full set of changes in the
chosen files. Use `shared=true` to time the changes both tools can make.
The benchmark first collects both reports outside the timed rounds. It
compares source edits byte for byte, regardless of verdict. Muter can
disable an operator only for a whole line. If that would also disable a
shared change, both tools leave it out and the summary counts it.

The tools then take turns from a fresh build, including coverage. Each
round must report a verdict for every selected edit and no extra edits.
The `shared seconds` field measures this subset. Keep it separate from
`mutants seconds`, which measures the default workload. The tools can
choose different tests for the same edit.

On Rust, `-f timing=true` runs the tools in turns on the same machine.
After the clock stops, the benchmark exports the weak and strong results
and checks every mutant against cargo-mutants' plan and verdict for that
round. Each crate's artifact includes `times.jsonl` and `agreement.json`.
A timeout counts as a detection. The report lists differences in what
compiled separately. Missing results or conflicting detections fail the job.

Both Rust tools use the `serde` feature on hex and semver and the `arbitrary`
feature on smallvec so the modules under test are compiled. The stable
toolchain cannot build smallvec's nightly-only `specialization` module.
Supercov omits that file from this build and cargo-mutants gets the same
exclusion. These workloads differ from earlier runs with default features.

On Python, `-f timing=true` checks each round against mutmut's edit list
and replays disputed changes in plain pytest after timing. Each project's
`agreement.json` lists the original verdicts and the direct observations
for those edits. A change that makes the same test pass and fail can be
reported as variable. See the [replay checks](mutation-python/README.md).
The default mode still runs the full matrix of tests and changes.

On C#, the default suite and the `web` option time the full workloads.
For eShop, Supercov can mutate code in several projects while Stryker.NET
targets Web. The additional `web-only` option limits Supercov to files
under `src/Web/` and checks that Stryker.NET stayed in that directory.
It charges Supercov for listing and selecting files. The summary records
the file list, selection time and mutation counts. Both modes use the same
functional tests. Even within one directory the tools can make different edits.

After timing, the benchmark
uses the same Roslyn sources and compiler requests to export full source
edits to `edits.jsonl`. A pair must have a unique match on file, span,
original source and replacement, including whitespace. If different target
frameworks produce different edits for one ID, the summary lists it under
`multipleReplacements` and leaves it out. `pairs.jsonl` records both rounds and the
Stryker.NET result, including inconclusive outcomes. Only a kill or survival
from both tools counts toward agreement. Timeouts and uncovered changes are
listed separately. For disagreements in either round the benchmark applies
the exact edit once in a clean clone and runs the same test selection.
For VSTest the replay checks the same test IDs and skipped cases in the TRX
reports, including explicit NUnit cases omitted from the console totals.
A build failure leaves the dispute unresolved.

On C and C++, look at the separate uncached Mull run for verdicts
and the JSON Lines files for each timed round. The report flags Supercov
results that varied between rounds. Reproduce unexplained differences by
applying one change at a time and running the same tests without either tool.

### Checking PHP mutation verdicts

The PHP benchmark runs each tool on its usual workload. After timing, it
checks Supercov's exports against the engine's exact edits and the totals
from every command. With Infection it matches the path, operator, original
bytes and entire changed file. Only a unique match with a kill or survival
on both sides counts toward agreement. Timeouts, errors, changes without
coverage and duplicate programs have their own counts. The summary lists
every disagreement and every verdict that varies across rounds. Pest only
reports totals. Its results cannot be matched edit by edit.

The summary keeps the raw times for sebastian/diff and omits the speed
ratio. PHPUnit can load its own copy of this package before Infection
applies a change, so a passing test may have run the original code.
