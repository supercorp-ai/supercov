# C and C++ mutation testing

The mutants list and the strong pass (`docs/design/mutants.md`,
`docs/design/strong-mutation.md`) for C and C++, through the contract in
`docs/design/mutation-drivers.md`. The reference tool is Mull
(`mull-project/mull`), compared at 0.40.0.

```sh
npx supercov mutants -- ctest --test-dir build
npx supercov runs latest mutants
npx supercov runs latest mutants test
```

## Which mutants

| Mull's mutator | Operators | Supercov's mutator |
| --- | --- | --- |
| `cxx_eq_to_ne`, `cxx_ne_to_eq` | `==` `!=` | `EqualityOperator` |
| `cxx_lt_to_le`, `cxx_lt_to_ge`, and those of `<=` `>` `>=` | each to the boundary's other side, and negated | `EqualityOperator` |
| `cxx_add_to_sub`, `cxx_sub_to_add`, `cxx_mul_to_div`, `cxx_div_to_mul`, `cxx_rem_to_div` | binary `+` `-` `*` `/` `%` | `ArithmeticOperator` |
| `cxx_pre_inc_to_pre_dec` and its three relatives | `++` `--` | `UpdateOperator` |
| `cxx_minus_to_noop` | unary `-` removed | `UnaryOperator` |
| `cxx_add_assign_to_sub_assign` and its relatives | `+=` `-=` `*=` `/=` | `AssignmentOperator` |
| `cxx_remove_negation` | `!` removed | `UnaryOperator` |
| `cxx_remove_void_call` | a call that is a statement of its own | `CallExpression` |

Mull changes the compiler's own tree and Supercov the source, so only what is
written is mutated here: no comparison the compiler makes for a `for (x : y)`,
and each place in a template once, however often it is used.

A mutant's id is its operator's span (1-based line, 1-based byte column), its
mutator and what the operator becomes: `src/sum.c:6:7-6:8:EqualityOperator:>=`.

## One build

`cpp_instrumenter.rs` writes the mutants into the same copy the probes go into,
and the compiler sees both at once. In C++ an operator becomes a call of a
small template (`::__scv::lt<n>(a, b)`), which knows from the types whether
there is anything to mutate: numbers and pointers have a mutant, objects of a
class keep their operator. In C it is an expression that picks by the number of
the mutant that is on, with the author's own expression last. A switch reads
one integer, set from `SUPERCOV_CPP_MUTANT` as the program starts.

Each compiled place leaves its number in a section of the object file. A mutant
whose place no program holds, behind an `#ifdef` this build leaves out, is not
listed. Where the compiler refuses a switch, it is taken out and the file
compiled again, as with a probe.

The pass starts from the programs the measured run built where its command and
the sources are the same (`tests.json` in the copy's state), and otherwise
builds and runs once more.

## The pass

`cpp_strong.rs` has the results, `cpp_judge.rs` runs the mutants and
`cpp_yard.rs` makes the folders they run in.

- A mutant's candidates are the tests that reached its line. Tests of one
  program run in one process, picked with the framework's own filter: through
  the environment where it can be (`GTEST_FILTER`), else as arguments.
- Programs are tried cheapest first, and few tests before many.
- Each worker has a folder with links to the project's files and real copies of
  those the tests write, put back after every run by the time of last change,
  since a program may set the modification time itself.
- A failure is a kill only if the same tests pass there without the mutant.
  Where they do not, for want of memory or of the real folder, the program is
  run without the memory limit, and then in the copy itself, alone.
- A page of memory shared with the program names the test that was running, so a
  crash or a `timeout` has a test to its name.
