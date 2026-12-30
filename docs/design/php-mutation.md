# PHP mutation: Infection's mutants, run in forks of the loaded suite

PHP gets the mutants list, the weak report and `supercov mutants` through the
contract in `docs/design/mutation-drivers.md`. The reference tool is Infection
0.35.16 with its default profile; its mutant set is named `infection@0.35.16`
in every list and report.

## Which mutants

`php_mutants/` lists what Infection's 158 mutators make, without running PHP:

- `tree.rs` walks mago's tree in the order Infection visits PHP-Parser's, and
  knows what surrounds each node: its method, its class, whether its value is
  used, what it is assigned to.
- `values.rs`, `operators.rs` and `statements.rs` hold the mutators, by what
  they change.
- `classes.rs` answers what Infection asks PHP's reflection: whether a method
  overrides or implements another, what it returns, and what type a class is.
  It reads the project's own and its dependencies' sources through Composer's
  maps, and PHP's own classes from `built-in.php`, which
  `scripts/php-classes.mjs` writes from PHP's stubs.

`// @infection-ignore-all` and `// @infection-ignore Name` are obeyed, as
Infection obeys them. `infection.json` is not read: what counts as source is
what the coverage run measured.

A mutant's id is `file:line:column-line:column:Mutator:replacement`, or
`removed` for the last part.

`scripts/infection-parity.php` lists Infection's own mutants of a project with
its parser and mutator classes, for a comparison one by one. The fixture in
`crates/supercov-engine/test-assets/php-mutants` has a use of every mutator;
its 1,790 mutants that both make are the same. Where the lists differ, it is
one of these:

- Supercov also mutates plain functions, closures outside classes and property
  hooks. Infection looks only at what is in a class's method.
- `LogicalOr` leaves out an `instanceof` chain over one variable. Infection
  remembers the first variable it met in the whole run and compares each later
  one with that; the rule here is per expression.
  `LogicalAndAllSubExprNegation` has the same.
- `PregMatchRemoveCaret`, `…Dollar` and `…Flags` write the closing delimiter
  that belongs to the opening one. Infection writes the opening one twice, so
  its mutant of `{^a}` is no pattern.
- Of two mutants that make the same program, one is listed.
- An array that is assigned to (`[$a, $b] = …`) keeps its items: PHP refuses
  some of Infection's mutants there.
- An anonymous class that extends nothing is still looked up in the interfaces
  it implements, so a method that has to be public stays so.
- A method of a class whose parent, or a parent of that, is declared under a
  condition (`if (interface_exists(…))`) keeps its visibility.

## Switches

`schemata.rs` writes every mutant of a file into one copy of it, each behind a
number:

- an expression: `($__sm===7?(mutant):(original))`, nested where one holds
  another.
- a statement: `{if($__sm===8){mutant}else{original}}`.

A line with three or more switches asks one question first, `$__sm>=7&&$__sm<=19`,
and is as it was for every other mutant. Without that the innermost loop of
sebastian/diff looked at 40 switches a turn and took 2.9 times as long, and a
mutant that survives there runs that loop to the end; with it 1.6 times.

`$__sm` is the function's own copy of `\PHPUnit_Supercov::$m`, read once where
the function begins. Each loop also counts its turns, whatever is on:
`--\PHPUnit_Supercov::$n||\PHPUnit_Supercov::hang();`.

Each line of the file stays where it was, so `__LINE__`, stack traces and
tests that read them agree. What no switch can hold has a file of its own,
which takes the original's place on disk while its mutant runs: who may call a
method, a parameter's default, what is assigned to, and code that a
function can have only once (a `static` declaration, a named function). So has
a changed level of `break 2` or `continue 2`, since PHP refuses a whole file
where the level is more than the loops there, and a `break` of a `switch`,
since PHP warns of a `continue` there as it compiles.

A test turns on the switch of each of the fixture's 1,819 mutants, and of 257
more in `switches`, a file of the places that no switch may take. It compares
the tree that is left with the tree of the mutant's own text, and the copy with
nothing on with the source. PHP has to take each such copy too, or every
mutant in it is lost: `php -l` took those of 46,106 files of 15 projects,
Symfony, Laravel, WordPress and Drupal among them, with 2.5 million mutants
(`the_switched_files_of_named_projects` writes them).

## The pass

`php_strong/` has three parts. `mod.rs` reads the plan, makes the copies of
the project and writes verdicts. `workers.rs` starts the project's own command
once in each copy, and talks to the PHP process in which PHPUnit is about to
run its tests (`runtime/php/supercov_strong.php`, over a connection to
127.0.0.1 with a token only the two know). `schedule.rs` decides what runs
next and what it means; it starts nothing itself, so its tests are plain
functions.

**Taking over.** PHPUnit 10.1 and later say when they start a suite; for 9 and
before, the copy's `TestResult` calls Supercov at the same place. By then the
command's configuration, bootstrap and suite are loaded. The process says
which tests it holds and waits. ParaTest and `pest --parallel` would start
PHPUnit several times over: at the first line of theirs the process becomes
the same command without the options that share tests out.

**A job** is a list of tests, a mutant or none, and limits. The process forks,
the fork cuts the suite down to those tests and has PHPUnit run it. It ends
with a signal to itself, so no shutdown function, destructor or report of the
project's runs. Where PHP has no `pcntl`, or a mutant's file was loaded before
the fork, the same command starts again instead and finds its job in a file.
Those jobs are called cold.

**What PHPUnit's exit code says** is asked of PHPUnit's own calculator after
the tests, with the project's settings. If the suite would not exit with 0
without a mutant, only failed tests count.

**In what order.** First the candidates run without a mutant, in shares, for
how long each takes and how many turns its loops take. Mutants with a file of
their own follow, while no process has loaded those files, and then those that
take longest. Within each class a mutant's quick tests run first. PHPUnit
runs a class as a group, so one quick test could put thousands of slow ones
ahead of a class that finds the failure straight away. Among classes with
the same priority we order them by the total time of the selected tests,
rounded down to whole seconds. Ties keep the order of the first test.

## What makes a verdict right

The first version of this driver gave wrong verdicts on real projects. Each
rule here comes from one of them:

- **A failure counts only where the same tests pass in the same order without
  the mutant.** Tests that depend on the one before them fail when it is left
  out, whatever the mutant. Each run that passes leaves the orders it proved;
  a failure in an order nobody has proved is run again without the mutant, up
  to the test that failed. That leaves one difference from a run of the whole
  suite: a mutant can fail a test only because a quicker test ran before it and
  left something behind. In Laravel's Pennant one mutant of 675 does, through a
  static map of names another test fills.
- **Where that run fails too, the classes run whole, in the suite's order.**
  Tests that fail even so are left out one after another. If none of the
  mutant's own is left, the mutant is an `error` and says why.
- **Tests that fail only beside others.** A share that fails runs again with
  nothing beside it. If it passes then, the whole pass runs one job at a time.
- **Each worker has a copy of the project of its own.** Tests write files.
- **Code that ran before the fork.** A data provider's code has done its work
  by then. A mutant there that survives in a fork is run again cold, and there
  the suite can have other data sets than before: they are matched by name.
- **Loops.** A test may take a million turns beyond 20 times what it takes
  without the mutant. A loop that goes on after that is a `timeout` at once.
  Loops that wait for something else end with the time limit, three times the
  tests' own time and ten seconds; that one is checked as a failure is, since a
  busy machine can cause it as well.
- **Memory.** A job may use twice what the tests use, and at least 256 MB:
  a mutant that allocates without an end is stopped before the machine is.

## Validation

- The lists were compared one by one on fourteen projects (Symfony, Laravel's
  framework, PHPUnit, Composer, Doctrine's ORM and DBAL, Carbon, Monolog, Twig,
  Mockery, Guzzle, Pest, Nette's utils and PHP-Parser): over 500,000 mutants
  are the same, and six have none of the reasons above.
- On five projects each mutant of Infection's was also put into a plain copy of
  the project by hand, and the project's own command run with
  `--fail-on-risky --fail-on-warning`. Of 12,980 places (one mutator on one
  line) 12,976 have the same verdict. The four others: one mutant of Pennant
  needs the other order (above). One of PHP-Parser's is killed here, and plain
  PHPUnit fails with it too, so the verdict by hand was wrong. One of psr7's
  makes a file PHP refuses at a line no test runs: by hand every test fails,
  here it has no coverage. And one of termwind's breaks how Pest prints, since
  Pest prints with termwind: its tests pass and the command fails.
- `scripts/php-coverage-integration.mjs` runs the 66 mutants of a small
  project under PHPUnit 8 to 13, Pest 1 to 5 and ParaTest 6 and 7, with and
  without `--parallel`, on each PHP that CI has. Every mutant has one known
  verdict.
- `crates/supercov-cli/tests/php_mutation.rs` runs a suite with and without
  `pcntl`, fails each step of a pass once, and has a test kill the process its
  suite is in.
