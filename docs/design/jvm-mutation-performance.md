# JVM mutation: where the time goes, and what was tried

The goal: Supercov's measured run and strong pass together faster than PIT
as a team runs it, on the benchmark projects (`benchmarks/mutation-jvm/`),
with every verdict as it was. Each experiment runs the benchmark on GitHub's
`ubuntu-latest` (4 vCPUs, 4 PIT threads, 4 strong-pass JVMs) through
`.github/workflows/mutation-jvm.yml`, and its verdicts are compared with the
run before it mutant by mutant (`benchmarks/mutation-jvm/compare.py`).

## The profile

Each strong-pass JVM writes a summary line beside the verdicts (`driver:
"jvm"`): its start-up before the pass, the baselines, the runs with a
mutant (the first test of each mutant, the one that loads its classes
afresh, apart), the confirmations of kills, the classes it loaded and the
JIT's time. The engine adds one for the builds it started (`driver:
"jvm-builds"`): each start, whether it was the generous retry round, and
how long it took. `summarize.py` sums them per project.

### Before (run 46079425710, 2026-11-27)

Times are summed over a project's shards; JVM times are summed over the
JVMs, four at a time.

| | commons-cli | kotlinpoet |
| --- | ---: | ---: |
| PIT (s) | 137 | 1,685 |
| suite without Supercov (s) | 24 | 883 |
| measured run (s) | 18 | 628 |
| strong pass (s) | 143 | 1,396 |
| builds started / of them retry rounds | 5 / 3 | 18 / 3 |
| build time in retry rounds (s) | 60 | 175 |
| JVM time: baselines (s, runs) | 144 (5,712) | 1,207 (17,958) |
| JVM time: runs with a mutant (s, runs) | 154 (7,394) | 829 (15,492) |
| of them each mutant's first run (s) | 95 | 148 |
| JVM time: confirmations (s) | 21 | 72 |
| classes loaded | 232,349 | 1,215,335 |

The measured run costs nothing beyond the suite (the first run without
Supercov also fills the build's caches). In the strong pass:

- **Baselines are the largest share of JVM time**: 43% on commons-cli, 56%
  on kotlinpoet. Each JVM ran every test it needed twice without a mutant,
  so with four JVMs a test was baselined up to eight times, and again in
  each round the engine started.
- **Retry rounds restart the build**: the mutants past the short limit wait
  for a round of their own, and the engine starts Maven or Gradle again for
  it. On commons-cli the three retry rounds were 60 s of a 143 s pass, for
  seven timeouts.
- **Each mutant's first test loads the project's classes afresh**: about
  60% of the run time on commons-cli. This is what keeps verdicts exact
  (no static state from another mutant or a baseline), so it stays; what
  it costs is the thing to cut.

## Experiments

### 1. Baselines shared by the pass's JVMs and rounds

A test's baseline is run once for the whole pass and written to
`baselines.tsv` in the pass's directory; another JVM, or a later round,
takes it from there. Each JVM runs a test in a fresh class loader and a
working directory of its own, so another JVM's baseline is what its own
would be; a kill is still confirmed in the JVM that saw it, so a JVM a
mutant left broken still stops.

Result (run 46082385337 against 46079425710): every verdict both runs
reached is the same (commons-cli 882 of 882; kotlinpoet, where the earlier
run's budget left 430 mutants without a verdict, every one both decided,
save a `timeout` that is now `killed` at the machine's speed). On
commons-cli the baselines run 2,744 times instead of 5,712 and take 88 s of
JVM time instead of 144 s; the strong pass took 136 s against 143 s. PIT
itself took 114 s in this run and 137 s in the one before: runs on shared
runners vary by about a fifth, so a change is judged by the profile's
counts as much as by the wall time. On kotlinpoet each of the twelve shards
is a pass of its own, and nearly every test is a candidate of a Kotlin
expression body's mutant, so each shard still baselines most of the suite.

### 2. Rounds started by the pass itself

The rounds the engine started the build again for (the mutants a JVM left
when it stopped taking mutants, then the generous round for those past the
short limit) are started by the build's own test JVM once its pass ends:
the same java, options and class path, so a round there is what a round of
a new build is, without Maven's or Gradle's start and compilation. A round
that decides nothing and lists nothing new ends them, and the engine
carries on from there as before.

Result (run 46085994371 against 46082385337): every verdict the same
(commons-cli 882 of 882; kotlinpoet 1,238, one `killed` now a `timeout` at
the machine's speed). On kotlinpoet the five retry builds (242 s) are gone;
on commons-cli one shard still started the build again for a mutant whose
test exhausts the heap (`Option.java:856`), which stopped the test JVM's
pass before it could start its rounds. This run's runners were slower than
the last (a run with a mutant took 58 ms against 44 ms on kotlinpoet), so
its wall times are not comparable; the builds it no longer starts are.

What the per-shard builds show besides: eight of kotlinpoet's twelve
shards start the build twice, the first ending after about 20 s when the
compiler refuses a switch (a Kotlin mutant that does not compile is
`unviable`); that is 180 s of kotlinpoet's strong pass.

### 3. The tests that killed the file's other mutants first (dropped)

A JVM keeps, for each source file, the tests that killed its mutants and
how many, and runs a mutant's candidates that did first, the most kills
first, the rest in the plan's order. The first kill ends a mutant's run, so
the order decides only which candidate kills it. Before, kotlinpoet's 54
mutants killed after more than 100 candidates ran 13,256 tests between them.

Dropped after its result below: the first timeout ends a mutant's run as
the first kill does, so where one candidate fails with the mutant and
another runs past its limit, the order decides `killed` against `timeout`.
No verdict in the run changed that way, but an order made from earlier
kills can, as kill-history orders did for Python and Rust
(`performance-experiments.md`). Its 12 to 14% fewer runs are left for an
order that cannot change a verdict.

### 4. The pass's own JVMs, with C1 alone

Where the pass has JVMs of its own (`SUPERCOV_STRONG_JVMS` above one), they
run every mutant and the build's test JVM waits for them, and they run with
`-XX:TieredStopAtLevel=1`. Each mutant's classes are loaded afresh, so what
the JIT compiles is thrown away with its loader; C2's compilations of it
took as much processor time as the tests did (commons-cli 266 s of JIT
against 167 s of runs with a mutant), beside them, on as many processors as
there are JVMs.

Result of 3 and 4 together (run 46091426206 against 46085994371): every
verdict the same (commons-cli 882, one `killed` now a `timeout` at the
machine's speed; kotlinpoet 1,238).

| | commons-cli before | after | kotlinpoet before | after |
| --- | ---: | ---: | ---: | ---: |
| JIT time (s) | 266 | 14 | 2,485 | 108 |
| runs with a mutant | 7,395 | 6,534 | 38,371 | 32,839 |
| their time (s) | 167 | 143 | 2,239 | 1,717 |
| baselines' time (s) | 84 | 40 | 1,707 | 1,368 |
| strong pass (s, wall) | 194 | 124 | 2,023 | 1,745 |
| measured run (s, wall) | 36 | 25 | 1,018 | 936 |
| PIT (s) | 94 | 115 | 1,346 | 1,425 |

The measured durations the plan gives the JVM pass are all 0: the
measured run records no duration for a JVM test, so each test's limits come
from its baseline alone.

**C1 alone, again, without 3 and with the generous round on the build's
JIT** (run 46171865165 against 46085994371). The `timeout` above was C1's
doing, not the machine's: `HelpFormatter.java:385` (the call removed)
allocates in a loop until the heap runs out, and its one candidate failed
with `OutOfMemoryError` at 7.3 to 9.5 s in every run before C1 (`killed`)
and passed the 10 s limit under C1 (`timeout`); kotlinpoet's
`LineWrapper.kt:60` did the same (6.5 to 8.1 s before; 8.1 to 10.6 s, and
twice a `timeout`, under C1). A mutant past the short limit is decided in
the generous round, and only there can its verdict turn on the JIT's
speed, so the generous round's JVMs now have the build's own JIT, as a
round of a new build would; every other round keeps C1. Result: commons-cli
882 of 882 the same, both mutants `killed` again; kotlinpoet 1,238 the same
save `LineWrapper.kt:66`, a `timeout` before and `killed` now, which the
runs before C1 already disagree on (`timeout` at 10.7 s, `OutOfMemoryError`
at 9.7 s, `timeout` at 10.1 s).

| | commons-cli before | after | kotlinpoet before | after |
| --- | ---: | ---: | ---: | ---: |
| JIT time (s) | 266 | 38 | 2,485 | 151 |
| runs with a mutant | 7,395 | 7,394 | 38,371 | 38,372 |
| their time (s) | 167 | 154 | 2,239 | 2,674 |
| baselines' time (s) | 84 | 56 | 1,707 | 1,614 |
| strong pass (s, wall) | 194 | 109 | 2,023 | 2,115 |

On commons-cli the pass takes half the time. On kotlinpoet the JIT's time
went, and the tests ran slower without C2 by about as much: its wall time
is the same within the runners' spread.

Where kotlinpoet's time is left: each of its twelve shards starts Gradle
three times (the measured run, the strong copy's build that the compiler
refuses a switch in, the build again without it), and each shard measures
and baselines the whole suite. Per shard the JVMs are busy for about 67 s
of a 145 s strong pass. Survivors every test reaches (22 mutants with 857
candidates each) are more than half the runs with a mutant.

### 5. Later candidates in batches (rejected)

Past a mutant's first four candidates, the rest ran in batches of up to 64,
one JUnit Platform request each, the first failing test of a batch
confirmed alone. It changed a verdict: commons-cli's
`DefaultParser.java:711` (`VoidMethodCall`) went from `survived` to
`killed`, a test that passes alone failing in a batch (a class's setup runs
once for the batch, and the batch's order is the engine's, not the
candidates'). Nor was it faster: a batch runs every test in it past the one
that kills, and the runs with a mutant rose from 6,534 to 9,406 on
commons-cli and from 32,839 to 43,832 on kotlinpoet (run 46096323495).
Dropped.

### 6. No second verification of each mutant's classes

The pass's own JVMs run with `-XX:+UnlockDiagnosticVMOptions
-XX:-BytecodeVerificationRemote`: each mutant's classes are loaded afresh,
and verifying classes the project's compiler wrote, again for every mutant,
was part of what each mutant's first test cost. Where none of the pass's
JVMs starts (a JVM that refuses an option, as the first try of this did
until the diagnostic options were unlocked), the build's test JVM runs the
pass itself. As with C1 (experiment 4), the generous round's JVMs run
without the options, as the build's own does: a mutant's verdict there can
turn on the JVM's speed.

Again on C1 with the generous round on the build's JIT (run 46175719861
against 46171865165): commons-cli 882 and kotlinpoet 1,238 of 1,238 the
same. Each mutant's first run took 79 s of JVM time on commons-cli against
94 s and 178 s against 185 s on kotlinpoet; the strong pass took 87 s
against 109 s on commons-cli and 2,013 s against 2,115 s on kotlinpoet.

Result (run 46103054380 against 46091426206): every verdict the same
(commons-cli 882, kotlinpoet 1,238). Each mutant's first run took 81 s of
JVM time on commons-cli instead of 98 s, and 157 s instead of 163 s on
kotlinpoet; the strong pass took 88 s against 124 s on commons-cli (where
this run had no retry build) and 1,660 s against 1,745 s on kotlinpoet.

Where commons-cli's strong pass goes now (shard 1, 42 s): the build and
its compilation about 6 s, the JVMs' first round 4 to 14 s each, then two
rounds of about 10.5 s for its seven mutants past the short limit, each a
`timeout` only after the generous limit's 10 s. PIT, set the same way
(`timeoutConstInMillis = 10000`), waits as long for each of its timeouts.

## Baselines on a failure only, parts, and no second round (2026-12-22)

On kotlinpoet's shard 8 a JVM spent 22 of its 32 s on baselines: 1,214 runs
of about 600 tests, before two mutants that survive 350 tests each. None of
them was needed: only a test that fails with a mutant has to be known to
pass without it. And those two mutants ran alone at the end, in two JVMs of
four; on commons-cli the generous rounds were 20 of 35 s, seven mutants of
10 s each. Now a baseline runs once a test fails, a mutant's long tests are
run in parts by every JVM, a JVM whose test will not end is replaced while it
waits, and a test's time comes from the measured run (`jvm-mutation.md`).

| strong pass, 4 JVMs, a Mac with 15 cores | before | now |
|---|---:|---:|
| kotlinpoet `PropertySpec.kt`, `MemberName.kt` (56 mutants) | 49.5 s | 22 s |
| commons-cli, 4 files (509 mutants) | 35 s | 20 s |
| commons-cli, 4 files, 14 JVMs | 22 s | 16 s |

Of kotlinpoet's 22 s, 15 are the build's. C1 alone and C2 take the same time
now (20 s each on commons-cli; 15.9 and 17.3 s with 14 JVMs).

## The likeliest killer first (2026-12-22)

With every killing test of a mutant known (each candidate run, none stopping
the mutant's run), an order can be judged by the time its tests take up to
the first kill:

| order | kotlinpoet, 427 mutants of 3 files | commons-cli, 4 files |
|---|---:|---:|
| the named test file's tests, then the fastest (before) | 447 s | 77 s |
| shared words counted, the named file first | 185 s | 40 s |
| shared words and the named file counted together, by time (now) | 120 s | 38 s |
| and the tests that killed other mutants of the run | 103 s | 60 s |

The last was left out: what a mutant is credited to would depend on the
order the JVMs came to the others. The pass over kotlinpoet's 3 files took
68 s instead of 108 s, over commons-cli's 4 files 10 s instead of 16 s.

A test was also looked up again for every mutant it was a candidate of,
which under TestNG loads its class and what that names: on typetools 25 of a
JVM's 35 s in CI. And C1 alone is kept only where the JVMs leave no
processor and no test runs for seconds.

## Next

### One build for the measured run and the strong pass (not done)

Each shard starts the build twice (three times where the compiler refuses
a switch), and a pass build cost about 31 to 36 s of each kotlinpoet shard
beyond the pass's own work (shard 9: 35 s for 4 s of mutants), about a
fifth of the whole. One build would compile the copy with its switches and
its value probes, run the suite measured, and keep its test JVM for the
pass. Not done: `strong-mutation.md` (**Not yet**) settles it for every
language. A copy holding both is measured as other code than the
project's, and which files get switches is known only once the measured run
has left its mutants undecided.

The refused switch's build (15 to 25 s on 7 of kotlinpoet's 12 shards) is
not predicted either. The refusals are `+=` on a `val` whose `+=` is
`plusAssign`, and `+` made `-` with a String operand: telling them apart
takes types the switcher does not have. A wrong guess would make a viable
mutant `unviable`, and a switch form that compiles would turn `unviable`
into a verdict.

### Reach for Kotlin expression bodies

A Kotlin expression body has no statement point, so a mutant in it is
linked to no point and every test is its candidate unless a value probe
recorded where it ran; on kotlinpoet 22 survivors had 857 candidates each,
more than half of the runs with a mutant. A reach probe, placed only in a
run measured for mutants (as the value probes are) and not counted as
coverage: `fun f() = e` written `fun f() = run { Supercov.reach(slot); e }`
(`run` is inline: the type `e` infers is the body's, a `return` in it still
returns from `f`, a suspending call still suspends). Each mutant of the body
takes the body's probe as its `probe`; `js_weak_mutation::pit_mutator`
reads a reach probe that recorded nothing as `not-reached` and one that
recorded as reached with infection unknown, so `strong_plan` keeps as
candidates only the tests that ran the body. The probe's outcomes are one
(`ran`); `jvm_strong::value_outcomes` and the runtime's probe table gain
the kind.
