# Changelog fragments

A pull request's changelog entry goes here, not into `CHANGELOG.md`: one new
file per pull request, so two pull requests never change the same lines and
the merge queue never drops one for a conflict under "Unreleased".

    changelog.d/<kind>/<short-name>.md

`<kind>` is `added`, `changed`, `fixed` or `removed`. The file holds the
bullet(s) as they would read in `CHANGELOG.md`:

    - A Go strong pass after a Go upgrade no longer type-checks its mutants
      with a helper the old toolchain built.

`node scripts/changelog.mjs preview` prints "Unreleased" with every fragment
in it. A release pull request runs `node scripts/changelog.mjs release
<version>`, which writes the version's section into `CHANGELOG.md` and
deletes the fragments (RELEASING.md).
