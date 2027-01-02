# Mutation testing

Coverage says which code the tests ran. It does not say whether they would
notice that code doing the wrong thing. Mutation testing asks that directly:
it makes small changes to the source, one at a time (`a < b` becomes
`a <= b`, a `return` gives `0`, a call is removed), and checks whether a test
fails. Each change is a **mutant**. A mutant a test fails on is **killed**; one
every test passes with **survived**, and points at a check no test makes.

Supercov makes the mutants each language's established tool makes, so its
counts and verdicts can be compared with that tool's:

| Language | Mutants of | Support |
| --- | --- | --- |
| JavaScript, TypeScript | StrykerJS 10.1.1 | Full, under nine runners |
| Python | mutmut 3.8.1 | Full, under pytest and `python -m unittest`, on Linux and macOS |
| Rust | cargo-mutants 27.1.0 | Full, under `cargo test` (libtest and doctests) and cargo-nextest |
| Java, Kotlin | PIT 1.17.1, its default mutators | Full, under JUnit 5, JUnit 4, Kotest, Spock and TestNG, with Maven, Gradle and Ant |
| Go | Gremlins 0.6.0, every mutator | Full, under `go test` |
| C# | Stryker.NET 5.2.0, its Standard level | Full, under xUnit, NUnit and MSTest, on .NET 5 and later |
| Ruby | mutant 0.17.1, light operators | Full, under RSpec, Minitest, test-unit and Cucumber, on Linux and macOS |
| PHP | Infection 0.35.16, its default profile | Full, under PHPUnit, Pest and ParaTest |
| Dart | The rules of `package:mutant` 0.1.0 | Full, under `dart test` and `flutter test`, on the Dart VM |
| C, C++ | Mull 0.40.0, its default mutators, and five of Supercov's own | Full, under GoogleTest, Catch2, doctest, Boost.Test, CppUTest, Unity, `ctest` and any test program |
| Swift | Muter 17, all eight operators | Full, under XCTest and Swift Testing with `swift test`, on Linux and macOS, and with `xcodebuild test` |

Each language was validated against its tool on public projects (see
[Compared with the established tools](#compared-with-the-established-tools)).
On Windows, Python's and Ruby's mutants are listed and the weak report reads them, but
the strong pass does not run them: their drivers fork the loaded suite, which
Windows cannot, so each is counted "not run" under its runner.

```sh supercov-example
npx supercov mutants -- npm test
npx supercov mutants --diff origin/main
```

## Weak and strong mutation

Supercov answers in two steps.

**Weak mutation** reads the run you already measured. Nothing runs again. For
each mutant it says how far the tests got toward killing it:

| Status | Meaning |
| --- | --- |
| `not-reached` | No test ran the mutated code |
| `not-infected` | A test ran it, and every evaluation gave the mutant the same value as the original: these tests cannot kill it |
| `infected` | Some evaluation gave the mutant another value: a candidate kill, not a kill |
| `unknown` | The run cannot tell, such as code whose values it did not record |
| `equivalent` | No input can make it differ, shown from the code alone |

A `not-infected` mutant is a certain survivor, and its reason says what is
missing: `a never equal to b` for `a < b` made `a <= b` means no test tries
the boundary. The weak score is `infected / (infected + not-infected +
not-reached)`, with unknown and equivalent mutants left out. A run that
recorded no values, as Dart's and Swift's do not, has none.

**Strong mutation** (`mutants test`) runs the tests again with each mutant
switched on and records what the established tools record:

| Verdict | Meaning |
| --- | --- |
| `killed` | A test failed with the mutant in place |
| `survived` | Every test that could kill it passed |
| `timeout` | A test hit its time, evaluation or JVM heap limit with the mutant in place |
| `no-coverage` | No test ran the mutated code |
| `equivalent` | No test can tell it from the original, proven before running it; left out of the score |
| `unviable` | The mutant does not compile (Rust, Go, C#, Dart and Swift); counted apart and left out of the score |
| `unplaceable` | No switch could be placed for it in the pass's build (JavaScript), so it was not run; counted apart and left out of the score |
| `error` | The pass could not give it a verdict, with the reason; left out of the score |

The mutation score is `(killed + timeout) / (killed + timeout + survived +
no-coverage)`, as StrykerJS computes it. It appears only after a strong pass
and is never estimated from weak results. Both scores are shown beside
coverage and never change a coverage figure.

The strong pass is cheaper than running every test against every mutant
because the measured run already holds what the established tools learn in a
first pass of their own:

- a mutant no test reached is `no-coverage`, and one no test infected is
  `survived`, without running anything;
- every other mutant runs only against the tests whose own evidence shows they
  reached or infected it, the likeliest killer first, and stops at the first
  failure.

- a JavaScript or TypeScript mutant whose file compiles to the same code as
  the original is `equivalent`, and is not run; mutants whose files compile
  to the same code as each other run once, and each takes that run's verdict
  (see Equivalent mutants, below).
- a Rust mutant whose candidate tests all pass, where no test process ever
  ran its mutated code, is `no-coverage` with the reason
  `not-reached-mutated`, not `survived`: its tests ran something built apart
  from the pass, such as a Worker's wasm that `wrangler dev` built, and could
  not have failed. A switched build's processes say when they first evaluate
  their mutant; a mutant built on its own, a `wasm-pack test` pass, and one
  resumed from candidates an earlier pass ran are judged as before.
- a Rust Worker that a `cargo test` suite starts with `wrangler dev` runs
  its mutants switched on, as the measured run serves it: built once per
  pass from the `[build] command` (`worker-build`, or a script that runs
  it), each test's mutant switched on in the Worker's wasm, so its verdicts
  are those of a Worker built with the mutant. A mutant that does not
  compile for wasm is built on its own.
- a Rust Worker that a Playwright suite starts with `wrangler dev` is built
  in the suite's copy with its mutants switched in, as the suite's own
  `wrangler dev` builds it, and each request runs the mutant its test names.
  The Worker's wasm has one switch, so requests with different mutants take
  turns: a request waits while the Worker serves another mutant's, until
  their handlers and `waitUntil` work end. A request that names no test (a
  Durable Object's, a readiness check) waits for none. Limit: a request a
  test leaves running (a stream, a long poll it never reads to the end)
  holds its mutant until the Worker ends it, and other tests' requests wait
  for it, past their time limits where it outlasts them. A mutant whose evaluations
  pass the hit limit makes its request fail, a kill.

Each of these shortcuts is exact. Where the run cannot prove a test is
irrelevant, the test runs.

### Equivalent mutants

Some mutants change the source without changing the program: a branch that
can never run emptied, `if (false)` made `if (false)` again, `"a".trim()`
made `"a"`. No test can kill them, yet each one used to run every test
that reached it and then waited in the survivors for someone to dismiss it.

Before a strong pass runs a JavaScript or TypeScript mutant, Supercov
compiles its file twice -- once as written, once with the mutant -- with the
same optimising compiler and the same options (oxc's minifier, built into
Supercov, with every assumption that could change behaviour turned off),
and compares the two outputs. Where they are identical the mutant is the
original program, so it is `equivalent`: not run, not a survivor, and out of
the score. This is Trivial Compiler Equivalence (Papadakis et al., ICSE
2015). It only ever says `equivalent` on an exact match; anything else, a
file it cannot compile included, runs as before. Two mutants of one file
that compile to the same code are one program: the pass runs one of them and
gives the other the same verdict.

There is nothing to set up or turn on. The pass says what it spared:

```text
[supercov] 10 mutant(s) proven equivalent: each compiles to the same code as the original, so no test can tell it apart; 10 of them would have run and did not
[supercov] 6 mutant(s) compile to the same code as another mutant, which runs once and gives them its verdict
[supercov] about 1 s of test time saved by not running them
```

Its summary says the same, and each one says why where it is listed:

```text
$ supercov runs latest mutants src/shapes.ts:13
13:7  ConditionalExpression  infected  strong: equivalent
  empty → true
  why: `empty` was false at least once (opposite-value)
  strong: equivalent: compiles to the same code as the original: no test can tell it apart, so it was not run
  id:  src/shapes.ts:13:7-13:12:ConditionalExpression:true
```

Here `if (empty) { return "none"; } return "none";` returns `"none"` whichever
way the test goes, so making it `true` changes nothing. A mutant that takes
another's verdict says whose: `compiles to the same code as <id>, which ran
for both`.

The markdown and HTML reports fold them into a section of their own, apart
from the survivors. A file that does not compile (a syntax Supercov's parser
does not take) is named, and its mutants run as before:
`could not compile 1 file(s) to compare their mutants' code, so their mutants run as before: src/legacy.js`. So is a file
whose mutants would take longer to compile than to run, such as a
generated file with thousands of mutants.

### How this differs from coverage

A line can be covered, its branch taken both ways, and still have no test that
checks its result. Coverage counts that line as done; a `not-infected` or
`survived` mutant on it says it is not. A mutant on code no test runs is
`not-reached`, the same gap `runs latest gaps` already lists, so the mutants
worth reading first are the reached ones that survive.

## Commands

### Test the tests

```sh supercov-example
npx supercov mutants -- npm test
```

`supercov mutants` measures the command with the probes that record the values
its mutants' verdicts read (`SUPERCOV_MUTANTS=1`), lists the mutants, and runs
the strong pass. Without `--` it uses the latest run's command, and with no
run, the command `supercov test` finds. The pass's
summary gives the mutation score, every verdict counted, and ends with the
mutants the tests let survive.

- **Unchanged checkout.** The next `supercov mutants` reads the same run again
  and runs nothing it already decided. With `--shard` it saves into a run of
  its own, so that each job's share is saved into a run no other job writes:
  made from the newest run of the checkout whose command passed, without
  measuring again (`not measuring: the checkout is unchanged since run r4, so
  this shard saves its verdicts into run r9, made from it`), or, where none
  passed, from the newest whose command failed only because tests failed,
  which are no candidates (`continuing from run r4, whose command failed: 1
  test failed while measuring and is not a candidate: checkout > pays`), or
  measured where there is none, saying why (see
  [A pass split across jobs](#a-pass-split-across-jobs)).
  An earlier run measured on the same files, byte for byte, keeps every
  verdict a pass reached, whatever the two measurements recorded: a test
  whose path depends on the time, or that failed in one of them, moves no
  verdict.
- **A baseline of the checkout.** A shard prefers a compatible merge that
  covers more of the command's tests than a single part does. Without a run
  of the command, it can reuse an unchanged checkout's baseline, such as a
  weekly merge restored into `.supercov/runs`. It keeps all tests from a
  merge of the same command, or only the test files the command names (by
  path or suffix) if the baseline holds them all. Failed tests are excluded
  from its candidates. If no compatible baseline covers the command, Supercov
  measures it. A changed checkout can use `tests affected --files` to choose
  which specs to measure.
- **After an edit.** A new commit runs only the mutants whose verdict could
  have changed. `supercov mutants` measures the checkout again and keeps an
  earlier run's verdict for each mutant where nothing it depends on changed;
  the earlier runs are those of the same command, dependencies and
  configuration in `.supercov/runs` (a baseline restored there among them),
  newest first, so a pass split across jobs, each holding part of the
  verdicts in its own run, is kept whole. A verdict is found by its mutant's
  code, not its line: a line added above a function keeps its mutants'
  verdicts. A kill is kept where the test that killed it still reaches the
  mutated code and runs as it did; a survival where every candidate test it
  has now ran with it then and runs as it did; a timeout, an error, a kill
  no record names a test for, and a mutant whose own declaration changed run
  again. A test runs as it did where nothing changed that it could run with
  the mutant switched on, which may be code it never ran without (a function
  no test calls that a mutant sends a test into counts): for a JavaScript or
  TypeScript test run in its runner's process (Jest, Vitest, Mocha, ...),
  nothing its imports load and its code can name; for a Rust test, nothing
  its own function can name in any Rust file (a trait implementation's
  method counts where its type is named, as the language calls it
  unnamed); for a Python, Ruby or Dart test, no code its imports load; for any other (a Playwright test, a mutant a
  server starts with), `runs latest tests affected` finds it unaffected and
  no code but tests' changed. The summary says how many verdicts were kept,
  from which runs and commits (`26 verdict(s) kept from run r5 (commit
  1a2b3c4), which took 25 test run(s) to reach: nothing they depend on
  changed`), and
  how many were not, by why (`13 earlier verdict(s) not kept, so run again:
  13 a test that could kill them loads code that changed, which they could
  lead it into`); `runs <id> mutants` says where each kept verdict was
  reached (`carried from run r5 (commit 1a2b3c4)`). On a fixture's eight
  commits it ran 72 mutants where passes from nothing ran 201, every verdict
  the same; `docs/design/strong-mutation.md` ("After an edit") has the rules
  and why they hold.
- **Interrupted.** Each verdict is saved as it is made. A pass stopped by
  Ctrl-C, a killed job or a test worker that never ended keeps what it
  decided, and the next pass runs only the rest. Sent SIGINT or SIGTERM, the
  pass stops every process it started and ends within seconds: one that has
  not ended 8 s after the signal is ended, what it decided saved first.
- **Order and budget.** The cheapest mutants run first, by the recorded times
  of the tests each runs against, so a pass cut short has decided as many as
  it could. `--budget <seconds>` is the whole command's, measuring and
  planning included: once it is spent the pass stops and ends as a finished
  one, its verdicts saved, so a job ends when its budget says. Nothing is
  judged once the pass begins to stop: a test the stop cut short says nothing
  of its mutant, which is left for the next pass. The summary
  says how many mutants it left for the next pass (`budget of 2400 s spent:
  812 mutant(s) left without a verdict, for the next pass`), and, where
  measuring took half the budget or more, what it took (`measuring took 310 s
  of the 450 s budget, which leaves the pass 140 s`). A measurement is never
  cut short, since one stopped halfway records nothing: one that outlasts the
  budget leaves the pass nothing, and the pass runs nothing.
- **Progress.** Every 15 s a running pass says on stderr how far it got
  (`[supercov] strong pass: 41 of 120 mutants (30 killed, 1 timed out, 9
  survived, 1 didn't compile, 0 errors), 12m04s; about 23m10s left; 19m30s of
  the 330m00s budget used`): counts that stop moving while the time goes on
  are a pass that is stuck, not slow. Standard output is unchanged.
- **Partial progress.** A mutant a pass left open keeps the candidate tests
  that already passed with it, saved with the run's verdicts, and the next
  pass runs it only against the rest (`37 mutant(s) resume where earlier
  passes left them, with 4 of 15 candidates left (the median)`): a kill needs
  one failing candidate, a survivor every candidate passing, and the ones
  that passed did. The candidates are kept as verdicts are, after an edit, a
  merge and in a later round: a candidate a change could reach runs again.
  The Playwright driver records them.
- **A first tier.** A Playwright mutant with more candidates than its first
  tier holds (32, or more where the run's kills come later, or as many as
  take 60 s of their tests' time, at least four, whichever comes first)
  runs against that tier first, every such mutant before any runs the rest. One the tier
  lets live is `survived-so-far` until the rest runs, in the same pass where
  it has the time: listed with the survivors as such, never in the score
  (`docs/design/strong-mutation.md`, A first tier, then the rest).
- **Exit codes.** `0` with an answer; `1` when `--fail-on` or `--critical`
  finds a mutant; `2`, after the answer, when the measured command failed (a
  failing test kills nothing, so the verdicts cannot gate) or no mutant could
  be run (each is an `error`, and no test passed with any of them). A run that recorded no test is refused with exit `2`.

The steps can also be taken one at a time:

```sh supercov-example
npx supercov -- npm test                         # a plain run: no cost for mutants
npx supercov runs latest mutants                 # weak mutation, from the run
npx supercov runs latest mutants test            # strong mutation, saved into the run
npx supercov runs latest mutants --status survived
```

A plain run lists its mutants from its sources the first time they are asked
for. Without the value probes, a mutant whose verdict needs a recorded value
is `unknown`, and the strong pass runs it.

### Read the mutants

```sh supercov-example
npx supercov runs latest mutants                              # a table of files and the scores
npx supercov runs latest mutants src/billing.ts               # one file's mutants, by line
npx supercov runs latest mutants src/billing.ts:42            # one line's, with their reasons and ids
npx supercov runs latest mutants --status not-infected,not-reached
npx supercov runs latest mutants --mutator EqualityOperator
npx supercov runs latest mutants --json                       # the coverage.mutants reply, a page at a time
npx supercov runs latest mutants --format jsonl --output mutants.jsonl
```

After a strong pass, each mutant shows its verdict beside its weak status, the
mutation score appears with every verdict counted, and `--status` also takes a
verdict (`survived`, `killed`, `timeout`, `no-coverage`, `error`,
`unviable`). The table of files puts first the files with the most mutants a
test reaches and does not infect. A listed mutant shows its change as
`original → replacement`, or by the part it changes where the code is long
(`….slice(0, maxUsers) → …`). `--kind`, `--runner`, `--tag`, `--title` and
`--test-file` read the verdicts of those tests alone.

### Gate a pull request

`--diff <base>` keeps the mutants on lines the change added or modified since
it left `<base>`, and lists first the ones its tests leave alive:

```sh supercov-example
npx supercov runs latest mutants --diff origin/main
npx supercov runs latest mutants --diff origin/main --format markdown --output mutants.md
npx supercov runs latest mutants --diff origin/main --fail-on not-infected,not-reached
npx supercov mutants --diff origin/main --fail-on survived
npx supercov mutants --diff origin/main --format markdown --output mutants.md
```

- `--format markdown` writes a pull request's comment, ready to post as it
  is: the counts, the change's lines of code no test ran, then up to 25
  mutants left alive with where they are, what they change, how many of the
  run's tests ran their line and why, and the command that lists the rest.
  Once a strong pass gave verdicts, it has the mutation score and lists the
  survivors. Those that only change a log line are folded in a `<details>` of
  their own, and so are those `survived so far` (counted apart, never with
  the survivors). `supercov mutants` takes `--format markdown` and
  `--output <file>` too, and writes its own answer that way.
- A survivor that only changes a log line (its change lies wholly inside the
  arguments of `console.*`, of a method named `info`, `warn`, `error`,
  `debug`, `trace` or `log`, or of what makes a logger: `createLogger(...)`,
  `getLogger(...)`, `pino(...)`, and `.child(...)` of a logger) is still
  `survived`, but marked `(only changes a log line)` (`logOnly` in JSON) and
  counted on its own: `survived 185 (109 only change a log line)`. Triage can
  set those aside.
- `--fail-on` exits `1` when a mutant asked about has one of the statuses
  given. On `runs latest mutants` they are weak statuses, from the run alone;
  on `supercov mutants` and `mutants test` they are verdicts: `survived`,
  `timeout`, `no-coverage` and `error`. A second `mutants test` over the same
  run runs nothing already decided, so it can gate on the first's verdicts.
- The change is the commit the run measured against its merge base with
  `<base>`. A run with uncommitted changes is compared as the working tree,
  and the output says so. A base git does not know, as in a shallow checkout,
  exits `2`: fetch it (`fetch-depth: 0`).

In GitHub Actions, one step tests the change's mutants, comments with the
survivors and marks their lines in the diff; it fetches the base itself:

```yaml
permissions:
  contents: read
  pull-requests: write

steps:
  - uses: actions/checkout@v6
  - run: npm ci
  - uses: supercorp-ai/supercov/mutants@v5
    with:
      command: npm test
      fail-on: survived
```

See [Mutants on a pull request](cli.md#mutants-on-a-pull-request) for its
inputs and outputs.

### Critical code and accepted mutants

```sh supercov-example
npx supercov runs latest mutants test --critical "src/auth/**" --fail-on survived
npx supercov runs latest mutants test --shard 1/4
npx supercov runs latest mutants test --plan --json
```

- `--critical <glob>` (repeatable): every mutant in those files must be killed
  or accepted, or the command fails.
- `--shard k/n` runs one of n shares of the mutants, of about the same cost,
  for parallel jobs (see
  [A pass split across jobs](#a-pass-split-across-jobs)).
- `--budget <seconds>` stops the pass once that time is spent since the
  command started, its verdicts saved, and leaves the rest for the next pass.
- `--timeout-factor <x>` (or `SUPERCOV_STRONG_TIMEOUT_FACTOR`) sets a
  Playwright test's time limit when it runs with a mutant: x times its
  baseline, + 5 s (default 1.5, StrykerJS's `timeoutFactor`). See
  [Playwright](#javascript-and-typescript).
- `--plan` prints what would run, and runs nothing.

Some mutants no test can tell apart from the original. Accept them in
`supercov.accepted.json` at the project root:

```json
[
  { "id": "src/quota.ts:12:21-12:26:EqualityOperator:>=", "reason": "n is never 0 here: the caller returns early" }
]
```

An accepted mutant still runs, is shown as accepted, and never fails the
command. An entry whose mutant is killed or no longer exists is listed as
stale; one that names no mutant of the run at all, such as an id written
against other source, is also in `gate.goneAccepted`. A mutant with no
verdict in this pass, such as one in another job's share, is not judged.
`runs <run-id> mutants` reads the file too, on a merged run as on any other:
its `--json` gives each accepted verdict its reason (`strong.accepted`), and
its `--format markdown` folds the accepted survivors apart from what the
tests leave alive.

A mutant's id is its file, its span, its mutator and what it becomes, so
lines added above its function change it. Give an entry the mutant's
`anchor` as well, and it finds the mutant wherever its function moved:

```json
[
  { "id": "src/quota.ts:12:21-12:26:EqualityOperator:>=", "anchor": "3f9a0c2e71d4b85a", "reason": "n is never 0 here: the caller returns early" }
]
```

A failing mutant's anchor is in the gate of `--json` (`gate.failing[].anchor`),
and each verdict's in `mutants --json` and `--format jsonl` (`strong.anchor`).
`mutants accept` writes the entry, anchor included:

```sh supercov-example
npx supercov runs latest mutants accept "src/quota.ts:12:21-12:26:EqualityOperator:>=" --reason "n is never 0 here: the caller returns early"
npx supercov runs latest mutants accept --anchors
```

A mutant may be named by its id or its anchor, and an entry already there
for it takes the new reason. `--anchors` gives each entry that names a
mutant of the run by its id the anchor it lacks, and changes nothing else;
the gate lists the entries still without one in `gate.unanchoredAccepted`.
The anchor is the mutant's place in the text of the function or declaration
it sits in: an edit inside that function gives it a new one, and the entry
is then listed as stale, to judge again. An entry found by its anchor whose
id moved is listed in `gate.movedAccepted`.

### A pass split across jobs

A large application suite's strong pass can be split across machines. Each
job measures the whole suite and runs its share of the mutants; a last job
merges the runs, and the merged run holds every job's verdicts. A pass whose
budgets leave mutants undecided goes on in another round, the same workflow run
again on the same commit, and later commits go on from where the last round
ended:

```yaml
# Each of four jobs (matrix.shard 1 to 4):
- uses: actions/cache/restore@v4
  with:
    path: .supercov/runs
    key: mutants-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}
    restore-keys: |
      mutants-${{ github.sha }}-
      mutants-
- run: npx supercov mutants --shard ${{ matrix.shard }}/4 --budget 2400 -- npm test
- uses: actions/upload-artifact@v4
  with: { name: "mutants-${{ matrix.shard }}", path: .supercov/runs, include-hidden-files: true }
# Then one job:
- uses: actions/download-artifact@v4
  with: { pattern: "mutants-*", path: .supercov/runs, merge-multiple: true }
- run: npx supercov merge
- run: npx supercov runs latest mutants --status survived
- run: npx supercov runs clean --keep 5 # this round's four runs and their merge
- uses: actions/cache/save@v4
  with:
    path: .supercov/runs
    key: mutants-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}
```

Run `supercov docs ci-mutants` for a workflow that measures the suite once,
uploads the baseline, and merges the shard artifacts.

The cache key names the round, so each round saves its own; a round restores
the latest one saved for its commit, or else the latest one saved.

`supercov mutants --shard k/n -- <command>` is `supercov -- <command>` with
the mutants' probes on, then `runs latest mutants test --shard k/n`, keeping
earlier verdicts as after an edit. On a checkout unchanged since a run it
restored, it measures nothing, as below. Give the command after `--` when
the merged runs' commands differ. Every job must use the same commit and
dependencies, as for any
merge ([CLI reference](cli.md#combine-shards)).

- **The shares.** Every job deals the same split, whatever its own
  measuring found: a mutant's share follows from its id alone (a hash of
  it), so each mutant is in exactly one share, decided or not, and the
  shards' verdicts add up to the merge's. A split read from each job's own
  measurement, as up to 4.29.19 (the costliest dealt first), differed where
  the suite covers a little differently from run to run (randomized inputs,
  timing): some mutants ran in two jobs and some in none.
- **The budget.** `--budget <seconds>` ends a job in time without a
  `timeout` around it: it counts from the command's start, measuring
  included, and past it the pass stops, saves what it decided, and exits as
  a finished pass: `0`, or what `--fail-on` makes it. A pass that does not
  end within 8 s of its budget's stop is ended, its verdicts saved, still
  with `0` (`2` where it gates with `--fail-on` or `--critical`, whose
  verdicts it could not judge), never a termination's 143. Within a pass the cheapest mutants
  run first, so a job cut short has decided as many as it could, and the
  mutants it left run in the next commit's pass, where the restored runs lend
  the rest of their verdicts.

- **The merge.** `supercov merge` keeps the strong verdicts of the runs it
  merges, mutant by mutant, and says how many and from which runs. A kill in
  any run is a kill. A survival stands where the run that let the mutant
  survive measured every test of the merged suite that could kill it, as
  shards of one suite each do; where another run's tests could kill it and
  that run has no verdict for it, as a unit run merged with an end-to-end run
  can, the mutant is left undecided, and a pass over the merged run runs it.
  Verdicts of another mutant set are not kept, and the merge says whose.
- **Another round.** On the commit the restored runs measured, each job saves
  into a run of its own: `supercov mutants --shard` never saves into a run it
  restored, of which every job of the round holds a copy. It makes that run
  from the newest restored run that recorded its mutants' values and whose
  command passed, or failed only in tests that failed, without measuring
  again: the run holds that run's evidence
  under an id of its own. It keeps every verdict a pass reached that the
  restored runs hold (`1317 verdict(s) kept from runs r8, r7, r6, r5: the
  checkout is unchanged since them`), and each job runs what is left of
  its share.
  Mutants the plan decides without running, such as a survivor no test
  infected, are decided again, not kept. Each job's run replaces the
  restored ones of its command, so the last job's `supercov merge` takes this
  round's runs, whose verdicts hold the earlier rounds'. It says how many
  verdicts came from each run (`1265 strong verdict(s) kept from runs r8, r7,
  r6, r5: 802 from r8, 151 from r7, 160 from r6, 140 from r5, 12 the merged
  run's plan decides`): a verdict two runs hold alike, as every job's copy of
  the earlier rounds' verdicts, counts for the first run named.
- **The next pass.** The restored runs lend their verdicts on a later
  commit: each job keeps every verdict nothing changed could move, from
  whichever earlier job's run holds it, and each job runs what is left of
  its share.
  Keep the merged run's parts with it: a merged run's `tests affected` is
  answered from them.
- **Copies of one run.** Up to 4.29.5, `supercov mutants --shard` on a
  checkout unchanged since the runs it restored saved into the latest of them,
  so every job of a second round wrote its share into a copy of one run. The
  copies share an id, one directory of `.supercov/runs` holds one of them, and
  `supercov merge` refuses a run named more than once, saying so. Run that
  round again: each job now saves into a run of its own. In 4.29.6 that run
  was measured again, which cost each job the suite's time and could drop a
  verdict where a test failed in one of the measurements.

### Runners without a driver

A test runner Supercov has no adapter for, such as tape, records no test: a
strong pass over its run is refused with exit `2`, naming the runner and how
many mutants its command ran. Tests Supercov records under a runner no strong
driver runs keep the mutants list and the weak report; in a strong pass their
mutants are `error`, which the score leaves out, counted in a line per runner
(`12 mutant(s) not run: no strong driver for pytest`), never survivors.

### Join and export other tools' reports

```sh supercov-example
npx supercov runs latest mutants --stryker reports/mutation/mutation.json
npx supercov runs latest mutants --stryker reports/mutation
```

`--stryker` reads StrykerJS's `mutation.json` reports, or a directory of
them, and mutant's session results for Ruby (`.mutant/results`). Each mutant
then shows the other tool's status beside Supercov's, and the reply counts the
mutants each tool made alone. A mutant Supercov calls not reached, not
infected or equivalent that the other tool killed is a soundness violation:
it is listed, and the command exits `1`.

`mutants --format stryker` writes a run's mutants as StrykerJS's
`mutation.json` (the mutation testing report schema, version 2), which
mutation-testing-elements' HTML report, the Stryker Dashboard and CI
integrations read, and `mutants --format pit` as PIT's `mutations.xml`, which
PIT's report aggregator and Sonar's PIT plugin read. Each carries every
mutant's strong verdict where a pass gave one. These are file formats only:
they work for every language above, and are not Java or Kotlin support.

## The HTML reports

`npx supercov report` and `npx supercov runs latest report --format html`
show a run's mutation testing beside its coverage, for a run that listed
mutants:

- **The Mutation testing card** holds the weak score and the mutation score
  side by side, each with how many mutants it is over, every status and
  verdict counted, why the mutants without a verdict have none, each language
  where the run has several, and the mutants left alive by file, each opening
  its line.
- **The Files list** gets a Mutants column with each file's score, sortable,
  lowest first.
- **A file's source** marks each line with a mutant left alive. The line's
  evidence lists each mutant with what it changes, its weak status and reason,
  its verdict and why, and the test that killed it.

`--diff <base>` on either report keeps the mutants of a change, as
`runs latest mutants --diff` does; coverage is not narrowed. A run that listed
no mutants shows none of this.

## Languages and runners

| Language | Strong pass runs under |
| --- | --- |
| JavaScript, TypeScript | Vitest, Vitest Browser Mode, Playwright, Jest, `node:test`, Mocha, AVA, node-tap, `bun:test` |
| Python | pytest, `python -m unittest` |
| Rust | `cargo test` (libtest and doctests), cargo-nextest; wasm in Node, under WASI and in Chrome |
| Java, Kotlin | JUnit 5, JUnit 4 (through Vintage and under Ant's `<junit>`), Kotest, Spock, TestNG; Maven, Gradle, Ant |
| Go | `go test` |
| C# | xUnit 2, 3 and 4, NUnit, MSTest, with VSTest or Microsoft.Testing.Platform |
| Ruby | RSpec, Minitest, test-unit, Cucumber |
| PHP | PHPUnit 8 to 13, Pest, ParaTest, `php artisan test` |
| Dart | `dart test`, `flutter test` |
| C, C++ | GoogleTest, Catch2, doctest, Boost.Test, CppUTest, Unity, `ctest`, any other test program |
| Swift | XCTest, Swift Testing; `swift test`, `xcodebuild test` |

### JavaScript and TypeScript

- **Vitest** runs many mutants at once in one resident Vitest: each test file
  can carry its own mutant, a mutant is switched on before the file's imports,
  and a mutant's test files run one after another, the likeliest killer first,
  stopping at its first failing test.
- **Playwright** carries each test's mutant with its requests, so one server
  serves different mutants to different workers. A mutant of a server's
  start-up runs with the server started again for it. A mutant in a
  module-level object or array literal (a translation table, a menu) runs
  against the tests that read its value, which a run measured with the
  mutants' probes records, not every test whose server loaded the module;
  the plan says how many were narrowed and by how much
  (`docs/design/strong-mutation.md`, Module-level values). A mutant whose
  code ran only for requests that named no test (a webhook a mock server
  sends while tests run) runs against the tests that were running then, not
  every test. A survivor whose code its candidates' servers ran, but which no
  test's request ran with its mutant in the pass (work in a route's
  `after()`, a worker process the first request started), is not trusted: it
  runs again alone, with the server started with it switched on, and the pass
  warns about it. A test runs without a mutant only after a failure, to confirm
  it; a failure before any such run passed on its server (a cold server)
  runs the mutant again once one has. StrykerJS has no
  Playwright runner, so Playwright's verdicts are checked by hand (see below).
  A test run with a mutant gets StrykerJS's time limit: its baseline (the
  longest of its measured run and its runs without a mutant in the pass)
  × 1.5 + 5 s, or its own timeout where that is shorter. Playwright's test
  timeout is set to it, and a `test.setTimeout()` or `test.slow()` in the
  test may shorten it but not lengthen it, so a click or an `expect` that
  waits for an element the mutant broke ends there, not at its own 30 s. A
  test that runs out of its limit makes its mutant a `timeout`, which counts
  as detected; the summary says how many, and against what limit. An attempt
  ends sooner, a `timeout` too, once it has stalled: its test's own code has
  run for longer than any run of the test that passed (baseline × 1.5 + 1 s)
  and waits on a Playwright call that cannot end by its own timeout before the
  limit, its pages quiet for a second with nothing left in them that could
  end the wait before the limit: no timer, animation frame or ending
  animation due before it, no request unanswered, no WebSocket open, no
  worker. An `expect` that gives up before the limit still fails the test, a
  kill; a page still sending requests runs on; and so does one that would
  poll again on a timer before the limit, to its limit, where a later poll
  may answer the wait (a timeout there says it `ran to its limit to
  confirm`, and the summary counts those). Nothing needs setting. Each timeout's verdict says what it waited on and
  where, for example `stopped at 2.5 s of its 6.5 s time limit, ..., waiting
  on Locator.click (#save) at tests/save.spec.ts:12:20`, and the summary says
  how much time ending them early saved. A worker is kept after a mutant
  fails its test, so the next test does not wait for a new worker and
  browser; a test that fails without any mutant, or that runs out of time
  (its body may still be running, on a page a serial describe shares),
  still gets a new one.
  `--timeout-factor <x>` (or `SUPERCOV_STRONG_TIMEOUT_FACTOR`) changes the
  1.5: a suite whose tests' times vary widely between runs may want 2 or 3.
  A `test.describe.serial` runs whole: each run of it is a fresh copy, its
  `beforeAll` run again (a page, a signed-in user, a record of its own), its
  tests in order with one mutant through all of them, as the mutated program
  would run them; a kill is confirmed by a run of the whole describe without
  a mutant. A serial mode set with `test.describe.configure({ mode:
  'serial' })` is not: its tests run one at a time each, and a test that
  needs an earlier one's state is caught only by its control.
  A mutant tries its candidates cheapest to a kill first (a test's time over
  how likely it is to kill: one that infected the mutant counts as four
  times likelier than one that only reached it), and a slow test runs it only
  once its cheaper candidates let it live; a file's tests take one mutant
  each in turn, so mutants are decided one after another rather than all at
  the end. The progress lines name the tests with the most work left (how
  many mutants wait for each, and its time a run) and the time the round
  has left. A candidate in a project others start from (a login `setup`)
  never runs with a mutant: a mutant no other test kills is an `error` that
  says so.
- **A harness with slots.** A harness may run several `playwright test`
  processes at once (slots, each with its own server and database) and keep
  a spec file with a serial describe whole, in one slot. In a strong pass
  such a file runs in every slot whose command names spec files, and each
  slot takes its own mutants of it from a queue the pass's slots share, so one
  slot no longer runs all of them. Nothing in the harness or the command
  changes: Supercov's preload adds the file to each invocation's file filters
  before Playwright reads them, and leaves `--list` as it is. Each slot runs
  the file's tests once without a mutant before its first mutant there. A
  file it cannot spread (one that sets its serial mode in a helper of its
  own) is named in the progress lines, with what it costs (`"e2e/buy.spec.ts"
  has a serial describe, and 1 of the 6 invocations runs it: its 37 mutant(s)
  wait about 12m00s there, the others about 1m00s`).
- For a switched workspace built by TypeScript 5.6 or newer, Supercov
  invokes `tsc` with `--noCheck` so compiler inference across the mutation
  switches cannot prevent emission. The measured command still checks
  types as configured. An explicit `--noCheck` argument, including
  `--noCheck false`, takes precedence.
- **Jest and Mocha** run in resident runners, as StrykerJS's do; `node:test`,
  AVA, node-tap, `bun:test` and Vitest Browser Mode run one test file per
  start of the command, with the mutant on from its start.
  When an edit invalidates a kill, the pass tries the previous killer's
  file first if that test is still a candidate. If the file passes,
  the other candidates still run. The old kill supplies no verdict.
  Even on a first pass, a confirmed kill stops further files in that
  batch from starting. Any earlier files still running finish so the
  first failure in the chosen order gets credit.
  Jobs run side by side, several of one test file at once. A test file that
  does not run beside a copy of itself as it does alone (a server on a fixed
  port, a fixed temporary path) would let one job's tests reach another's
  server, with another mutant or none. Its first baseline runs as two copies
  at once, and where they end differently its jobs run one at a time, and
  the pass names it (`[supercov] tests/api.test.ts does not run beside a copy
  of itself ...`). If both copies time out, the driver retries the baseline
  alone. For node:test, the measured starting point includes the child
  process's wall time through exit, including cleanup and open handles.
  Giving the test a free port lets it run in parallel again. Two
  copies without a mutant that share a server can both pass, as either
  server answers alike; such a file is not caught, and only its own free
  port makes its verdicts sound.
  A job past its limit runs again beside its tests without the mutant (a
  control), under the same load, its limit 3× the slower of the control and
  its baseline, and 10 s; the pass no longer waits for the machine to empty
  first, which kept it half idle where some jobs take minutes. Set
  `SUPERCOV_STRONG_BASELINE_GRACE_MS` (default 60000) and
  `SUPERCOV_STRONG_GRACE_MS` (default 10000) to tune the job driver's two
  grace periods in milliseconds.
- Rust compiled to wasm and loaded by these tests is mutated too:
  the command builds the wasm with the mutants switched in, and each wasm
  instance, in Node or in a Playwright page, runs the test's mutant.
  So is a Rust Worker a Playwright suite starts with `wrangler dev`: each of
  its requests runs the mutant of the test that sent it (see the strong pass's
  shortcuts, above).
- Limits: wasm loaded in Vitest Browser Mode's pages is not measured, so its
  mutants are not planned. A function body StrykerJS empties where no switch
  can be placed is `error`.

### Python

The tests are collected once; each mutant then runs in a fork of that
process, its function switched to mutmut's copy, against its candidate tests
in collection order. A mutant whose code ran while the test modules loaded (a
decorator applied at import) runs in a fresh interpreter with the mutant on
from its start. `SUPERCOV_STRONG_WORKERS` sets how many forks run at once.

- **Time limits**: a mutant's tests get three times their baseline and
  10 s. Tests past their limit beside other forks run again alone, after a
  run of them without the mutant sets the limit, so a busier machine makes
  no timeout; a loop the mutant makes endless is a `timeout` at once, past
  its hit limit.
- **Tests that write files of the project**: when the tests' first run,
  without a mutant, writes anywhere in the project, each worker runs your
  command in a copy of the project, and the copy's files are put back after
  every mutant. The pass says so, and takes one more start of your suite and
  one more run of its tests. Where the tests fail in several copies at once
  (they also share a port, a database or a file in `/tmp`), one copy runs the
  mutants one at a time; where they fail in a copy alone (they need `.git`,
  say), the project does. Tests that share only something outside the project
  still run beside each other: set `SUPERCOV_STRONG_WORKERS=1` for those.
- **Stopping**: `--budget` and a signal stop the pass at once, its forks
  with it, and nothing a stop cut short is judged.
- **Skipped tests** (`pytest.mark.skip`, `skipif`, `unittest.skip`) are
  recorded `skipped`, never as tests that did not pass; they still run in
  the pass, as mutmut runs them, since a mutant can turn a skip into a
  failure.
- **Merged runs**: parts that differ only in the tests they select
  (`pytest tests/a`, `pytest tests/b`; `python -m unittest tests.test_a`,
  `tests.test_b`) run under one command selecting them all, and
  pytest-split's `--splits` and `--group` are dropped.
- **Environments**: CPython 3.9 to 3.14, started as `python -m pytest`, the
  environment's `pytest` script, `uv run` or `poetry run`, from a virtual
  environment uv or pip made.

Limits: Windows, since the pass forks: there the mutants are listed and the
weak report reads them, and each is counted not run. A suite that runs unittest through its
own script (`TextTestRunner().run`) rather than `unittest.main` has its
mutants recorded `error`. mutmut's `do_not_mutate_patterns` and
`mutate_only_covered_lines` are not read.

### Rust

Every mutant of a pass is built in one switched copy, and each test runs by
its exact name in a process of its own; doctests run through `cargo test
--doc`. Under cargo-nextest each test runs through nextest with the project's
configuration. Each mutant is the program cargo-mutants' replacement text
makes, regrouping included (`a - b * c` with `*` made `+` is `(a - b) + c`).
A mutant the compiler refuses is `unviable`, as cargo-mutants reports it,
those no test reaches included; a mutant in code the compiler evaluates
(`const`, `static`, `const fn`) is built on its own.

Files the project's `.cargo/mutants.toml` leaves out list no mutants, as
cargo-mutants lists none: its `exclude_globs`, and `examine_globs` (only
these), matched as cargo-mutants matches them. A glob with a `/` matches the
path from the workspace's root; one without matches a file or directory name
anywhere, so `exclude_globs = ["testkit"]` leaves out a `crates/testkit`
helper crate's files. Coverage still counts those files, as cargo-llvm-cov
does. Its `exclude_re` and `examine_re`, which match cargo-mutants' names
for mutants, are not read.

- **Candidates** run cheapest first, by the measured run's times. A test's
  baseline (its run without a mutant, in the switched build) runs the first
  time a mutant gets to it, and serves the rest of the pass: most mutants
  end at their first test, so most of the tests they reach never need one.
  A baseline that fails or runs past its limit runs once more, and the
  second run is kept. A test that does not pass either time is set aside;
  a mutant none of whose tests pass is an `error` that names the first,
  how it ended and the last lines it printed.
- **Kills are confirmed**: a test that fails with the mutant runs again
  without it, in the switched build, and kills the mutant only where it
  passes. A test that fails either way tells nothing: the mutant goes on
  through its other candidates, and where none kills it, it is an `error`
  the next pass retries. A killed mutant names its test in `killedBy`
  (`mutants --json` and `--format jsonl`, under `strong`).
- **Time limits** are cargo-mutants': a test's baseline × 5, at least 20 s.
  A test past its limit beside other tests runs again, after a run of it
  without the mutant beside the same work sets its limit, so a busier
  machine makes no timeout. Those mutants run again on the pass's workers,
  as cargo-mutants runs its timeouts, not one after another. For a switched mutant, an individual test whose baseline took
  under 100 ms can move to isolation after 2 s if the mutant has at least
  40 s left. This first attempt decides nothing on expiry. Before
  isolation the mutant goes on through its other tests, and one that fails
  kills it (detected either way; on fastrand 11 of 30 timeouts, 11m17s to
  7m46s). Otherwise the isolated attempt gets a fresh control and the full
  limit.
  If a switched mutant timed out on its first test in an earlier
  run, the current first test can start in isolation. It still gets a
  baseline, a fresh run without the mutant and the full time limit. A
  later test that times out gets its own fresh control.
- Each mutant also gets an allowance of test execution per pass, across
  all candidates and retries: ten minutes, plus twice each candidate's
  baseline as the mutant reaches it. A constant that hundreds of slow tests
  read is judged however long they take together, and only a mutant that
  slows its tests runs the allowance out. Builds, shared baselines and
  unmutated controls run separately. Set `SUPERCOV_MUTANT_TIMEOUT_MS` to a
  positive number of milliseconds to change the ten minutes. Exhausting the
  allowance records a retryable `error`. The next pass keeps the tests
  already passed. Use `--budget` to bound the entire pass.
- **Stopping**: `--budget` and a signal stop the pass at once, its test
  processes with it; nothing a stop cut short is judged, and each candidate a
  mutant already passed is kept for the next pass.
- **After an edit**, a Rust test keeps a verdict where nothing its own
  function can name changed, a trait implementation's methods counting
  where its type or trait is named; a doctest keeps one only where no code
  changed (`docs/design/rust-mutation.md`, After an edit).

Limits: tests built for wasm run against mutants in Node, under WASI and in
Chrome; tests run in Firefox, Safari or Edge have their mutants recorded
`error`. Value probes do not cover `&&`, `||`, struct fields and returns that
are not numbers or booleans: those mutants stay `unknown` where they ran, and
the strong pass decides them. Equivalent mutants are not detected for Rust:
an equivalent mutant survives, as under cargo-mutants, and is accepted in
`supercov.accepted.json` (Critical code and accepted mutants).

A merged run's mutants run under its parts' test command; parts that differ
only in the test names after `--` (`cargo test -- --exact a b`) give it
without those names, since the pass names each test it runs. A test the
measured run skipped (`#[ignore]`, unless the command asked for
`--ignored` or `--include-ignored`) is recorded `skipped`, not failed, and
is never a candidate.

### Java and Kotlin

The mutants are PIT's default mutators, made from source rather than bytecode
(`ConditionalsBoundary`, `NegateConditionals`, `Math`, `Increments`,
`InvertNegs`, `VoidMethodCall` and the return mutators), with PIT's default
filters applied in source terms (`docs/design/jvm-mutation.md`). `supercov
runs latest mutants --format pit` writes them as PIT's XML report, and
`supercov runs latest mutants pit <mutations.xml>` joins a PIT report with
the run's verdicts.

The build compiles one switched copy and starts its test JVM as it always
does (Maven's Surefire, Gradle's `test` task, Ant's `<junit>`,
`<junitlauncher>` or `<testng>`); the pass runs inside it, as PIT's minion
does, one test at a time by the name the measured run recorded.

- **Fresh classes for each mutant**: each mutant runs in a class loader that
  loads the project's classes afresh, so a cache or a static a test filled
  without the mutant does not hide it.
- **A test class's own work** (`@BeforeAll`, `@AfterAll`, a `@MethodSource`,
  a static initializer, JUnit 4's `@BeforeClass`, a Kotest spec's body) is
  credited to every test of its class: a mutant there runs against them.
- **Baselines**: a test that passes with the mutant on cannot kill it, so a
  test runs without a mutant only once one fails it. A kill needs the test to
  fail with the mutant, pass without it and, the first time this happens to
  it, fail with the mutant again; a test that fails without it is no
  candidate.
- **Time limit**: three times what the test takes, and 5 s (PIT's is 1.25
  times, and 4 s); past it the mutant is a `timeout`. Time the test did not
  get a processor in is not counted against it, up to half the limit again.
  While a test runs well past what it takes, another JVM takes its JVM's
  place. A loop that fills the JVM heap before its limit also counts as a
  `timeout` once the same test passes again without the mutant. The reason
  names the limit it hit.
- **Several JVMs** (`SUPERCOV_STRONG_JVMS`, by default half the machine's
  processors, at most eight) share the pass; each works in a directory of
  its own made of links to the project's files, so the files one JVM's test
  makes or deletes are not another's. A mutant whose tests took more than
  2 s in the measured run is run in parts, so JVMs with nothing left to do
  share it.
- **Stopping**: `--budget` stops the pass; each mutant decided is kept for
  the next pass.

Limits: a Kotest test runs through Kotest's own filter
(`kotest.filter.tests`); where its baseline does not run that way, it runs
with its whole spec, which is slower. Code kotlinc writes that has no source
of its own (inlined standard-library code, property accessors, the null
checks it adds) has no mutant here, where PIT mutates it: `mutants pit` names
each such PIT-only mutant's category. Under TestNG, which reports no class
boundary, work outside every test is credited to every test of the run. On
Windows without the right to make links, the JVMs share one directory and
say so.

### Go

Each package's test binary is built once (`go test -c`); each mutant runs the
packages that hold a candidate, whole, as `go test` runs them, with the
command's own flags (`-tags`, `-race`, `-short` and the rest, read from the
`go test` the command runs, even behind `make test` or a script). A mutant the
type checker or `go vet`'s test-time checks refuse is `unviable`; Gremlins
counts such a mutant killed. A constant declaration's mutant is built on its
own.

Limits: floating-point operations have no value probe. On Windows, the
command's flags are read only from a `go test` the command names itself.

### C#

The project is compiled once with every mutant in it, each behind a switch,
and one process runs its tests with one mutant after another, through xUnit's,
NUnit's or MSTest's own runner. A mutant that a test fails on counts as killed
only if that test passes without it. One in code that runs once, such as a
static field's value, is tried with every test. `// Stryker disable` comments
leave mutants out, as in Stryker.NET.

Limits: tests have to run on .NET 5 or later, and a project built for several
frameworks is tried on the newest one its tests have. Settings that a
`.runsettings` file or the command gives the tests are not passed on. Where
the tests of a web application cannot be set up twice in one process, a mutant
often needs a process of its own, which takes longer.

### Ruby

The pass runs once the suite has loaded: one fork of the loaded process per
mutant, its candidate tests in the suite's order, through RSpec's own
`run_specs`, Minitest's run, test-unit's mediator and Cucumber's filters, so
suite hooks run with the mutant on. `SUPERCOV_STRONG_JOBS` sets how many run
at once. Tests that write files of the project run in a copy for each worker,
as [Python's](#python) do.

Limits: the test-unit and Cucumber drivers have run under test-unit 3.7 and
Cucumber 12 only. A method holding syntax the port does not convert yet (a
heredoc, a constant pattern) is skipped, and named. A switched file loaded
before Supercov's runtime (a gemspec that requires the library under `bundle
exec`) has its mutants recorded `error`.

### PHP

Each worker has a copy of the project with every mutant in its sources,
switched off, and starts your command there once. Where PHPUnit or Pest would
begin with the tests, the loaded suite stays, and each mutant runs in a fork
of it, against its candidate tests, stopping at the first that fails. ParaTest,
`pest --parallel` and `php artisan test --parallel` run as PHPUnit or Pest
here: the pass shares out the work itself. A mutant of a method's visibility
or of anything else no switch can stand in gets a file of its own.

- **Extensions**: neither PCOV nor Xdebug is needed. With `pcntl` and `posix`,
  which most PHP builds for Linux and macOS have (Docker's official images do
  not: `docker-php-ext-install pcntl`), a mutant costs a fork. Without them,
  and on Windows, each starts your command again: the same verdicts, slower.
- **What counts as a kill**: a failed test, or an exit code your settings give
  a run without failures (`failOnRisky`, `failOnWarning`). A test that fails
  without the mutant too, in the same order after the same tests, kills
  nothing.
- **Loops**: a loop that runs a million turns more than the test needs is a
  `timeout` at once, without waiting for a time limit. So is a test that takes
  ten seconds more than 20 times what it takes without the mutant, where PHP
  has `pcntl`.
- **Tests that share something outside the project**, a database say: each
  worker sets `TEST_TOKEN`, as ParaTest does, which Laravel reads for a
  database of its own. Where tests still fail beside each other, the pass runs
  one mutant at a time, and says so.
- `@infection-ignore-all` in your sources is obeyed. `infection.json` is not
  read.

Limits: a mutant of code that runs before the first test (a data provider, a
bootstrap file) starts your command again for every group of tests. Under
PHPUnit 8 or 9 as a PHAR, PHPUnit 10.0, Codeception, Behat and PHPSpec the
mutants are listed and not run.

### Dart and Flutter

A package's test files are compiled once, into one program that holds every
mutant, and that program stays up. Under `dart test` one process runs many
mutants at a time, each in isolates of its own; under `flutter test` there is
an engine for each core. A mutant's candidate tests run first, those of the
quickest file before others, and then the rest of those files, since a test
that does not reach a change can still see what it left behind. A run ends at
the first test that fails. One that never ends is stopped by how often its
loops turn, and one that waits for something that no longer comes as soon as
nothing is left to happen, so neither waits for the clock.

A mutant the compiler refuses is `unviable`. Where the language demands a
constant, as in a default value, the mutant is built on its own. One that a
test starting an isolate or a Dart program could reach there is on in those
too. What a test catches after an unusually long time is tried again with
little else running, and a test that failed once without a mutant has to catch
the same mutant five times over in new processes.

Mutants that nobody would write a test for are left out: those in `toString`,
`hashCode`, `props`, `debugFillProperties`, `dispose` and `main`, calls that
only write a log, and assertions.

Limits: the Dart VM runs the tests, whatever `--platform` says, so tests that
need a browser or a device have their mutants recorded `error`. Dart records
no values during a measured run, so the weak report tells reached from
not reached and no more.

### C and C++

The mutants are Mull's default ones, arithmetic (`a + b` to `a - b`),
comparisons (`a < b` to `a <= b` and `a >= b`) and `++` to `--`, and five
kinds Mull leaves off or does not have: `&&` to `||` and back, `+=` to `-=`, a
removed unary `-`, a removed `!`, and a removed call whose result nobody uses
(`docs/design/cpp-mutation.md`).

One build holds every mutant, each behind a switch. It is the build that
measured the run, so nothing is compiled again: each mutant runs in the test
programs that reached it, with only the tests that did, and stops at the first
that fails. It works with GCC as with Clang, and needs no change to a build
file.

- **A kill is checked**: it counts only if the same tests pass in the same
  place without the mutant.
- **A folder of its own**: several mutants run at once, each in a folder that
  shows the project's files, so a file one leaves behind is not another's. A
  program that fails there without a mutant runs in the copy itself, one
  mutant at a time.
- **Limits**: ten times the processor time the tests take, at least 200 ms,
  past which the mutant is a `timeout`; and, on Linux and Windows, 4 GB of
  memory.
- **`ctest`'s own rules** hold: a test with `PASS_REGULAR_EXPRESSION`,
  `WILL_FAIL` or `SKIP_RETURN_CODE` is run and judged by `ctest`, and a script
  test runs whole. So does a script of Automake's `TESTS`. Elsewhere, a program
  whose output something else reads has its mutants judged by your whole
  command.

Limits: arithmetic between objects of a class, pointer minus integer and
operators given as a macro's argument are not mutated, nor is what a macro's
definition says, nor a global's initializer. C++98 sources have no mutant but
removed `!` and calls. A mutant in code this build did not compile
(`#ifdef _WIN32`) is not listed.

### Swift

A package is built once with every mutant in it, in a copy of its own that the
next pass builds on. Your command's tests run there without a mutant first.
Then each mutant gets a test process of its own, with the mutant on from its
start, that runs only the tests that reach it and ends at the first failure.

A failure counts when the test fails again on its own and the same tests pass
without the mutant. If the isolated retry times out, Supercov retries the full
selection. A failure that also occurs without the mutant has to recur five
times with it. An intermittent failure counts if it occurs in three of ten
tries with the mutant and none of ten without it. For example, a test may
fail only for certain iteration orders of a `Set`. Supercov counts timeouts
and failures separately throughout these retries.

Tests that only pass together with the rest of their suite run with it.
Tests that need everything run as your own command runs them. A mutant is
late when its tests time out twice and pass without it. If the full
command fails once and times out once, a third run decides the result.

For a long selection of XCTest cases, Supercov can try a short group
first. An early failure counts only when the same test fails alone with
the edit and both the group and the test alone pass without it. Otherwise
Supercov runs the full selection, even if the short group timed out.

An XCTest case can hang before the case that would fail. After the
first timeout with the edit, Supercov can try individual cases. In a
Swift package with just two selected cases, it can try both, even if
one was slow in the original run. For larger selections it can try the
two quickest cases that took at most 50 ms each. When XCTest reports
which case it started last, Supercov tries the other case first.
Each package test has one second to show a failure on its first
isolated attempt. If XCTest announced a running case in the group,
this second starts when it announces the isolated case. Otherwise it
starts at launch. The usual process limit still applies during setup.
The remaining checks use their usual time limits.
In an Xcode project Supercov can try just the quickest case, and
only if it originally took at most 50 ms.

In a Swift package, the same case can block both the short group and
the full selection. Supercov still checks individual cases after that
timeout. In an Xcode project it skips this step after a short group.

One case must fail five times with the edit and pass ten times without
it. The group must also pass without the edit. Otherwise Supercov
retries the full group with the edit before deciding.

A change to a Swift `guard` condition can let an invalid value through.
An earlier XCTest case can hide the resulting failure by changing the
state of the process. When the selection passes, Supercov also runs
each case from a passing XCTest group in its own process. An isolated
failure counts only if it occurs five times with the change and never
in ten attempts without it.

The mutants are Muter's, by its names: `RelationalOperatorReplacement` (`==` to
`!=`, `<` to `>=`), `ConditionalBoundaryReplacement` (`<` to `<=`),
`ArithmeticOperatorReplacement` (`+` to `-`), `ChangeLogicalConnector` (`&&` to
`||`), `SwapTernary`, `SwapBooleanLiteral`, `SwapRangeOperator` (`...` to `..<`)
and `RemoveSideEffects` (a call whose result nobody uses). Muter leaves out what
its index of the project cannot show to compile. Supercov tries to build
every mutant without an index. When the compiler rejects a specific change,
Supercov reports it as `unviable` with the compiler's message.

Swapping `..<` and `...` changes the type of a range. Swift can report a
type error elsewhere in the function, even on a line that just returns
`nil`. If Swift rejects the whole function, Supercov tries its other
mutants once without the range swaps. A swap set aside this way stays
an `error` and is left out of the score.

An app, and all that runs in a simulator, takes a second and more to start. So
for an Xcode project one start goes through many mutants: Supercov opens your
app with the test bundle in it, and switches from one mutant to the next while
it runs. A mutant is killed there when its tests fail with it, pass without it,
and one of them fails with it again by itself. Any other answer could come from
something an earlier mutant left behind, so that mutant is tried again in a
start of its own. Code that a UI test reaches is judged by your whole command.

`SUPERCOV_STRONG_WORKERS` sets how many mutants run at once. The default is
half the processors, with at least one worker. On Linux with four to seven
processors Supercov starts with four. If the suite took under five seconds
without a mutant and memory permits, a worker busy for two seconds can
let another start, up to eight in all. An explicit limit keeps the count
fixed. If a test reaches its smaller share of memory, Supercov runs it
again alone with the usual allowance
before deciding the verdict. An app started for its tests takes mutants
one by one.

Limits:

- The first value of a stored property, a default argument, an enum's raw value
  and code at a file's top level have no mutants: no choice can be made there
  while the program runs.
- What runs once in a process, such as a function that a `static let` calls, is
  tried with the test that came first, and not with each that uses its value.
- A mutant that code outside every test reached too, such as work on a dispatch
  queue, runs your whole command where the tests that reach it let it live.
- A run records no values, so the weak report tells reached from not reached
  and no more.

## Compared with the established tools

Measured on public projects pinned to a tag, every mutant of each tool joined
by its id. A soundness violation is a mutant one tool kills and the other
calls survived; every disagreement was applied by hand and the suite run as
written. Each tool's settings and every disagreement are in `docs/design/`.

### JavaScript and TypeScript, against StrykerJS 10.1.1

Vitest, against StrykerJS's full kill matrix, whole wall time on 16-CPU Linux
machines (AWS c8a and m8a.4xlarge), 2026-11-23: StrykerJS's set-up, dry run
and mutants against Supercov's measured run and strong pass. tRPC does not fit
one 10-minute job, so both tools ran in 8 jobs, each repeating its dry run or
measured run:

| Project | StrykerJS | Supercov (measure + strong) | Without what each job repeats | Disagreements |
| --- | ---: | ---: | --- | --- |
| hono (5,111 tests) | 258.5 s | 177.1 s (8.6 + 168.5) | the same, one job | 10 |
| tRPC (1,032 tests) | 2,782.2 s | 2,018.1 s (181.3 + 1,836.8) | 2,125.3 s against 1,752.8 s | 2 |

On defu, scule, cookie-es, pathe and ufo the verdicts agree, mutant for
mutant. hono's 10 disagreements are kills of StrykerJS's covering subset (a
test run without the tests it depends on, a fake clock left running) that the
suite as written does not make; tRPC's 2 are a flaky test and a mutant
StrykerJS calls Timeout for passing its hit limit while every test passes.

The other runners, against StrykerJS with `disableBail` (every covering test
against every mutant), one project per 16-CPU machine (AWS c8a and
m8a.4xlarge), both tools with 15 workers, 2026-11-22. Times in seconds:

| Project | Runner | Mutants joined | Disagreements | StrykerJS | Supercov (measure + strong) |
| --- | --- | ---: | ---: | ---: | ---: |
| bytes.js | Mocha | 146 | 0 | 3.0 | 1.1 + 0.4 |
| negotiator | Mocha | 544 | 0 | 3.4 | 1.2 + 1.0 |
| pathval | Mocha (ES modules) | 123 | 13 | 1.6 | 0.9 + 1.3 |
| deep-eql | Mocha (ES modules) | StrykerJS cannot run it | | | 1.1 + 5.9 |
| ms | Jest | 227 | 0 | 4.6 | 1.8 + 3.2 |
| cron-parser | Jest | 460 | 1 (error) | 31.8 | 2.4 + 22.4 |
| classnames | `node:test` | 161 | 0 | 7.8 | 0.6 + 2.8 |
| camelcase | `node:test` | 234 | 0 | 10.1 | 1.2 + 3.9 |
| dot-prop | AVA | 590 | 0 | 46.4 | 2.7 + 26.7 |
| p-map | AVA | 512 | 1 | 354.6 | 25.9 + 118.4 |
| ini | node-tap | 413 | 0 (28 StrykerJS errors) | 13.6 | 1.6 + 6.5 |
| remix-auth | `bun:test` | 625 | 0 | 7.3 | 0.4 + 1.9 |
| mini-throttle | Vitest Browser Mode | 77 | 1 (error) | 32.4 | 9.0 + 28.0 |

Playwright, which StrykerJS does not run, on playwright-test-coverage (a Vite
app served by `npm run dev`, three tests): its 9 mutants run are 7 `timeout`
and 2 `survived`, and each applied by hand to the source, with `npx playwright
test` as written, agrees: the 7 fail, waiting out Playwright's 30 seconds, and
the 2 pass.

pathval's 13 are kills StrykerJS makes because it runs every mutant in one
process: once a mutant left a polluted global behind, one test failed for
every mutant after it; each applied by hand survives `npx mocha`. The two
`error`s are function bodies where no switch could be placed. p-map's one is a
kill by a test that fails run alone and passes in the whole suite. Where
StrykerJS has no runner of its own (`node:test`, AVA, Bun) it runs the whole
command per mutant, and Supercov is 2.5 to 3.5 times faster.

### Python, against mutmut 3.8.1

Against mutmut's full kill matrix (every test against every mutant), 5,438
mutants, on 16-CPU Linux machines (AWS c8a and m8a.4xlarge), 2026-11-22:
every mutant the matrix detects,
Supercov detects. The five Supercov detects alone each fail the suite as
written when applied by hand: mutmut does not switch on a mutant in a module
run with `-m`, or in a decorator applied as the test modules load.

markupsafe 3.0.3 (a C extension beside the pure Python code, every test run
against both) and semver 3.0.4 (heavily parametrized tests and doctests),
1,101 mutants, against the same matrix on 4-CPU GitHub-hosted Linux runners,
2026-11-27 and 2026-11-28: every mutant the matrix detects, Supercov detects,
with no `error`. Applied by hand, each of the four Supercov detects alone
fails the suite as written, in code that runs as the modules load, which
mutmut does not switch on. Three stop pytest before any test runs: one in
markupsafe's module `__getattr__`, which the suite's `conftest.py` reaches as
it imports, and two in semver's `deprecated` decorator. The fourth, also in
that decorator, fails 136 of semver's 350 tests.

The same two projects under other interpreters and launchers, each pass's
verdicts against those under CPython 3.12 and `python -m pytest`:

| Pass | markupsafe (336) | semver (765) |
| --- | ---: | ---: |
| CPython 3.10 | 335 same | 765 same |
| CPython 3.13 | 336 same | 765 same |
| pip's `pytest` script | 336 same | 765 same |
| `uv run` | 336 same | 765 same |
| `poetry run` | 336 same | 765 same |
| with the value probes | 336 same | 765 same |

The one difference is a mutant that passes `None` to `str.splitlines`:
3.10's test fails with it, 3.12's passes.

In the [29 December 2026 timing run](https://github.com/supercorp-ai/supercov/actions/runs/52530874155),
the tools took turns on the same four CPUs, with a separate checkout for
each. Each suite ran once before timing. Times are medians of five rounds
and include Supercov's measured run and strong pass.

| Project | Mutants listed | Tried by mutmut / Supercov | mutmut | Supercov |
| --- | ---: | ---: | ---: | ---: |
| python-slugify 9.2.0 | 1,124 | 1,124 / 1,124 | 44.85 s | 35.77 s |
| cachetools 8.0.2 | 1,660 | 1,660 / 1,660 | 96.64 s | 32.84 s |
| parse 1.22.4 | 1,306 | 1,306 / 1,274 | 70.37 s | 20.14 s |
| humanize 4.17.0 | 1,348 | 1,348 / 1,340 | 217.02 s | 27.56 s |
| markupsafe 3.0.3 | 336 | 249 / 217 | 7.61 s | 2.27 s |
| semver 3.0.4 | 765 | 765 / 765 | 26.37 s | 13.02 s |

Both tools list the same number of mutants. Where Supercov ran fewer, it
reported no coverage for the rest. The full kill matrix above checks which
mutants the tests detect. The timing run uses each tool's own test selection.

### Rust, against cargo-mutants 27.1.0

Eleven public crates pinned to a tag (`benchmarks/mutation/rust/`), every
mutant of each joined by id: cargo-mutants runs the package's whole suite
for each mutant; Supercov measures the suite and runs its strong pass. Both
on GitHub's `ubuntu-latest` (4 vCPUs), two mutants at a time, 2026-11-27:
cargo-mutants in shards of a crate's mutants, Supercov's `supercov mutants
--shard k/n` (measuring included) with its shards merged. Times are summed
over each tool's jobs (wall / CPU seconds), each job repeating its own build
and baseline, or its own measured run.

| Crate | Shape | Mutants joined | Agree | Soundness violations | Other disagreements | cargo-mutants | Supercov |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| strsim 0.11.1 | small library, doctests | 363 | 363 | 0 | 0 | 195 / 529 s | 97 / 201 s |
| hex 0.4.3 | deny-by-default lints | 104 | 102 | 0 | 2 lint | 131 / 434 s | 88 / 216 s |
| semver 1.0.27 | `const` code, integration tests | 365 | 363 | 0 | 2 lint | 163 / 405 s | 136 / 185 s |
| itoa 1.0.15 | generic over integer types | 46 | 46 | 0 | 0 | 8 / 17 s | 2 / 2 s |
| smallvec 1.15.1 | unsafe collection | 458 | 458 | 0 | 0 | 301 / 876 s | 181 / 368 s |
| unicode-width 0.2.1 | generated tables | 383 | 383 | 0 | 0 | 576 / 1,598 s | 218 / 410 s |
| bitflags 2.9.1 | macro-generated code | 107 | 107 | 0 | 0 | 267 / 577 s | 134 / 309 s |
| anyhow 1.0.98 | build script, `deny(dead_code)` | 201 | 192 | 0 | 9 lint | 218 / 796 s | 74 / 238 s |
| fastrand 2.3.0 | under cargo-nextest | 211 | 203 | 0 | 8 lint | 501 / 1,555 s | 828 / 616 s |
| regex-syntax 0.8.5 | workspace member, parser | 1,301 | 1,301 | 0 | 0 | 13,679 / 50,595 s (39 jobs) | 3,611 / 8,964 s |
| base64 0.22.1 | randomized round trips | 305 of 619 | 305 | 0 | 0 | 15,249 / 50,394 s (48 jobs) | 5,684 / 17,390 s (16 jobs) |

No mutant one tool detects is one the other lets live. The other
disagreements, each applied by hand:

- **Lints** (hex, semver, anyhow, fastrand): cargo-mutants' build fails on a lint the
  crate denies (`arithmetic_overflow` after `+` made `*`, anyhow's
  `#![deny(dead_code, unused_imports)]` once a body is replaced); Supercov
  caps lints as a measured run does, builds the mutant, and its tests kill
  it, or none reaches it.
- **`vec!` in a `no_std` crate** (fastrand, 2): a body replaced by `vec![]`
  where no `vec!` is in scope does not compile, an error rustc gives no code.
  4.29.18 reads that error as the mutant's own and calls them `unviable`, as
  cargo-mutants does: in the fastrand row, measured with it, they agree.
- **Time limits**: a test's limit is cargo-mutants' rule applied to that test,
  5 × its baseline and at least 20 s, where cargo-mutants applies it to the
  whole suite. A mutant of fastrand that makes rejection sampling loop far
  longer ended its one test past 20 s in one run, within 5 × the suite: a
  `timeout` here, missed there; in another run it ended in time, as there.

Mutants the table does not join were left by a job's time limit (6
minutes of mutants per job, to keep each job under ten): base64's tests
are slow under mutation, so cargo-mutants' 48 jobs decided 509 of its 619
mutants and Supercov's 16 left 204 of those without a verdict; under
fastrand, which runs each test through nextest, Supercov left 21. Every
mutant both tools decided is in the table, and none of them is a soundness
violation; joining the rest needs about twice the jobs. Supercov's wall time
is the larger on fastrand: nextest starts a process per test, against
cargo-mutants' one per mutant; its CPU time is two fifths. cargo-mutants
runs under a 10 GiB address-space cap: one of base64's mutants made a test
allocate without end, which took the runner, and every outcome of its job,
down twice. Each earlier gap the benchmark found is fixed and held by a test (`CHANGELOG.md`,
4.29.18): a probe that failed `u128` tests, `const fn` mutants read as never
run, operator mutants that regroup their expression, unviable mutants no
test reaches.

[Six whole crates, 24 December 2026](https://github.com/supercorp-ai/supercov/actions/runs/51595014694).
Both tools took turns on one Linux runner per crate, two mutants at a time.
These are median wall times over three rounds, including builds and
Supercov's measured run. The larger table above records the separate
verdict comparison, including the crates that were too slow to finish.

| Crate | Mutants listed | cargo-mutants | Supercov |
| --- | ---: | ---: | ---: |
| strsim 0.11.1 | 363 | 174.01 s | 40.28 s |
| hex 0.4.3 | 104 | 91.73 s | 68.90 s |
| semver 1.0.27 | 365 | 181.49 s | 23.02 s |
| itoa 1.0.15 | 46 | 7.14 s | 1.53 s |
| smallvec 1.15.1 | 458 | 238.68 s | 74.46 s |
| unicode-width 0.2.1 | 383 | 421.10 s | 134.45 s |

### Java and Kotlin, against PIT 1.17.1

Eight public projects pinned to a tag (`benchmarks/mutation-jvm/`), every
mutant joined by file, line, mutator and PIT's description (`supercov runs
latest mutants pit`): PIT as a team runs it (each mutant until its first
kill) and Supercov's measured run and strong pass, over the same source
files, each project whole in one job, on GitHub's `ubuntu-latest` (4 vCPUs),
4 PIT threads and 4 JVMs for the strong pass. Both tools ran on the same
machine for each project, after an untimed run to download dependencies.

[29 December 2026](https://github.com/supercorp-ai/supercov/actions/runs/52530878883)
covers commons-cli, typetools and picnic. The other five projects ran on
[24 December](https://github.com/supercorp-ai/supercov/actions/runs/51588477856).
Times are in seconds, including Supercov's measured run and strong pass.
For typetools and picnic the table shows the median of five rounds in
alternating order. Each other project ran once.

| Project | Shape | PIT mutants | Supercov mutants | Joined | Agree | Soundness violations | PIT | Supercov |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| commons-cli 1.9.0 | Java, JUnit 5, Maven | 882 | 882 | 881 | 881 | 0 | 82.79 | 31.92 |
| commons-csv 1.12.0 | Java, JUnit 5, Maven | 720 | 719 | 717 | 717 | 0 | 101.47 | 47.96 |
| typetools 0.6.3 | Java, TestNG, Maven | 216 | 216 | 216 | 213 | 3 | 14.24 | 12.56 |
| java-diff-utils 4.12 | Java, JUnit 5, Maven, multi-module | 922 | 916 | 915 | 914 | 1 | 427.92 | 274.22 |
| Apache Ant 1.10.15 `util` | Java, JUnit 4 under Ant's `<junit>` | 2,083 | 2,056 | 2,039 | 2,032 | 7 | 89.39 | 68.79 |
| picnic 0.5.0 | Kotlin, JUnit 4, Gradle | 630 | 333 | 322 | 321 | 1 | 55.13 | 52.09 |
| kotlinpoet 1.14.2 | Kotlin, JUnit 4, Gradle | 2,172 | 1,188 | 1,167 | 1,163 | 4 | 577.79 | 358.64 |
| aedile 3.0.4 | Kotlin, Kotest, Gradle | — | 28 | — | — | — | — | 216.66 |

The smallest leads were 1.68 s on typetools and 3.04 s on picnic. The Kotlin
projects also show the largest differences in which mutants the tools list.

PIT does not run Kotest, so aedile has no join: all 28 of its mutants are
killed. Every soundness violation was checked, the mutant applied to the
source and the project's own suite run with it:

- **Supercov killed, PIT survived or no coverage (14):** code that runs only
  as a class's statics are set up (typetools' `TypeResolver` initializer,
  3; picnic's `textBorder.kt:5`; Ant's cached parser factories and package
  list, `JAXPUtils` and `JavaEnvUtils`, 5; Ant's `SymbolicLinkUtils.java:55`,
  read into a test class's static field): PIT switches a mutant into a JVM
  whose statics are already set, so the mutant never runs there, where
  Supercov loads the project's classes afresh for each mutant. kotlinpoet's
  `CodeWriter.kt:41` and `Taggable.kt:73` are in `inline` functions, whose
  code runs only copied into callers compiled before PIT mutates anything;
  `Taggable.kt:28` and `:63` are reached only by a JUnit 4 parameterized
  test whose names carry identity hashes, which PIT cannot select again.
- **Supercov survived, PIT killed (2):** with the mutant applied, the
  project's whole suite passes: Ant's `FileUtils.java:1204` is killed in
  PIT's single JVM by state an earlier test left, and java-diff-utils'
  `MeyersDiff.java:130` passes all 131 tests.

PIT's own verdicts vary between runs too: typetools' `TypeResolver.java:185`
survived in some and was killed in one.

Mutants one tool lists and the other does not: on the Java projects, a few
(PIT's loop filters match some loops of a source shape and not others; a
lambda whose return type the source does not show). On Kotlin, PIT mutates
code kotlinc writes that has no source of its own (property accessors, null
checks it adds, inlined standard-library code, `when` subject comparisons):
`mutants pit` names each such mutant's category, and leaves 38 of
kotlinpoet's and 9 of picnic's as `other`. Supercov's own extra Kotlin
mutants include operators on a type the source does not show that the
compiler refuses (`unviable`). Details in `docs/design/jvm-mutation.md`.

### Go, against Gremlins 0.6.0

[Five modules at their tags, 24 December 2026](https://github.com/supercorp-ai/supercov/actions/runs/51588778770).
Both tools took turns on one GitHub-hosted Linux runner per module. Times
are medians of three rounds. Gremlins ran every test per mutant
(`--integration`, `-count=1`). Supercov's time includes the whole
`supercov mutants -- go test ./...` command, builds and measured run included.

| Module | Joined | Killed (Gremlins / Supercov) | Unviable | Gremlins | Supercov |
| --- | ---: | ---: | ---: | ---: | ---: |
| go-humanize 1.0.1 | 332 | 234 / 211 | 84 | 65.62 s | 11.60 s |
| btree 1.1.3 | 367 | 140 / 134 | 21 | 64.92 s | 16.25 s |
| golang-lru 2.0.7 | 165 | 118 / 104 | 11 | 98.31 s | 18.55 s |
| uuid 1.6.0 | 205 | 129 / 145 | 1 | 49.42 s | 16.09 s |
| cast 1.7.1 | 190 | 129 / 122 | 7 | 46.04 s | 5.23 s |

Gremlins counts some mutants that do not compile as killed. Supercov
counts them as unviable. Supercov kills 16 mutants of go-humanize's and
16 of uuid's constant declarations that Gremlins reports as uncovered.
A nested module and a `//go:build ignore` file also contribute mutants
that `go test ./...` never builds.

Six shared mutants had opposite kill and survival verdicts. Applied by
hand, the three in golang-lru passed all ten runs, as Supercov reported.
The three in uuid failed 6, 2 and 1 times in ten runs respectively. All
three outcomes depend on the clock, so a single run can give either verdict.

### Ruby, against mutant 0.17.1

[24 December 2026](https://github.com/supercorp-ai/supercov/actions/runs/51594933285).
Each project ran once on one GitHub-hosted Linux runner with four CPUs,
Ruby 3.4 and four jobs per tool. Every test was a candidate for every
subject in mutant. Supercov's total includes its measured run and strong
pass. The two tools agreed on all 4,977 shared mutants.

| Project | mutant's mutants | Supercov's mutants | Joined | Disagreements | mutant | Supercov |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| dry-inflector 1.3.1 (RSpec) | 2,061 | 2,061 | 2,061 | 0 | 238.29 s | 155.67 s |
| dotenv 3.2.0 (RSpec) | 1,345 | 2,330 | 1,345 | 0 | 204.24 s | 188.70 s |
| erubi 1.13.1 (Minitest) | 1,571 | 1,655 | 1,571 | 0 | 38.48 s | 5.03 s |

mutant has no test-unit or Cucumber integration; on ostruct 0.6.3 (test-unit,
824 mutants run) and json_test_data 1.2.0 (Cucumber, 1,313, checked in eight
shares, one a runner) every mutant the pass ran was run again by hand with
the whole suite, with no disagreement.

### Dart and Flutter, against mutant 0.1.0, dart_mutant 0.2.2 and mutation_test 1.8.1

On GitHub's `ubuntu-latest` runners (4 CPUs, Dart 3.14.4 and Flutter 3.50.4),
2026-12-26 and 27, every tool of a row on the same machine. The first time is a
clean checkout, the second a run of one file after an edit to it. Supercov's
includes its measured run:

| Project | Supercov | mutant | mutant, `-j 4` | dart_mutant | mutation_test |
| --- | ---: | ---: | ---: | ---: | ---: |
| bloc | 20.7 / 14.4 s | 925.5 / 345.9 s | | 486.8 / 219.4 s | |
| shelf | 14.4 / 7.3 s | 1,150.5 / 291.5 s | | | |
| flutter_bloc | 36.6 / 19.7 s | 139.5 / 45.7 s | 117.7 / 41.3 s | | 718.3 / 173.6 s |
| fl_chart, 3 files | 92.5 / 36.8 s | 374.4 / 87.1 s | 435.6 / 86.5 s | 717.8 / 160.5 s | |
| dio, 3 files | 116.0 / 33.2 s | | | 318.2 / 67.4 s | |

An empty cell was not measured on that machine. The tools make different
mutants, so the times are for each tool's own set. Supercov follows mutant's
rules, and these are the mutants both make:

| Project | mutant's mutants | Joined | Same verdict | Invalid in mutant alone |
| --- | ---: | ---: | ---: | ---: |
| bloc | 101 | 99 | 98 | 1 |
| shelf | 225 | 216 | 199 | 17 |
| flutter_bloc | 91 | 83 | 83 | 0 |
| fl_chart, 3 files | 242 | 237 | 237 | 0 |

None is a soundness violation. A test catches each of the 18 in the last
column; mutant could not load its wrapper around shelf's tests for those of
shelf. The rest of mutant's are mostly return values and calls Supercov leaves
out or changes differently.

dart_mutant changes other things, so fewer of its mutants are the same change.
Of bloc's 63 and dio's 56 every verdict agrees. Of fl_chart's 186, 178 agree,
and `pie_chart_painter_test.dart` catches the other 8 here: dart_mutant was
given the test file that belongs to each source file, as its plan is meant to
be used, and that one belongs to another.

### PHP, against Infection 0.35.16 and Pest

On GitHub's `ubuntu-latest` runners (4 CPUs, PHP 8.5, PCOV for the other
tools' coverage, 4 threads for each tool), 2026-12-27, medians of three rounds
with the order of the tools turned each round
(`.github/workflows/mutation-php.yml`). The times hold the measured run and
every mutant:

| Project | Joined | The same | Infection | Supercov | |
| --- | ---: | ---: | ---: | ---: | ---: |
| guzzle/psr7 (PHPUnit) | 3,733 | 3,695 | 204.4 s | 82.1 s | 2.5x |
| nikic/PHP-Parser (PHPUnit) | 6,514 | 6,493 | 372.7 s | 85.6 s | 4.4x |
| laravel/pennant (PHPUnit) | 654 | 653 | 182.7 s | 72.5 s | 2.5x |

| Project | `pest --mutate` | with `--parallel` | Supercov | |
| --- | ---: | ---: | ---: | ---: |
| spatie/period | 333.3 s | 133.4 s | 51.5 s | 2.6x |
| nunomaduro/termwind | 230.8 s | 86.2 s | 23.3 s | 3.7x |

The last column is how many times as long the other tool took, for Pest with
`--parallel`. Pest makes a smaller set of mutants, and names none it caught, so
its verdicts are not joined.

Every mutant was also put into a plain copy of its project by hand, and the
project's own command run with it. Supercov's verdict is the same in all but
four of 12,980 places, and those four are explained in the
[design record](design/php-mutation.md#validation). Infection's differ mostly
because it runs only the tests whose `@covers` names the class: a mutant
another test catches is `escaped`, as nearly all of psr7's 38 are. One of
Pennant's is caught only with the tests in another order.

sebastian/diff is not in the table. PHPUnit itself uses that package, and
Infection let through 505 of 847 mutants there that fail the project's own
command by hand, among them mutants of `Chunk` under `Chunk`'s own tests: what
ran was not the mutated file. Supercov's verdicts there are those by hand. It
took 40 minutes, since nearly 4,000 tests reach the innermost loop and a mutant
that survives there runs them all.

### C#, against Stryker.NET 5.2.0

Each project ran on one GitHub `ubuntu-24.04` runner with four CPUs. We used
.NET 10 on 27 and 30 December 2026. Supercov's times include the measured
test run, builds and mutation testing. The last column divides Stryker.NET's
time by Supercov's first time.

| Project | Mutants | Joined | The same | Stryker.NET | Supercov, first / again | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| GuardClauses (xUnit) | 284 | 271 | 271 | 55.6 s | 12.2 / 8.0 s | 4.6x |
| MoreLINQ (NUnit) | 2,424 | 2,171 | 2,155 | 238.8 s | 88.4 / 69.5 s | 2.7x |
| FluentValidation (xUnit) | 4,871 | 4,649 | 4,642 | 2,468.6 s | 141.8 / 132.5 s | 17.4x |
| Polly.Core (xUnit) | 1,051 | 937 | 937 | 851.4 s | 178.4 / 180.3 s | 4.8x |
| Serilog (xUnit) | 2,358 | 2,175 | 2,174 / 2,173 | 813.9 s | 295.5 / 262.5 s | 2.8x |

Joined counts changes with a verdict from both tools. In the
[27 December run](https://github.com/supercorp-ai/supercov/actions/runs/52058635130),
MoreLINQ and FluentValidation account for 23 disagreements. Applying each
change to the source and running the tests gave Supercov's result in 20
cases. Three changes failed to compile. The earlier workflow saved only
Supercov's second set of verdicts. For FluentValidation we mapped the
lines after the comments added for Stryker.NET back to the original source.
This recovered 44 more shared changes, all with the same verdict.

We dropped two results from that run. On Serilog two tests failed before
Supercov tried any changes. On GuardClauses only Stryker.NET skipped
`ReturnsExpectedValueWhenGivenValidSqlDateTime`. The table uses the
[30 December rerun](https://github.com/supercorp-ai/supercov/actions/runs/52794102383)
with matching filters. All 271 shared verdicts on GuardClauses matched
on both runs of Supercov.

On Serilog both tools skip `ILoggerDefaultMethodsShouldBeInSyncWithLogger`,
which compares compiled code that instrumentation changes. The two
agreement counts are for Supercov's first and second runs against the same
Stryker.NET report. Removing the statement on line 78 of `LogEvent.cs`
survived both times and in a plain source replay. Stryker.NET timed out.
Changing `completed == timeout` to `completed != timeout` on line 287 of
`BatchingSink.cs` survived in Stryker.NET and on Supercov's first run.
Supercov and the source replay caught it on the second run. In a
[separate replay](https://github.com/supercorp-ai/supercov/actions/runs/52779784505)
the same test failed six times and passed twice with the edit. All eight
unmodified runs passed 780 tests.

The workflow now saves both reports, rejects failed commands and checks
Supercov's test outcomes across the two rounds. Stryker.NET reports
discovered test IDs, which do not always match the number of cases in
the test runner's summary. GuardClauses had 823 IDs and 953 cases,
MoreLINQ 2,378 and 2,387, FluentValidation 843 and 895, Polly.Core 746
and 825, and Serilog 780 and 780. The same filters do not establish
that both tools ran every data row.

We also tested eShopOnWeb on .NET 11 in the 30 December run. We left
it out of the table. Supercov tried changes across the solution and
Stryker.NET focused on the Web project. Both reported 87 tests.
Of 687 shared changes, the tools agreed on 590 the first time and
584 the second. Supercov switched between killed and survived on
72 of its 2,114 changes, including 48 in Web. We found 21 disputes
only on the second run. The workflow now replays disagreements from
either run and checks the plain test summary before counting a kill.

We found that an EF Core in-memory database could keep rows from a
previous copy of the test code. This made tests fail with the change
turned off and hid real kills. On two account pages, [giving each copy
its own store](https://github.com/supercorp-ai/supercov/actions/runs/52803082719)
recovered seven missed kills and matched all 45 verdicts from fresh workers
twice. In a separate [whole-solution check with fresh workers](https://github.com/supercorp-ai/supercov/actions/runs/52797474417),
682 of 687 shared verdicts matched Stryker.NET. We [edited the five
disputed sites directly](https://github.com/supercorp-ai/supercov/actions/runs/52806366860).
The tests failed twice on every edit, as Supercov reported. The
unmodified project passed all 87 tests before, between and after the rounds.

With [separate databases in reused workers](https://github.com/supercorp-ai/supercov/actions/runs/52811635343),
2,109 of 2,114 verdicts matched the fresh workers. We [applied the five
differences by hand](https://github.com/supercorp-ai/supercov/actions/runs/52817846505).
In all three rounds the tests caught four edits, as the reused workers
reported. The fifth enabled endpoint discovery at line 69 of `Program.cs`.
It survived every replay. Supercov reported a service resolution failure
only in the reused worker. All four unmodified runs passed 87 tests.

### C and C++, against Mull 0.40.0

Each project ran on one GitHub `ubuntu-26.04` runner with four CPUs.
The [cJSON run](https://github.com/supercorp-ai/supercov/actions/runs/52763564410)
was on 30 December 2026 and the other four were on 27 December. Mull used
Clang 22 and its default mutators. Supercov ran with Clang 22 and with GCC 15.
The tools took turns. Times include configuration and builds from checkout
to the last verdict. The table shows medians of three runs except for
LevelDB, which ran once with the slowest tests left out for both tools.
The [benchmark](https://github.com/supercorp-ai/supercov/blob/main/benchmarks/mutation-cpp/compare.py) runs Mull with its
compiler plugin, flags and configuration file, and calls `mull-runner` for
each test program.

| Project | Mutants: Mull / Supercov | Mull | Supercov, Clang | | Supercov, GCC |
| --- | ---: | ---: | ---: | ---: | ---: |
| cJSON c859b25 | 670 / 1,061 | 14.3 s | 13.3 s | 1.1x | 12.2 s |
| CLI11 cbd58a3 | 1,242 / 2,635 | 102.2 s | 70.9 s | 1.4x | 85.2 s |
| fmt 208219d | 1,785 / 3,097 | 148.9 s | 97.2 s | 1.5x | 102.4 s |
| yaml-cpp 56e3bb5 | 894 / 1,954 | 453.6 s | 95.6 s | 4.7x | 102.2 s |
| leveldb 2946558 | 1,494 / 2,648 | 1,251.8 s | 507.1 s | 2.5x | 514.7 s |

The unnamed column divides Mull's time by Supercov's time with Clang.
On cJSON both compilers produced the same Supercov verdicts in all three
rounds. For the 670 shared mutations both agreed with Mull on 520 detections
and 150 survivors.

What the two say of the mutants both make, Supercov with Clang. A mutant that
no test reaches survived, as Mull has it:

| Project | Same verdict | Opposite | Not in Supercov |
| --- | ---: | ---: | ---: |
| cJSON | 670 | 0 | 0 |
| CLI11 | 1,219 | 0 | 23 |
| fmt | 1,757 | 9 | 19 |
| yaml-cpp | 859 | 0 | 35 |
| leveldb | 1,276 | 11 | 207 |

We looked at the 20 opposite verdicts, and changed the code by hand where that
could settle one:

- **fmt**: four that Mull calls detected pass all of fmt's tests when changed by
  hand. Four that only Supercov detects fail those tests, write past an array
  or have other undefined behaviour, and so has the ninth.
- **leveldb** had seven detections by Supercov alone. We applied each
  change separately and [ran CTest without either mutation tool](https://github.com/supercorp-ai/supercov/actions/runs/52762533202)
  on the same revision with Clang 22 and the same test filter. Three failed
  tests and two reached the 45-second limit. For each of the changes at
  lines 1227 and 1504 of `db/version_set.cc`, `c_test` failed an assertion
  in nine of ten runs and passed once. Both verdicts can occur. The three
  unchanged runs passed. The other four differences were detections by Mull
  alone. All four have undefined behaviour or read out of range, so what a
  test sees depends on the build.

Almost all that are not in Supercov are operators inside `assert(…)` or in
what another macro is given, which it does not change: all 207 of leveldb's
are in an `assert`. These verdicts of Mull's are from one more run that no
time counts, with every mutant in every program: as it is timed above, it
passes over some that the tests reach.

### Swift, against Muter

In the [31 December comparison](https://github.com/supercorp-ai/supercov/actions/runs/52886111730)
the two tools took turns on a four-core Linux runner per package with
Swift 6.4.4. We used Muter at `c2125526` because release 17 does not build
on Linux. The median of three runs includes building and running the tests.
We excluded the initial warm-up and any run that crashed before reporting
verdicts. A timeout counts as killed in the comparison. The two packages
that use XCTest have [newer swift-algorithms](https://github.com/supercorp-ai/supercov/actions/runs/52906799134)
and [swift-collections](https://github.com/supercorp-ai/supercov/actions/runs/52903230307)
results with the extra checks for guard conditions.

| Package | Mutants, Muter / Supercov | Joined | Same verdict in rounds 1 / 2 / 3 | Muter | Supercov |
| --- | ---: | ---: | ---: | ---: | ---: |
| swift-log | 58 / 215 | 56 | 56 / 56 / 56 | 114.5 s | 78.8 s |
| swift-argument-parser | 221 / 384 | 219 | 219 / 219 / 219 | 1,176.3 s | 240.8 s |
| Vapor's utilities | 98 / 265 | 97 | 95 / 93 / 94 | 1,012.7 s | 819.8 s |
| swift-algorithms | 16 / 922 | 12 | 12 / 12 / 12 | 114.1 s | 206.2 s |
| swift-collections' deques | 95 / 1,237 | 18 | 18 / 18 / 18 | 913.5 s | 1,247.7 s |

Muter compiles its changes together. To get a build we disabled operators
at particular lines. We used 78 such exclusions in swift-log, 47 in
swift-argument-parser, 77 in Vapor, 817 in swift-algorithms and 979 in
swift-collections. Muter also left out `StreamLogHandler.swift`. Its times
exclude this preparation. Supercov handles compiler refusals itself.
In three cases in swift-argument-parser and ten in swift-collections, the
compiler rejected the code that switches between the original and the
changed version. Supercov reported these as errors.
In swift-collections an `#if` kept 77 of Muter's 95 changes out of the
build. Muter counted them as survivors. Supercov left them out.

We paired the two runs in each round and checked that every shared edit
produced identical source, including spaces in strings and line breaks.
The tools agreed on all 305 shared edits outside Vapor in each round.

Only Supercov tried two changes to the guard on line 331 of
`MinMax.swift` in swift-algorithms. Both sent the largest integer to
`reserveCapacity`. With [the comparison reversed](https://github.com/supercorp-ai/supercov/actions/runs/52899252288),
five tests passed together on all 24 direct source replays. The test
that requests the maximum count failed on its own all 24 times.
Supercov caught both changes in all three timed rounds.

Two other edits in that package varied. Removing a sort on line 26 of
`MinMax.swift` survived twice and was caught once. With shuffled inputs
the [direct edit](https://github.com/supercorp-ai/supercov/actions/runs/52905874360)
failed nine times in 120 runs of the test. Changing `<` to `<=` on
line 437 of `Permutations.swift` hit the 17 second limit once and passed
twice in about 16.5 seconds.

On Vapor the tools disagreed on six distinct edits. We applied each one
to the source and ran all 660 tests three times. Five passed every time,
as Supercov reported. The sixth replaced `..<` with `...` on line 186 of
`FileIO.swift`. The byte range then included one extra byte. The plain
suite passed once and failed twice. Muter caught this change twice.
Supercov caught it in all three rounds, with 29 tests selected each time.

An [earlier build](https://github.com/supercorp-ai/supercov/actions/runs/52849448834)
missed that change in all three rounds. In a
[separate comparison](https://github.com/supercorp-ai/supercov/actions/runs/52882944704)
the earlier build missed it again. Rechecking a passing Swift Testing
group after other workers finished caught it three times in three tries.
A test that only fails some of the time can still pass every replay.

## Cost, and turning it off

Mutation testing costs nothing until it is asked for:

- A plain run (`supercov -- <tests>`) places no probe and lists no mutant.
- The first `runs <id> mutants` lists the run's mutants from its sources and
  keeps the list beside the run. A file changed since the run is left out
  until it is measured again.
- The HTML reports and the run summary show mutants only for a run that
  listed them.

What costs time:

- **The value probes** (`SUPERCOV_MUTANTS=1`, which `supercov mutants` sets)
  record the values that decide a mutant's infection, so more mutants are
  decided without running. Over a measured run without them:
  - Python: 0.98 to 1.15 times (16-CPU AWS c8a and m8a.4xlarge, 2026-11-22);
  - Rust: 4 to 11% more, warm builds (16-CPU AWS c8a and m8a.4xlarge,
    2026-11-22);
  - Go: within the noise, with up to 0.11 s for the type checker's facts
    after an edit (16-CPU AWS c8a.4xlarge, 2026-11-22);
  - Ruby: 1.02 to 1.16 times the whole run (16-CPU AWS c8a and m8a.4xlarge,
    2026-11-22);
  - JavaScript and TypeScript: 1.4 to 1.7% on hono and 2.6% on ufo (Vitest),
    3.6% on cron-parser (Jest) and 4% on negotiator (Mocha), medians of 5
    (16-CPU AWS c8a and m8a.4xlarge, 2026-11-22).
- **The strong pass** reruns tests, so it takes about as long as the
  established tool on the same project: the tables above. Use `--diff` on a
  pull request to run only the change's mutants, and `--shard` to split a
  large pass across jobs.

To turn it off, measure without `SUPERCOV_MUTANTS` and do not run `supercov
mutants` or `mutants test`; a run's coverage is the same either way.
`npx supercov runs clean` removes stored runs with their mutants and verdicts.

See [CLI reference](cli.md#mutants) for every option.
