# Mutants: weak mutation now, strong mutation later

Supercov should report, for every mutant StrykerJS would make, how far the
run's tests got toward killing it, from the one ordinary run it already
measures. Today that is weak mutation (Howden 1982): did a test reach the
mutated code, and did the mutant's value differ there. The report and its JSON
are shaped so that strong mutation (running the tests against mutants, as
StrykerJS does) can later fill in the last step without changing either.

This record covers JavaScript and TypeScript. Python's mutants (mutmut's),
their probes and their strong pass are in `python-mutants.md`.

## The model: reach, infection, propagation

Each mutant moves through the steps of the RIPR model (Ammann and Offutt,
*Introduction to Software Testing*; DeMillo and Offutt 1991; Voas's PIE, 1992):

| Step | Question | Who answers it |
| --- | --- | --- |
| Reach | Did a test run the mutated code? | this run (statement and branch hits) |
| Infection | Did the mutant's value differ from the original's there? | this run (probes record the original's values; Supercov evaluates the mutant's) |
| Propagation and revealing | Did the difference reach the output, and did an assertion fail? | strong mutation only: running the tests against the mutant |

Weak mutation answers the first two exactly or says it cannot. A mutant that no
test infects cannot be killed by these tests (weak live implies strong live), so
"not infected" is a certain survivor, with a reason that says which input is
missing. "Infected" is a candidate kill, not a kill.

## Which mutants

Supercov enumerates the mutants itself while it instruments, with the mutators,
replacements and skip rules of a pinned StrykerJS version (10.1.1), so counts
compare with StrykerJS and can be checked against its reports. The version is
named in every report (`mutantSet: "stryker-js@10.1.1"`). A script diffs the
enumeration against StrykerJS's own instrumenter, and the release keeps that
diff empty.

A mutant's id is stable across runs: the file, its span, the mutator and the
replacement. A later strong pass can reuse a result while the file's hash and
the tests that reach it are unchanged.

### Off in a plain run, listed when asked

A plain run places no probe and lists no mutant: measuring coverage costs
what it did before mutants (listing and linking them made instrumentation
about 55% slower, every run, whether or not anyone read a mutant). The first
query about a run's mutants lists them from its sources: each file the run
measured is instrumented again with its mutants listed and no probe, its code
thrown away, and the list is kept beside the run (`mutants-listed.json`, part
of its query index's identity). A file whose points differ from the run's
changed since: it is left out until the run is measured again, which
`supercov mutants` does. Without probes, a mutant whose infection needs a
recorded value is `unknown` and the strong pass runs it (on a private
application's suites, reach alone gives 9-26% more candidate tests than the
probes). `SUPERCOV_MUTANTS=1` places the probes and lists the mutants as the
run measures.

Each probe's runtime helper (`compareV2`, `arithV2`, `assignV2`, `methodV2`,
`valueV2`) is named only once the file has a site of that kind,
after every other name the file's allocator gives. A file with no site of a
kind imports nothing for it, and the names of everything else in it are those
it has with the probes off: a file with no site at all is instrumented byte
for byte as with the probes off, but for one call that ends its top level
(`__scF.loaded()`), which tells reads of module-level values made
as modules load from later ones (`strong-mutation.md`, Module-level values).

### Ids and descriptors

An id is `file:startLine:startCol-endLine:endCol:Mutator:descriptor`, with
1-based lines and 1-based columns in UTF-16 code units, as StrykerJS's
`mutation.json` reports them. The descriptor names the mutant within its span
and mutator without printing code, so StrykerJS's mutants can be joined by id
from their replacement code:

| Mutator | Descriptor |
| --- | --- |
| ArithmeticOperator, EqualityOperator, LogicalOperator, AssignmentOperator, UpdateOperator | the new operator (`<=`, `&&`, `-=`, `--`) |
| UnaryOperator | the new operator (`+`, `-`), or `removed` for `~x` to `x` |
| BooleanLiteral | the new literal (`true`, `false`), or `removed` for `!x` to `x` |
| ConditionalExpression | `true` or `false` (a test, or a `for(;;)` given a false test), or `empty` for a switch case emptied |
| StringLiteral | `empty`, or `Stryker was here!` for an empty string or template |
| MethodExpression | the new method name (`startsWith`), or `removed` for `x.trim()` to `x` |
| OptionalChaining | the link that loses its `?`: `.name`, `[]` for a computed member, `()` for a call |
| ArrowFunction | `undefined` |
| BlockStatement, ObjectLiteral | `{}` |
| ArrayDeclaration | the replacement: `[]`, `["Stryker was here"]`, `Array()`, `Array([])`, `new Array()`, `new Array([])` |
| CallExpression | `empty` (the statement removed) |
| Regex | the mutated pattern, without slashes or flags: a literal's, or the string `new RegExp` is given |

Regex mutants are weapon-regex 2.0.6's level-1 mutants, the level StrykerJS
asks for (`js_regex_mutants.rs`): an anchor removed, a character class or
predefined class negated (a Unicode property class only under `u` or `v`),
a quantifier removed, a lookaround negated, in weapon-regex's order. A
pattern weapon-regex cannot parse has none. `js_regex_mutants.rs` is tested
against weapon-regex's own output for 4323 patterns
(`tests/fixtures/regex-mutants.json`).
The grammar is implemented twice: in `scripts/stryker-parity.mjs`, which
prints StrykerJS's own mutants with their descriptors and writes the goldens,
and in the engine's `descriptor_from_stryker`. The engine's enumeration is
tested against those goldens: same mutants, order, spans and descriptors.

## Status

Each mutant has one `status`, the furthest step known, and the per-step facts
behind it:

| status | meaning | set by |
| --- | --- | --- |
| `not-reached` | no test ran the mutated code | weak |
| `not-infected` | reached, but every evaluation gave the mutant the original's value | weak |
| `infected` | some evaluation gave the mutant another value | weak |
| `unknown` | reached, but the run cannot tell (no probe at that site, values it cannot compare, code that ran in a server process whose records carry no values) | weak |
| `equivalent` | no input can make it differ; shown by a static rule (see Equivalent mutants) | static, before weak |
| `killed` | a test failed with the mutant in place | strong (reserved) |
| `survived` | every test that reached it passed with it in place | strong (reserved) |
| `timeout` | a test ran past its time with the mutant in place | strong (reserved) |

Strong statuses replace a weak one only when a strong pass ran for that mutant.
A weak status is never shown as `killed` or `survived`. `equivalent` is decided
when the mutants are listed, from the program alone, before reach and
infection, and wins over them: whatever the tests did, they could not have
made it differ. A strong pass has no need to run it.

## Scores

- **Weak mutation score:** `infected / (infected + not-infected + not-reached)`.
  Unknown and equivalent mutants are left out and counted beside it: an
  equivalent mutant is out of the denominator, as the mutation score has
  always left equivalent mutants out (DeMillo, Lipton and Sayward 1978;
  Offutt and Untch 2001). Also shown over reached
  mutants only: `infected / (infected + not-infected)`, as StrykerJS shows a
  score over covered code.
- **Mutation score** (reserved for strong): `killed / (killed + survived + not-reached)`,
  with timeouts counted as killed, as StrykerJS does. It appears only once a
  strong pass ran, and is never estimated from weak results.

Both are shown beside coverage and never change a coverage figure.

## Command line

Reading never runs anything, as with `assertions`:

```sh
npx supercov runs latest mutants                      # per-file table and the scores
npx supercov runs latest mutants app/checkout.ts      # that file's mutants, by line
npx supercov runs latest mutants app/checkout.ts:42   # one line's mutants and their reasons
npx supercov runs latest mutants --status not-infected,not-reached
npx supercov runs latest mutants --mutator EqualityOperator
npx supercov runs latest mutants --json
npx supercov runs latest mutants --stryker reports/mutation/mutation.json   # join StrykerJS results
npx supercov runs latest mutants --stryker reports/mutation                 # every report in a directory
npx supercov runs latest mutants --format jsonl --output mutants.jsonl      # every mutant, one per line
```

The run summary gets one line, `Mutants  2,955 · weak score 85.0% · 211 not
infected (12 at a clock or random boundary) · 240 not reached · 206 unknown ·
3 equivalent`, and its JSON `data.mutants` (the `summary` below with
`mutantSet`). The part in parentheses is there only when some are. A later step has `gaps` point to `mutants
--status not-infected` when a file has some. Narrowing options (`--tag`,
`--test-file`, `--title`, `--kind`, `--runner`) narrow mutants as they narrow
every query: a mutant only other tests infect is not infected there. The
verdicts are worked out when a run's index is built, from every test it keeps,
so a kind or a runner picks its tests the way a tag does (a filtered index).
`--filter passed` and `--filter failed` are refused: the verdicts are of every
attempt, and an outcome view of them is not built.

Without a file, people see a table of files, a page of files at a time, ordered
by how many mutants a test reaches and does not infect, then by how many no
test reaches, then by name. Not-infected mutants are what only this report
shows; a not-reached mutant is a coverage gap `gaps` names already. A file no
test ran at all (every mutant not reached) comes after the files a test ran,
however many mutants it holds, and one line counts those files: listed by size,
the files a suite never loads buried the files with mutants not infected.
The table has a column of equivalent mutants after the unknown ones.
`--json`, a file, `--status` and `--mutator` page through mutants, which are
always listed by file path and then by position, whatever the table's order.

A listed mutant shows its code as `original → replacement`. Where the
original is on several lines, or the two together pass 60 characters, the
start of the original says little: a MethodExpression mutant of
`candidates.filter(…).slice(0, maxUsers)` that removes the `slice` and one
that removes the `filter` both start `candidates .filter((c) =>…`. Such a
mutant is shown by the part it changes instead: the original and the
replacement without their longest shared start and end, each cut back to where
no word or operator is split, with `…` where the shared part is left out:
`….slice(0, maxUsers) → …` and `….filter((c) => c.ready) → …`. Only mutants
whose replacement is the original with one part changed have one (operators,
method names and removed calls, `!` and unary operators); an optional link's
part would be its `?` alone, and a block's or a literal's replacement is
written whole. A one-line listing (`file:line`) shows the original after it
(`in:`).
`--format jsonl` writes all of them, one per line in that order, each as
`--json` lists it, as `gaps --format jsonl` does for gaps: a reply stops at 64
KB, about 128 mutants, and a large app has tens of thousands. The scores and counts are of
the mutants asked about: the run, a file or a line, and one mutator with
`--mutator`; `--status` picks from them without changing the scores.

`--stryker` reads one or more StrykerJS `mutation.json` reports and joins them
by id. One `--stryker` takes every report after it (the words that are a
`.json` file or a directory, as a glob gives them), and a directory stands for
every `.json` file under it. The commands a reply suggests repeat what was
given, up to three reports or directories, and otherwise write `<56 reports>`
with a line saying what it stands for. Each mutant then shows
StrykerJS's status beside Supercov's (`stryker: Killed`), and the summary
counts disagreements. A not-infected or not-reached mutant StrykerJS killed (or
timed out) is a soundness violation, and the command exits 1. This is how
releases are validated, and how a team that already runs StrykerJS gets
Supercov's reasons for its survivors.

A StrykerJS mutant's id is built from its file (relative to the project root,
or to `--stryker-root`), its location, and the descriptor
`descriptor_from_stryker` reads from its replacement and the original code the
report's `source` holds. Several reports merge by status: Killed or Timeout
over Survived over NoCoverage; Ignored, CompileError, RuntimeError and Pending
are no result and are dropped. The join is of the mutants asked about (a file,
a line, a mutator).

The HTML report shows the same, with the strong verdicts once a pass ran, for
every language: see `mutation-reports.md`. It holds nothing of mutants for a
run that listed none.

Reserved for strong mutation, not built now:

```sh
npx supercov runs latest mutants test                 # run tests against infected mutants, save statuses
npx supercov runs latest mutants test --changed       # only mutants on changed lines
```

`mutants test` will save results to the run, as `assertions assess` does, and
`mutants` will then show strong statuses. It can be much cheaper than StrykerJS
because the weak pass already knows:

- which mutants need running at all: only infected ones, since not-reached and
  not-infected mutants cannot be killed (Just, Ernst and Fraser, ISSTA 2014,
  prune the same way);
- which tests to run for each mutant: only those that infected it;
- in what order: the tests that infected it, cheapest first, stopping at the
  first failure.

## Pull requests

A pull request asks about its own lines. `mutants --diff <base>` keeps the
mutants whose span meets a line the change added or modified, from `git diff
--unified=0 --find-renames` between the merge base of `<base>` and the
commit the run measured: what the branch changed, not what `<base>` gained
since. The commit is the run's recorded revision where the checkout was
clean; otherwise the working tree is compared, untracked files counted as
added whole, and the output says so. Only the post-image is read: a deleted
line has no mutant left to kill, a renamed file's lines are its new name's,
and a hunk's lines are read by its counts, so an added line that reads `++ x`
is not taken for a file header. Git runs at the edge, in the CLI, as for
`patch`; the query gets the changed lines and filters by them.

The scores and counts are of the change's mutants, and the listing puts what
the tests leave alive first: not infected, then not reached, each with the
part it changes (see the listing above) and its reason, and one line for the
rest. `--format markdown` is that list as a table for a comment, capped at 25
rows with the command for the rest. `--fail-on not-infected,not-reached`
fails the command (exit 1) when any such mutant remains, so CI can hold a
change to it; equivalent mutants and the clock or random hint show as
anywhere else, and a hint does not exempt a mutant from the gate.

## JSON

`mutants --json` is the agent envelope's `coverage.mutants` command:

```json
{
  "mutantSet": "stryker-js@10.1.1",
  "levels": { "weak": true, "strong": false },
  "summary": {
    "mutants": 2955,
    "status": { "not-reached": 240, "not-infected": 211, "infected": 2297, "unknown": 204, "equivalent": 3 },
    "untestable": 12,
    "weakScore": 0.835,
    "weakScoreReached": 0.916,
    "mutationScore": null
  },
  "mutants": [
    {
      "id": "server/services/billing.ts:42:9-42:14:EqualityOperator:<=",
      "file": "server/services/billing.ts",
      "span": { "start": [42, 9], "end": [42, 14] },
      "mutator": "EqualityOperator",
      "original": "a < b",
      "replacement": "a <= b",
      "status": "not-infected",
      "weak": { "reach": "reached", "infection": "not-infected", "code": "operands-never-equal", "reason": "a never equal to b" },
      "strong": null,
      "stryker": null
    },
    {
      "id": "app/route.ts:687:7-689:25:MethodExpression:removed",
      "original": "candidates .filter((c) => c.ready) .slice(0, maxUsers)",
      "replacement": "candidates .filter((c) => c.ready)",
      "changed": { "from": "….slice(0, maxUsers)", "to": "…" },
      "status": "not-infected",
      "weak": { "reach": "reached", "infection": "not-infected", "code": "replacement-same", "reason": "…" }
    },
    {
      "id": "lib/quota.ts:12:21-12:26:EqualityOperator:>=",
      "original": "n > 0",
      "replacement": "n >= 0",
      "status": "equivalent",
      "weak": { "reach": "unknown", "infection": null, "code": "zero-guarded", "reason": "`>` and `>=` differ only where `n` is 0, …", "rule": "zero-guarded" }
    }
  ],
  "stryker": null
}
```

Beside this shape the reply has `run`; `file` and `line` when one was asked;
and `note` when there are no mutants, saying why and how to get them (the run
has none listed, and how to get them). `weak.code` is a
stable code for the reason, and `weak.proxy` is `true` for an infection that is
only that the code around it ran (a block or a call removed). `reach` is
`unknown` where no statement or function point contains the mutant, and for
an equivalent mutant, which is decided before reach; `infection` is null for a
mutant not reached or equivalent. An equivalent mutant's `weak.rule` is the
rule's code, which is also its `weak.code`. `weak.untestable` (`clock` or
`random`) and `weak.untestableReason` are a hint beside the status (see
Equivalent mutants). `summary.untestable` counts the not-infected mutants with
that hint. `changed` is there only where it is what a reader is shown
(above). `original` and `replacement` are
on one line, cut at 120 characters; `replacement` is the code with the mutant
in place where it is simply written from the original and the descriptor
(operators, literals, method names, optional links), and the descriptor
otherwise.

With `--stryker`, the top-level `stryker` is the join:

```json
"stryker": {
  "reports": ["reports/mutation/mutation.json"],
  "matched": 2700,
  "onlySupercov": { "total": 3, "byMutator": { "UnaryOperator": 3 } },
  "onlyStryker": { "total": 12, "byMutator": { "Regex": 12 } },
  "soundnessViolations": { "total": 0, "mutants": [] },
  "survivorsExplained": { "survivors": 420, "explained": 300 }
}
```

`soundnessViolations.mutants` lists up to 50, each with `id`, `status`,
`stryker` and `reason`. An equivalent mutant StrykerJS killed is one too: the
rule that called it equivalent is wrong. `survivorsExplained` counts StrykerJS's matched
survivors (Survived, NoCoverage) and those this run says no test infects or
reaches.

`strong` stays `null` until a strong pass fills it with `{ status, tests,
durationMs }`. `stryker` holds the joined StrykerJS status when `--stryker`
was given. A reader that knows only `status` keeps working when strong results
arrive.

## `every` and `some` that stop early

`xs.every(f)` stops at its first falsy result and `xs.some(f)` at its first
truthy one, so what the other method would give is known from the callback's
results seen, except where the call stopped at the first of several elements:
the other method would have gone on to the rest. The probe calls the
program's callback only where the program does. Where the callback is
statically pure, the instrumenter passes a copy of it as written, without the
program's probes, and in that case the probe runs the copy through the other
method over the array and records `same` or `differs`; a throw from the copy
is `unknown`. Pure is: an arrow, not async, with plain parameters, whose
concise body is made only of names (its parameters, or any other but
`arguments` and `eval`: `(item) => item.id === selectedId`), literals,
templates of those (`` (c) => c.id === `item-${key}` ``), property reads by
name or literal key (`?.` too), `!`, `typeof`, comparison and equality
operators, `&&`, `||`, `??` and conditionals of those: no call, `new`,
assignment, update, `delete`, spread, tagged template or `this`. A name read
before its declaration throws, which the probe catches as `unknown`. A
getter, or a `valueOf` or `toString` a comparison or template calls, can
still run code; the probe accepts that, as it already reads the callback's
result. Any other callback keeps `unknown` there. `find`, `findIndex` and `findLast*` have no StrykerJS mutant, so nothing
is decided for them.

### Where the method probe goes

The probe replaces the receiver (`methodV2(site, xs, "every").every(f)`), so
two places need care:

- **A returned `every`.** `xs.every(isS)` narrows `xs` to `S[]`, and a
  function returning it may get an inferred type predicate from that, which a
  probe around `xs` would lose. A returned `every` on a name is left alone
  only where its callback is, or may be, a type predicate: anything but an
  inline arrow or function expression, one that declares `x is T`, or one
  whose body is a check TypeScript 5.5 infers a predicate from (`typeof`,
  `instanceof`, `in`, or a comparison with `null` or `undefined` of its
  parameter, and `!`, `&&`, `||` of those). `return parts.every((part) =>
  re.test(part))` is probed.
- **An optional chain.** `state?.list.some(f)` short-circuits to
  `undefined` when `state` is null or undefined, and a probe around the
  receiver would end the chain. Where the call ends the chain, its one
  optional link is on a name or `this`, and the links between are member
  reads, the call is probed as `state === null || state === void 0 ? void 0
  : methodV2(site, state.list, "some").some(f)`: the probe runs only where the
  chain reaches the call, and the value is the chain's. The name is read
  again, which changes nothing; TypeScript narrows it through the test as it
  did through `?.`. A chain on any other base (`load()?.some(f)`), with more
  than one optional link, or that goes on past the call is left alone.

## Values from server processes

A test process of Vitest, Jest or Mocha, and a Playwright page, hands over a
snapshot per test: its hits, decision vectors, and the outcomes its
comparisons, selections and probes saw. A process outside the test process
-- an app server an end-to-end test drives -- and the test process of
node:test, AVA and tap write records instead, one per first hit or decision
vector in each context (a test's attempt and phase, or the process's
background). They write the values the same way:

```json
{"type":"values"}
{"type":"comparison","id":"src/a.ts:3:9","outcome":"lt","timestampMs":1793741378313}
{"type":"logical","id":"0f3c…","outcome":"RT","timestampMs":1793741378313}
```

A `comparison` record is one outcome of a comparison or infection probe site
(`lt`, `eq`, `same`, `differs`, ...), a `logical` one a selection's: `S` or
`R` for the short or the right side, `F` or `T` for a falsy or truthy value.
Each is written once per distinct outcome per context, as a hit is, and is
credited to a test as the hits around it are: by the attempt a request
names, or by time. Reading a run folds a test's value records into one
snapshot of its values, so the verdicts read them as a test process's.

`{"type":"values"}` is each writer's first record: the first line it writes
to an attempt's file (with the attempt's scope), and the first of its
background records. It says the writer records values, so its silence about
one is a snapshot's: a comparison with no record there never ran there. It
goes with the writer's work to each test that work is credited to. A test's
hits from records without it were written by a runtime older than value
records, and a not-reached or not-infected verdict that reads values, at a
mutant whose statement or function such a test ran, stays `unknown`
(`server-process`).

The note is per test, not per process: a test credited with the work of two
processes, one of them measured by an older Supercov (a server that outlived
an upgrade and was reused), is read as if both recorded values.

## The stored list

A run's mutants are archived as `mutants.json` (`schemaVersion` 1): each
file's mutants with the evidence each is linked to, without what reading it
works out again. A mutant's `id` is its file, span, mutator and descriptor,
and is written only where it is not exactly those. Of a long `original` (a
block statement's is a whole function body) it keeps what is shown of it:
the start of the whole, or of each operand around an operator, up to the
first 121 characters once whitespace is flattened, with `operator.at` moved
to where the operator is in what is kept. A mutant's line, its
replacement's, its changed part and every reason that quotes its code are cut
from no more than that. The writer keeps the whole original wherever a
shorter one would not show exactly the same, as where the replacement is
written by parsing all of it (a method call's) or from its end (an optional
link's). The run's sources are not in the archive, which keeps only their
hashes, so nothing is read back from them. A probe or comparison site in the
mutant's own file is written from its line (`:3:9` for `src/a.ts:3:9`).

A mutant also carries what the program as written says of it: `equivalent`
(`{ rule, reason }`) where a static rule shows it equivalent, and
`untestable` (`{ rule: "clock" | "random", reason }`).

## Equivalent mutants

A mutant no input can tell from the original is equivalent (DeMillo, Lipton
and Sayward 1978); no test can kill it, and the mutation score leaves it out.
Deciding equivalence is undecidable in general, but some cases are shown
cheaply from the code: Offutt and Pan (1997) by constraints, Papadakis et al.
("Trivial Compiler Equivalence", ICSE 2015) by comparing compiled code.
Supercov calls a mutant `equivalent` only by a rule that holds for **every**
input under JavaScript's semantics. A rule that holds for the inputs a program
usually sees, or that relies on TypeScript's types (which nothing checks at
run time: JSON, `any`, a cast), is not one. Each rule has a stable code, set
when the mutants are listed and saved in `mutants.json`.

### `zero-guarded`

An EqualityOperator mutant that moves a boundary at 0 (`n > 0` to `n >= 0`,
`n <= 0` to `n < 0`, and `0 < n` to `0 <= n` and the like) where an earlier
operand of the same `&&` chain is `n` itself (`n && … n > 0`), or of an `||`
chain is `!n` (`!n || … n > 0`), and `n` is a `const` whose initializer is
always a number or a bigint.

Why it is sound: the two comparisons differ only where `n` compares as 0. The
earlier operand ran first and found `n` truthy, and a `const` has the same
value whenever it is read. A number is truthy exactly where it is neither 0,
-0 nor NaN, and a bigint where it is not 0n, so `n` is not 0 there. The chain
may hold only `&&`, `||`, parentheses and type-only wrappers between the
operand and the comparison; anything else (a call, an arrow) ends it.

Why it is narrower than "`x && x > 0`": a truthy value can compare as 0. The
strings `"0"`, `" "` and `"0x0"`, an empty array, `new Date(0)` and an object
whose `valueOf` returns 0 are all truthy, and `"0" > 0` is false while
`"0" >= 0` is true. So the guarded identifier must hold a number or a bigint
for every input, which the code shows only for a `const` initialized by a
numeric literal, unary `-`, `+` or `~`, an arithmetic or bitwise operator, a
`+` of two such, or a conditional or sequence of them. A parameter, a `let`, a
member path (whose getter may answer differently on each read, and whose value
nothing types at run time), a call (`Number(s)` can be shadowed) or a `+` with
a string are not. And the `const` must be the file's only binding of its name,
the comparison inside the block (or function body: a parameter's default does
not see it) that declares it, and the file must hold no `with` and no
reference to `eval`, which can bind a name no declaration shows.

### `compiles-to-original`: compiled the same

A strong pass decides it, not the listing (`js_compiled_equivalence`). Before
the pass runs a JavaScript or TypeScript mutant the plan has not decided, it
compiles the mutant's file twice with one pinned compiler: once as measured,
once with the mutant applied in place (StrykerJS's mutated program, no
switch). Each compile parses the file, rejects it on any parse or early
error, erases TypeScript keeping every import as written
(`onlyRemoveTypeImports`), turns JSX into calls, then runs oxc's minifier
(`oxc_minifier`, the version in `Cargo.lock`) and prints the result
minified. Where the two outputs are byte for byte the same, the mutant is
`equivalent` (strong verdict `equivalent`, reason `compiles-to-original`)
and is not run.

Why it is sound: each step preserves what the program does, so a program
and its output behave alike; two programs with one output behave alike for
every input (Papadakis et al., "Trivial Compiler Equivalence", ICSE 2015).
The minifier runs with every option that trades exactness for size off:
`@__PURE__` annotations are not trusted, property reads and writes, global
reads and imports are taken to have effects, nothing unreferenced is
dropped, function and class names are kept (`f.name`), `debugger` is kept,
and nothing is renamed. What it still assumes is what any optimising
JavaScript compiler assumes: the built-ins behave as the language defines
them (`"a".trim()` is `"a"`), and the program does not read its own source
text. The minifier assumes more than that of some built-ins: that
`decodeURI`, `Object.keys`, `isNaN`, `String`, `Math`'s methods and a few
more cannot throw when their arguments have no effects, where the language
has each throw on some argument (`decodeURI("%")`, `Object.keys(null)`,
`isNaN(1n)`). It drops such a call whose value is unused, and the `try`
around it: every mutant of hono's `try { decodeURI(path) } catch { ... }`
compiled to the original, and its tests killed them. So each of these that
a file names is declared a variable of both programs first (`var decodeURI =
globalThis.decodeURI`), and a call to a variable is assumed to do anything. A function that reads its source (`f.toString()`) is the one place
the two differ, and there the strong build places no switch at all
(`function-source`); a stack trace's columns, the other way to see the
text, differ under the strong build's switches anyway. The source compared
is the source the run measured: a file whose bytes differ from the run's
source manifest is not compared, and its mutants run.

Anything short of an exact match runs as before: a file that does not
parse or compile (named on the standard error), a mutant whose node is not
found, a transform that reports an error.

Each compile is of the whole file, so the work is a file's size times its
mutants. A pass compiles at most 512 MiB of source, the cheapest files
first: a few seconds on a few cores. A file past that (a generated one,
thousands of mutants in a hundred kilobytes) is named on the standard error
and its mutants run as before.

#### Duplicates

Two mutants of one file whose compiled outputs are the same are one
program, by the same argument. The pass keeps the first in its plan and
takes the others out before sharding, so every shard takes out the same
ones; once the kept mutant has a verdict a run decides -- `killed`,
`survived` or `timeout` -- each duplicate gets that verdict, with no test of
its own run (`tests: 0`) and the reason `same-code-as:<id>`. A kill by the
kept one is a kill of the same program; a survival is the same program
surviving every test that could kill it. An `error`, or no verdict (a
budget spent), gives the duplicates nothing, and the next pass compares
them again.

### Untestable boundaries: a hint

Some mutants are not equivalent but no test can practically tell them apart. A
boundary mutant (`<` and `<=`, `>` and `>=`) differs from the original only
where its operands are equal; where an operand reads the clock or a random
number, that is one exact reading. Such a mutant carries `untestable`:

- `clock`: an operand is a clock reading. A reading is `Date.now()`,
  `performance.now()` or `new Date()` with no arguments; arithmetic (`+`, `-`,
  `*`, `/`) of readings with readings, number literals, names or member paths;
  `-x` or `+x` of one; `.getTime()`, `.valueOf()`, `Number()` or `new Date()` of
  one; a date-fns `add*`, `sub*`, `differenceIn*`, `startOf*` or `endOf*` of
  one; a `??` or `||` fallback to one (`params.now ?? new Date()`); and, up to
  two hops, a name whose `const` in a function around the comparison is
  initialized by one, or a call of a function the file declares that returns
  one (`msRemaining()` with `() => budget - (Date.now() - startedAt)`).
- `random`: the same with `Math.random()` as the reading.

The operand must be time-valued, not merely worked out from the clock: a
count, a found element or a property read of something that depends on the
time (`today && today.items.length > 0`, where `today` is
`groups.find((g) => g.isToday)`) is not a reading, and its boundary is
testable with the right data.

It is a hint, not a status: the mutant keeps its status and counts in both
scores, since a test that fakes the clock (or random) can reach the boundary.
The listing shows `(clock boundary)` or `(random boundary)` after a
not-infected mutant's reason, and the summary counts them in its not-infected
part.

## Merged runs

A run's mutants are archived as one `mutants.json`. `supercov merge` writes
exactly one for the merged run, as it writes one `manifest.json`. The list is the union by
file of the runs that listed mutants, each file's from the run whose manifest
the merge takes (the latest, where the tests grew) or else the first that
listed it. Runs that recorded a file with the same bytes enumerate the same
mutants of it, so where two such runs listed different mutant ids for it, or
one listed it and the other did not, the merge is refused; the same mutant set
(`stryker-js@10.1.1`) is required too. A file recorded with other bytes keeps
the first run's list.

A run that listed no mutants (a plain run not yet asked for them, or one from
before mutants were listed) adds no files, and its tests still count: their hits say what ran.
They recorded no comparison or probe values, though, so their silence is not
evidence. Their ids go in the merged list's `testsWithoutValues`, and a verdict
of not-reached or not-infected that reads values, at a mutant whose statement
or function those tests ran, is `unknown` (`values-not-recorded`), as for code
that ran in a server process. A test id that is in both kinds of run is counted
as one without values.

`statement-exclusions.json` is still kept once per run under `shards/<n>/`;
the reader requires every copy to be the same, which runs of one source are.

### Strong verdicts

Each run's `strong-mutation.json` holds the verdicts of a strong pass over it,
whole or a `--shard` of it. The merge keeps them in one for the merged run,
keyed by mutant id, for the mutants of the merged run's plan alone (the
mutants of the merged list, with their candidates over the merged suite). A
run lends verdicts only where its file of verdicts reads and is of the merged
list's mutant set; a run of another set is named in the merge's output and
lends none. A run some of whose tests another run measured again after a
support file changed lends none: a kill there may be its old test's. A
verdict of a file the run recorded with other bytes than the run whose list of
it the merge took is of other code, and is not read.

What a verdict claims decides how it merges:

- A mutant the merged plan decides without running it (no test reached it, no
  test infected it, or a static rule shows it equivalent) takes the plan's
  verdict, as a pass over the merged run would.
- `killed` and `timeout` say a test of that run told the mutant apart. That
  test is a test of the merged suite, so a kill in any run is a kill (killed
  before timeout). `unviable` says the mutant does not compile, whatever runs
  it.
- `survived` says no test of that run could tell it apart: the run ran it
  against each of its candidates, and its other tests did not infect it. For
  the merged suite that holds only if every test that could kill it there
  (its candidates in the merged plan, and the tests of the files it runs
  whole) is a test some run that let it survive measured, by test id, or
  one a run's tests passed with without running the mutated code (that
  run's own `no-coverage`), which could not kill it either. Shards
  of one suite each measure every test, so a survival in one stands. A unit
  run and an end-to-end run do not: where an end-to-end test infects the
  mutant and that run has no verdict, survived is not known for the merged
  suite, and the mutant is left without a verdict for a later pass to run. A
  test a run recorded without an id lends no survival.
- `error` says the mutant could not be run there: it stands only where no run
  holds anything else, and never outranks a definite verdict or an undecided
  survival.
- `no-coverage` and `equivalent` from one run, where the merged plan does not
  decide the mutant, say only that run's tests could not reach it: they claim
  nothing for the merged suite. A run's own `no-coverage` stands only where no
  run killed the mutant or let it survive: a survival elsewhere means a test
  ran it.

Runs whose mutant lists differ are refused before this (above); runs whose
verdicts are of a set the merged run does not list are skipped, not refused,
since their coverage still merges and a pass over the merged run runs what
they would have lent.

The merge says how many verdicts it took from each run. A verdict is counted
for the run it was taken from: of the runs that hold the winning status, the
first in the order the runs are merged (newest first when none is named). A
verdict the merged plan decides is counted apart. Shards of a later round each
hold the earlier rounds' verdicts alike, so the first run counts those and
each other run what its own share added.

A shard never saves into a run another job may also save into. A run's
verdicts are one file in its directory, keyed by the run's id, so copies of one
run that several jobs wrote land on one path when their stores are put
together, and all but one are lost; the merge refuses a run named twice
rather than guess. `supercov mutants --shard` therefore saves into a run of
its own even where the checkout is unchanged since the latest run (a run
restored from an earlier round, which every job of the round holds).

On an unchanged checkout that run is made, not measured
(`lifecycle::derive_run`): the newest run with the latest run's fingerprint,
not a merge, that recorded its mutants' values and whose command passed (or,
where none did, failed only in tests that failed: see
`docs/design/strong-mutation.md`, "Continuing a run whose tests failed") is
copied under a new id and start, without its verdicts and its query index.
Its evidence and every record published from it stand for the new run,
which differs only in its id. The evidence still names the run it was
recorded under as its scope, which the new run's `measuredAs` gives, and
every analysis of it reads that id; it supersedes the runs of its command a run
measured now would, keeps every verdict the restored runs hold (they were
measured on the same files), and the round's runs merge as shards of one
suite. Where no such run is restored (none recorded the values, or each one's
command failed for a reason other than its tests) the shard measures, as
after an edit, and says what kept the newest such run out.

4.29.6 measured a run of its own in every job of every round. On a large
application's e2e suite that was about 100 s of each 10-minute job, and the
measurements differed: one job's had four tests fail at random, and the next
round dropped what that run alone had decided for every mutant whose
candidates shared a test file with them. Copying a run costs a reflink or a
copy of its files (about 25 MB there) and records exactly what the restored
run records. Merging copies of one run by unioning their verdicts was the
other way out, and was rejected in 4.29.6: it needs every job's copy
downloaded apart and named by path, which the documented flow does not do.

`--budget` is the command's: it counts from its start, so measuring and
planning spend it too, and the pass gets what is left. A measurement is never
cut short (a measurement stopped halfway records nothing), so one that
outlasts the budget leaves the pass none; the summary says what measuring
took where it took half the budget or more.
`--plan` writes nothing, and reads the latest run as it is.

## What stays out

- A weak verdict that compares what the original and the mutated regex
  match: a reached Regex mutant is `infected` (its pattern differs), and only
  the strong pass says whether a test tells them apart.
- Code that ran in a server process measured by a runtime older than value
  records (its records carry no `values` note): its outcome-based verdicts stay
  `unknown`. A server process, and node:test, AVA and tap's test processes,
  record values now (see Values from server processes).
- A server process killed in the middle of an event-loop turn loses that
  turn's records, values among them, as it loses its hits. A statement whose
  hit was written in an earlier turn and whose comparison ran in the lost one
  reads as if the comparison never ran there.
- Equivalent mutants beyond the static rules above and what compiles to
  the original are not detected. They show
  up as `not-infected` with their reason, which is often what makes them
  recognisable.
