# C# mutation testing

The mutants list for C#, through the contract in
`docs/design/mutation-drivers.md`. The reference tool is Stryker.NET, pinned
at 5.2.0 with its Standard mutation level; reports name the set
`stryker-net@5.2.0`.

The code: `runtime/csharp/compiler/Mutants.cs` (which changes there are),
`crates/supercov-engine/src/csharp_mutants.rs` (the list),
`csharp_tools.rs` (`Asked`: what a build asked of the compiler).

## Which mutants

| Mutator | What changes |
| --- | --- |
| `ArithmeticOperator` | `+` and `-`, `*` and `/`, `%` to `*`; not where strings are joined |
| `EqualityOperator` | `<` `<=` `>` `>=` to the opposite and to the boundary's other side, `==` and `!=`, `is` and `is not`, `< 5` in a pattern |
| `LogicalOperator` | `&&` and `\|\|`, `and` and `or` in a pattern, `^` of booleans |
| `BitwiseOperator` | `&` and `\|`, `^`, `<<` `>>` `>>>` |
| `AssignmentOperator` | `+=` and the others, `??=` to `=` |
| `UnaryOperator`, `UpdateOperator` | `-x` `+x` `~x`, `x++` `x--` |
| `BooleanLiteral` | `true`, `false`, and a `!` taken away |
| `ConditionalExpression` | `a ? b : c` as if `a` were true and as if it were false, and the whole condition of an `if` or a `while` negated |
| `StringLiteral` | a text emptied, an empty one filled, `string.Empty`, `string.IsNullOrEmpty` and `IsNullOrWhiteSpace` |
| `CoalesceOperator` | `a ?? b` to either side, and swapped |
| `MethodExpression` | LINQ's methods to their opposites (`First` and `FirstOrDefault`, `Any` and `All`, `Skip` and `Take`) |
| `ArrayDeclaration`, `ObjectLiteral` | an initializer emptied, where the type is named |
| `CheckedExpression` | `checked(x)` to `x` |
| `CallExpression`, `JumpStatement` | a statement taken away |
| `BlockStatement` | a block emptied, where nothing in it changes: what is inside says more |

A few of these depend on what the code means and not only on how it reads:
what a `+` joins, whether the right side of a `??` can be null. So the
compiler finds them, with the project as its build had it. A change that
cannot compile whatever is around it (`"a" - b`) is left out; Stryker.NET
lists it, tries it and reports a compile error.

`// Stryker disable all`, `// Stryker disable once String: reason` and
`// Stryker restore all` are read as Stryker.NET reads them: for the node
after a `once`, and else for the rest of the block or member. What they turn
off is not listed. Code marked `[ExcludeFromCodeCoverage]` and generated code
have no mutants, as they have no coverage.

## Listing

Every build keeps what it asked of the compiler beside the project's map
(`supercov.asked.json`, and the response files MSBuild deletes afterwards).
Asked again, the compiler has the same project within the time it takes to
read it, and nothing is built.

- A run with `SUPERCOV_MUTANTS=1` lists its mutants as it ends and carries
  them in its archive.
- Any other run's are listed when they are asked for, from the copy it left.
  A file is listed only where the copy has it as the project does and its
  points are the ones the run recorded; else it changed since the run.
- A file that several projects compile, or one project for several
  frameworks, has the mutants of all of those builds, each once.

A mutant is linked to its innermost function and statement, which say which
tests ran it; a block, to the first statement in it. One in a LINQ query is linked to neither, as a query runs when
what it finds is asked for and not where it is written: every test is a
candidate for it.

## Against Stryker.NET

Lists of the same commits by both, 2026-12-27. Nearly all that is only in
Stryker.NET's does not compile: mostly the block of a method that has to
return something. The rest is `x is A or B` made `x is not A or B`, which C#
reads as `(not A) or B`.

| Project | In both | Only Stryker.NET's | Only Supercov's |
| --- | ---: | ---: | ---: |
| GuardClauses | 284 | 1 | 0 |
| MediatR | 837 | 15 | 0 |
| MoreLINQ | 2,424 | 77 | 0 |
| Polly.Core | 1,032 | 53 | 0 |
| Serilog | 2,358 | 103 | 0 |

## The strong pass

`csharp_strong.rs` drives it. Nothing is built for a mutant, and no test
runner is started for one.

**One compilation with all mutants.** The compiler has every project that
tests run with once more, from what the last build asked of it, with each
planned mutant behind `Supercov.S.M(<number>)`
(`runtime/csharp/compiler/Switches.cs`). A change to an expression is a
choice around the expression; where C# does not allow that, around the
statement, then around the block. One the compiler refuses there too is
`unviable`, with its error. Where the code decides whether a variable is
always assigned, each suspect is compiled alone. Each loop counts its turns
and each function looks at the stack, so that an endless one ends its test
and not the process. A project the compiler does not take with its mutants is
compiled as it is, and its own are an `error`.

The libraries go into a copy of the directory each project's tests run from,
beside it, so what tests look for by a path relative to it is there. The
newest framework a project's tests are built for is the one they run on.

If the copy's last build is not of the project as it is now, the test command
runs in it once first: only that knows how to build what it tests.

**One process, one mutant after another.** `runtime/csharp/worker/Worker.cs`
is compiled for each project of tests, against the framework they run on, and
runs them through their own framework's runner in the same process
(`runtime/csharp/hooks/Run*.cs`). There are as many processes as processors,
or `SUPERCOV_STRONG_WORKERS`. While the tests leave the machine idle, as
those that wait for a timer do, there are up to three times as many.

The tests and the code they test are loaded into a context of their own
(`AssemblyLoadContext`), so a second copy starts with static fields as they
were at first. When the EF Core in-memory provider is present, each copy
loads EF Core too. This keeps both the named databases and the cache of
service providers with the copy. Two contexts in one test can open the same
database. The next copy starts without rows of the previous copy's types.

Within a process a mutant can run in two kinds of copy.

1. In a copy that other mutants were tried in, whose code is compiled
   already. Only a kill counts here, and only a certain one: the test fails by
   itself with the mutant and passes by itself without it.
2. In a copy of its own, where it survives or not. A kill is made certain the
   same way, or by running the same tests in the same order without it.

A callback installed by a previous test can still run when a worker
reuses a copy. If the reported stack frame belongs to a different test
class, the worker checks the failure in a clean copy before counting a
kill. Repeating the test in the old copy would also repeat the callback.

If a test also fails without the mutant in a process used for earlier
mutants, a new process checks it again. A test that still fails without
the mutant is set aside for that mutant only. The next one may run the
tests in a different order.

Service discovery can find every assembly in the process. A service
registered for a type in one copy cannot satisfy a request for the same
type in another. If the reported failure names
`Microsoft.Extensions.DependencyInjection`, the worker tries the edit in
a process of its own before counting a kill. A failure there still counts.

**Code that runs once.** A value kept in a static field is made by whichever
test comes first, and any other may depend on it. So the tests are run twice
without a mutant, the second time in the opposite order. A mutant that other
tests reach then, or that is reached while a type is set up, is tried only in
a copy of its own and with every test: those that reached it first, then those
that share a fixture with them, then the rest.

**Tests that cannot be set up twice.** Some libraries keep something for the
whole process and refuse a second copy, as a web application's logger can. The
project's mutants that need a copy of their own get a process of their own.
This is what makes web applications slower here than other projects.

**Time.** A test has 3 s and five times what it took without a mutant, or 8 s
and twice that where it is less. A loop has a hundred times the turns of the
longest test, and a million. A test that runs out of time is tried without the
mutant before that counts. In a process that tried other mutants a test has
only 2 s and twice its time: one that does not end there says nothing yet, and
is tried in a new process. A process that hangs is ended, one with more than 1.5 GB is not used again, and none has
more than 2 GB of managed memory.

| Status | When |
| --- | --- |
| `killed` | a test fails with it and passes without it; or the process ends, or what sets the tests up fails, without a test to name |
| `survived` | every test that can reach it passes; or its line runs and it is never evaluated |
| `timeout` | a loop or a test ran out of its limit |
| `unviable` | the compiler refuses it |
| `error` | the project does not compile with it, its tests do not run here, or they fail with it and without it |

Tests on .NET Framework, and those of frameworks other than xUnit, NUnit and
MSTest, are not run with mutants.
