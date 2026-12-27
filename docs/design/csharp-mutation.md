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
