# Contributing

## Before you push

```sh
npm run pre-push                  # lint and the affected tests, as CI's fast tier picks them
npm run pre-push -- --coverage    # and the changed lines held to 100% coverage, as the slow tier holds them
```

`scripts/pre-push.sh` checks what is committed, against the merge base with
`origin/main`:

1. `npm run check:lint`: the fault-site check, `cargo fmt --check` and clippy
   with warnings denied.
2. The tests CI's plan picks for the change: Supercov's own `tests affected`
   over the map main's Self Coverage keeps, then `scripts/ci-affected.mjs`,
   then `cargo nextest run` of them. The map is downloaded once per map into
   `target/pre-push` (about 1.5 GB, with `gh`); without `gh` or a map, the
   quick check's selection (`scripts/quick-check.mjs`) stands in, and the
   script says so. It runs the workspace's tests alone: the plan's table says
   which of CI's other jobs (engine integrations, wasm, workers) also run.
3. With `--coverage`, the slow tier's changed-line gate: the tests Self
   Coverage would measure for the change, measured by this commit's Supercov,
   and every line the change adds or changes held to 100% lines, branches and
   MC/DC. It builds the instrumented workspace, so it takes longer. macOS
   measures a handful of platform lines Linux does not, and the reverse.

It works on macOS and Linux; it needs `cargo-nextest`
(`cargo install cargo-nextest --locked`).

## What CI runs: two tiers

| | Fast tier | Slow tier |
| --- | --- | --- |
| Workflow | `ci.yml` | `slow-tier.yml`, calling `self-coverage.yml`, `compatibility.yml`, `react-compatibility.yml`, `next-compatibility.yml` and `release-gates.yml` |
| What | build, `cargo fmt`, clippy, the tests the change can affect, engine integrations, wasm and worker gates | Self Coverage with its 100% gate on the changed lines, Compatibility, React, Next.js, the release gates (release build, packed install, benchmark) |
| When | every push to every pull request, drafts included; every push to main, in full; each night on main | every push to main, in full; every push to a release pull request; `full-ci`; each night on main |
| How long | about ten minutes | about twenty to forty minutes |
| Platforms | Linux on a pull request; every platform on main, on a release pull request and with `full-ci` | Linux on a pull request; every platform on main, on a release pull request and with `full-ci` |
| Answer | the `Fast tier` commit status | the `Slow tier` commit status |

`Fast tier` is what a pull request needs to merge. A status, not a job's
check: a run that decided to run nothing (a label's) leaves its jobs skipped,
and a skipped check counts as passed.

### Merging

A pull request merges once `Fast tier` passes on its head:
`gh pr merge <number> --merge --match-head-commit <sha>`. Then both tiers run
on main, in full, on every platform: what merged, with whatever merged beside
it. A newer push to main replaces the run of the one before, so a burst of
merges is checked once, together. When main goes red, fix it forward at once:
the run's step summary names what failed.

There was a merge queue until 2026-12-03, which ran both tiers again on each
group of pull requests before merging them: about forty minutes a round, and
a flaky failure restarted every group behind it, so on a day of many small
pull requests most of the day went to waiting. Merging on the fast tier and
checking main after is one run for many merges.

Two pull requests that each pass alone can still break main together: that
is what the run on main is for. Pull requests that change the same code are
better merged into one branch first and run in full there
(`gh workflow run ci.yml --ref <branch>` and `gh workflow run slow-tier.yml
--ref <branch>`), then merged together.

### Running the slow tier on a pull request

A pull request that changes engine code (a file under `crates/`) runs Self
Coverage alone on every push once it is ready for review: the affected tests,
with the lines it adds or changes held to 100%. Its `Slow tier` status waits on
that measurement, and a draft's stays pending until it is marked ready.
Compatibility, React, Next.js and the release gates run on main after the
merge.

On any other pull request the slow tier says it runs on main: its `Slow tier`
status passes as "Runs on main, after the merge", and nothing runs. It runs on
the pull request as well, in full on every platform:

- on every push to a release pull request (titled `Release <v>`, or on a
  `release/` branch);
- when `full-ci` is added: `gh pr edit <number> --add-label full-ci`.

By hand, in full, on any branch: `gh workflow run slow-tier.yml --ref
<branch>`.

On a pull request, Self Coverage measures the affected tests and the tests
written in the files the change touches, and holds the lines the change adds or
changes to 100%. `gh workflow run self-coverage.yml --ref <branch> -f
tests="<names>"` measures named tests alone, to see what they cover.

### The changelog

A pull request's changelog entry is a new file under `changelog.d/<kind>/`
(`added`, `changed`, `fixed` or `removed`), not an edit to `CHANGELOG.md`:
pull requests that each added lines under "Unreleased" conflicted with each
other. `changelog.d/README.md` says how
to write one; `node scripts/changelog.mjs preview` shows "Unreleased" with
them in. CI's first job fails a pull request that is not a release and edits
`CHANGELOG.md`.

### Waiting for CI

`scripts/wait-ci.sh <pull request number or URL | run id or URL>` waits for a
pull request's checks, or for one run. A number means supercorp-ai/supercov,
wherever it is started, and the first line names the repository it waits on. On a
pull request, the checks its base requires (`Fast tier` and `Slow tier`)
decide, and one not posted yet is waited for: right after a push, the
deferred `Slow tier` alone has passed nothing. It
sends one GraphQL query every three minutes (one per hundred checks) and
prints a line only when something finished, failed or stalled (nothing
finished for ten minutes). It exits 0 when they passed, 1 when anything
failed, and 3 when nothing was decided in four hours. Use it instead of `gh run
watch` or a `gh run view` loop: those use the REST API, which allows 5,000
requests an hour shared by everyone using the token, and several agents
polling that way used it up in minutes.

### Branch protection

The required check is the fast tier's status, from GitHub Actions:

```sh
gh api -X POST repos/supercorp-ai/supercov/rulesets --input - <<'JSON'
{
  "name": "Both tiers before a merge branch",
  "target": "branch",
  "enforcement": "active",
  "conditions": { "ref_name": { "include": ["~DEFAULT_BRANCH"], "exclude": [] } },
  "rules": [
    {
      "type": "required_status_checks",
      "parameters": {
        "strict_required_status_checks_policy": false,
        "required_status_checks": [
          { "context": "Fast tier", "integration_id": 15368 }
        ]
      }
    }
  ]
}
JSON
```

The branch need not be up to date with main (`strict` is off): main runs both
tiers on what merged. A release is the exception (RELEASING.md): it is merged
up to date with main, so that main has the tree both tiers passed on.
