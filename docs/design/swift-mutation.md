# Swift mutation testing

The mutants list and the strong pass (`docs/design/mutants.md`,
`docs/design/strong-mutation.md`) for Swift packages, through the contract in
`docs/design/mutation-drivers.md`. Reports name the set `muter@17`:
the eight operators of Muter 17, by its names.

## Where each part is

| Part | File |
| --- | --- |
| Finding mutants, and writing all of a file's into it | `runtime/swift/rewriter/Mutants.swift` |
| The switch every mutant asks | `runtime/swift/package/sc.h`, `SupercovProbes.swift` |
| The run's list, with the points each mutant is reached by | `swift_mutants.rs` |
| Building the package, and taking out what the compiler refuses | `swift_build.rs` |
| The copy of the project, and the user's command in it | `swift_strong.rs` |
| Which tests run, and what they say | `swift_judge.rs` |

## The list

The rewriter lists a file's mutants in every run, while it writes the probes:
only there is it known which of the file's code is compiled, and it takes no
time that can be measured. So a run always has its list, and `supercov mutants`
plans from the last one without measuring again.

A mutant's number is its place in its file's list, whatever the compiler makes
of it, so the list of a run is the list of its mutants' build too.

## One build

A change is copied together with the smallest piece of code around it that
Swift can choose between while it runs:

- a statement, a value after `=` or `return`, or a body's only expression:
  `if __sc_m(7) { changed } else { original }`. The compiler checks each branch
  on its own, so long expressions stay as fast to compile as they were;
- where only an expression fits, such as a condition:
  `(__sc_m(7) ? (changed) : original)`.

Several changes of one piece share one question (`__sc_r(first, count)`), so
code without its mutant on pays for one comparison.

What the compiler refuses is found by the place of its errors. A refused change
is `unviable`. A piece that cannot be a statement is written as an expression,
and one that can be neither, or whose whole body has to stay as it was, makes
its mutants `error`. The build then goes on with the rest.

## The copy

The build of the mutants and that of the probes compile different sources, and
SwiftPM keeps absolute paths in what it builds. So both use the same place, one
at a time, and the other waits under `.supercov/cache/swift/kept` with all it
built. Either builds only what changed since its own last time.

## Judging

The `swift` that stands in for the toolchain's judges the mutants itself, once
the user's `swift test` has run with none on: it has the command's directory,
variables and options. Where one command tests a package twice, a mutant that
the first tests killed is not run again.

1. The tests that reach a mutant run in one process for each library, those
   that took the least first, up to the first failure. XCTest's go to `xctest`
   by name, Swift Testing's to its helper by `--filter`. A process that ends
   well has to say that it ran as many tests as it was asked for.
2. After a failure the same tests run once without a mutant, for all mutants
   that share them. Where they fail then too they run suite by suite, and where
   that does not help the user's own command decides.
3. The test that failed runs again by itself. If it passes, or no test can be
   named, all of the mutant's tests run again at the end, with nothing beside
   them.
4. A failure that has also come without a mutant has to come five times.

A process may take ten seconds and three times what its tests took, and its part
of the machine's memory: a loop that fills memory ends long before its time does.
