# Mutation testing in GitHub Actions

Measure the full suite once, then give every job the same coverage baseline
and test command. Keep the installation and checkout the same across jobs.
Build inside that command if tests resolve the built package or spawn the
built CLI. The example uses Node and four mutation shards.

```yaml
name: Mutation testing
on: pull_request

jobs:
  baseline:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: actions/setup-node@v4
        with:
          node-version: '24'
      - run: npm ci
      - uses: supercorp-ai/supercov/setup@v5
      - run: SUPERCOV_MUTANTS=1 supercov -- node --test
      - uses: actions/upload-artifact@v4
        with:
          name: mutation-baseline
          path: .supercov/runs
          include-hidden-files: true

  shard:
    needs: baseline
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        share: [1, 2, 3, 4]
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: actions/setup-node@v4
        with:
          node-version: '24'
      - run: npm ci
      - uses: supercorp-ai/supercov/setup@v5
      - uses: actions/download-artifact@v4
        with:
          name: mutation-baseline
          path: .supercov/runs
      - run: |
          baseline="$(ls .supercov/runs)"
          status=0
          supercov mutants --diff "origin/$BASE" --shard "$SHARE/4" --budget 2400 --fail-on error -- node --test || status=$?
          mkdir -p mutation-runs
          for run in .supercov/runs/*; do
            if [ "$(basename "$run")" != "$baseline" ]; then
              mv "$run" mutation-runs/
            fi
          done
          exit "$status"
        env:
          BASE: ${{ github.base_ref }}
          SHARE: ${{ matrix.share }}
      - uses: actions/upload-artifact@v4
        if: always()
        with:
          name: mutation-shard-${{ matrix.share }}
          path: mutation-runs

  report:
    needs: shard
    if: always() && !cancelled()
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: actions/setup-node@v4
        with:
          node-version: '24'
      - run: npm ci
      - uses: supercorp-ai/supercov/setup@v5
      - uses: actions/download-artifact@v4
        with:
          pattern: mutation-shard-*
          merge-multiple: true
          path: .supercov/runs
      - run: supercov merge
      - run: supercov runs latest mutants --diff "origin/$BASE" --format markdown >> "$GITHUB_STEP_SUMMARY"
        env:
          BASE: ${{ github.base_ref }}
```

Set `--budget` below the CI job's time limit so Supercov has time to stop,
save verdicts and upload its run. A budget can leave mutants undecided.
The merged report keeps the verdicts each shard reached.
