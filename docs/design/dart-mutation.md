# Dart and Flutter mutation testing

The mutants list and the strong pass (`docs/design/mutants.md`,
`docs/design/strong-mutation.md`) for Dart, through the contract in
`docs/design/mutation-drivers.md`. Reports name the set `supercov-dart@1`: the
rules of `package:mutant` 0.1.0, read without the types a Dart analyzer would
give. A mutant the compiler refuses is `unviable`.

```sh
npx supercov mutants -- dart test
npx supercov mutants -- flutter test
```

## Where each part is

| Part | File |
| --- | --- |
| Finding mutants, and writing all of a file's into one source | `dart_mutants.rs` |
| The compiler of the SDK, kept running | `dart_compiler.rs` |
| The copy of the project, its packages, and the rounds of compiling | `dart_strong.rs` |
| The processes that run tests, and the jobs that wait for them | `dart_runners.rs` |
| Which tests run, and what they say | `dart_judge.rs` |
| The switch every mutant asks | `runtime/dart/mutants.dart` |
| What runs a test file's tests with one mutant on | `runtime/dart/runner.dart`, `engines.dart`, `hybrid.dart` |

## One program

Each mutant stands beside the code it changes:
`(identical(_$s.m,7)&&_$s.r()?((a - b)):(a + b))`. All test files of a package
are compiled with it into one program by the front-end server `dart test` and
`flutter test` use. The compiler names the mutants it refuses, and each is then
tried another way, until nothing is refused:

1. with its next text, where it has one (`*` becomes `/`, or `~/` where an
   `int` is asked for);
2. in a copy of the whole function body, where the code around it needs what
   the original had proved (a variable that is set, a value that is not null);
3. in a build of its own. This is also where a mutant starts that is part of a
   default value, a `const` constructor's initializer or a field of a class
   that has one: a constant cannot ask a switch;
4. not at all: it is `unviable`, with the compiler's message.

A `const` expression that holds a mutant is written twice, with and without
`const`.

## Running

Under `dart test` one process runs the jobs, each in an isolate of its own, at
most 64 at once and as many as keep the processors busy. Under `flutter test`
there is one `flutter_tester` for each processor, and each job gets an engine
of its own in it, which is what `flutter test --experimental-faster-testing`
does. The runner uses `package:test`'s own classes to run a file's groups,
set-ups and tests, so each test runs as `dart test` would run it.

A job ends early, not at a time limit:

- A loop that has turned ten times as often as in the whole file without a
  mutant, and a million times more, is endless.
- A test in which nothing happens any more and no timer is due waits for what
  will not come. The runner asks ten times a second, and waits ten times as
  long as the longest silence without a mutant.
- Five times the file's own time and 5 seconds is the limit for what neither
  of the two sees.

## Verdicts

Every test file first runs once without a mutant. Tests that do not pass then
cannot be used; a mutant only they reach is `error`, with the reason. Then, for
each mutant:

1. The tests that reached it run, those of the quickest file first, all of a
   file where they are most of it. The first failure ends the job.
   A mutant in a constant, where no probe can stand, is for every test file
   that imports its file, directly or not.
2. Where none fails, the rest of those files run. A test that does not reach
   the change can still see what it left behind, as a value made on first use.
3. A catch counts only if the same tests pass without the mutant.
4. A catch that how busy the machine is could have caused is tried again when
   little else runs: one by a test that waits for real time or for something
   outside its isolate, one that took much longer than usual, and a time limit.
5. A catch by a test that failed for no reason before, or that depends on what
   the garbage collector did, has to fail five times in new processes, and to
   pass five times in new processes without the mutant.

An isolate or a Dart program that the code under test starts does not know
which mutant is on. The runtime notes when switched code runs in one, and a
mutant that would survive then runs once more in a process where every isolate
and every program it starts has it on. Only the tests that start one run there:
each test of the mutant's files runs once by itself, without a mutant, to tell.

## Limits

- The tests run on the Dart VM. Those that need a browser or a device are not
  usable in the pass.
- No value is recorded during a measured run, so the weak report knows only
  whether a mutant was reached.
- Without types, a call that returns nothing inside a closure
  (`onTap: () => save()`) has no mutant, and neither has the value a closure
  returns.
