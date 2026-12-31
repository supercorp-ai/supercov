# Python mutation: validation against mutmut

The corpus and scripts that check Supercov's Python mutants against mutmut
3.8.1 (`docs/design/python-mutants.md`).

## Projects

| Project | Tag | Source | Suite |
| --- | --- | --- | --- |
| python-slugify | v9.2.0 | `slugify/` | pytest, unittest-style classes, CLI tests that run `python -m slugify` |
| cachetools | v8.0.2 | `src/cachetools/` | `unittest.TestCase` classes, run by pytest and by `python -m unittest` |
| parse | 1.22.4 | `parse/` | pytest with `--doctest-modules`, README doctests and pytest-cov |
| humanize | 4.17.0 | `src/humanize/` | pytest with doctests, freezegun, pytest-benchmark and translations |
| markupsafe | 3.0.3 | `src/markupsafe/` | a C extension beside the pure Python code; a session-scoped, parametrized autouse fixture runs every test against both |
| semver | 3.0.4 | `src/semver/` | heavily parametrized pytest, doctests of the modules and the docs' `.rst` files, `--import-mode=importlib`, pytest-cov in `addopts` |

`setup.sh <project> <dir>` clones a project at its tag and installs it with
its test dependencies (uv, Python 3.12; `PYTHON_VERSION` and
`INSTALLER=pip` choose another interpreter, or `python -m venv` and pip).
markupsafe's C extension is built in place, and the setup fails if it
cannot be imported. `mutmut-config.sh` adds mutmut's
configuration: the source path and what the tests read beside the source
(python-slugify's `tools/` and README, parse's README, humanize's
`scripts/`), and humanize's and semver's `forkserver` isolation (a humanize test
changes its own parameter lists, and a semver test's parameters are context
managers that can be entered once, so neither suite can run twice in one
process).

## Scripts

- `run-supercov.sh <project> <dir> <pytest|unittest> <supercov> <out>`: one
  measured run and its strong pass, timed; copies the verdicts. `LAUNCHER`
  starts pytest through the environment's `pytest` script, `uv run` or
  `poetry run` instead of `python -m pytest`. The workflow runs markupsafe
  and semver under Python 3.10 and 3.13, pip's `pytest` script, `uv run` and
  `poetry run`, and `compare-all.sh` compares each such pass with 3.12's.
- `run-mutmut.sh <project> <dir> <out>`: `mutmut run` with one child per CPU,
  timed; writes mutmut's verdicts.
- `generate.py <src>`: mutmut's mutated tree without running anything.
- `kill_matrix.py <dir> --shard k/n --out FILE`: the full kill matrix: every
  test against every mutant. pytest collects once in mutmut's mutated tree;
  each mutant runs in a fork with mutmut's trampoline switched to it, every
  test in collection order, none skipped at the first failure.
- `compare.py <ids.jsonl> <kill-matrix.jsonl> <strong-mutation.json>
  [mutmut-results.json]`: joins the matrix to Supercov's verdicts through
  `scripts/mutmut-parity.py`'s ids, and lists every disagreement.
- `part.sh <parts.tsv> <part> <dir> <supercov> <out>`: one numbered part of
  a validation run, as `parts.tsv` lists it (project, scenario, shard), into
  the directory `compare-all.sh` reads; `part.sh <parts.tsv> list` prints the
  parts, for a CI matrix whose jobs carry only their numbers.
- `compare-all.sh <results> <dir> <out>`: every part's results joined into
  one summary.

The matrix forks after collection, so code a test module's import runs
(decorators applied at import) runs there without the mutant; mutmut's own
runs, and Supercov's, import the test modules with the mutant on. Each
disagreement is checked by applying the mutant to the source by hand and
running the suite as written.

## Checking the timed runs

```sh
gh workflow run mutation-python.yml --ref main -f timing=true
```

The two tools take turns on each project. Each starts with its own
checkout, environment and passing test suite. After all five rounds,
`ids.sh` lists mutmut's edits and `paired.py` checks each command, timing
and verdict against the plan. The artifact includes `times.jsonl`,
`ids.jsonl` and `agreement.json`. A timeout counts as a detection. A
failure during import can count as a run without starting a test.

The report lists each round's pairs of statuses and every edit with a
disputed detection, a weak result contradicted by a detection, or a
Supercov detection that changed between rounds. For each such edit, the
benchmark applies the exact source change in the checkout without mutmut's
configuration. It runs each edit three times, or 24 times if Supercov's
own detection varied between rounds. The sample size is fixed before
running the edit. Each time it runs the original pytest
suite, restores the file and reruns the unmodified suite. These checks are
outside the timings. Each command has a fresh bytecode cache path.

A change can make the suite itself vary. For example, dropping the choice
argument in cachetools replaces a predictable eviction with a random one.
The benchmark reports a variable result separately from verified agreement
only when plain pytest both passes and fails, each failure names just the
test Supercov reported, and no weak result rules out detection. See
`variableTest` and every observation for each edit in `agreement.json`.
A variable result has `supportsSupercov` set to false.

Missing or duplicate results, failed controls, an inconclusive replay
or an unexplained difference with the direct runs fail the job.
The default workflow still runs the full matrix of tests and changes.
Matching a competitor alone cannot establish that an edit is correct.
