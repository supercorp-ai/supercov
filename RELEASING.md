# Releasing

## Before pushing

Run `npm run pre-push` (CONTRIBUTING.md): lint and the tests CI's fast tier
picks, on this machine. For macOS and Windows as well, run the quick check
before pushing anything that touches several crates, and before a release
commit:

```sh
gh workflow run quick-check.yml --ref <branch>
gh run watch $(gh run list --workflow quick-check.yml --branch <branch> --limit 1 --json databaseId --jq '.[0].databaseId')
```

It runs `cargo fmt`, clippy and the tests a change most likely affects on Linux
x64, macOS arm64 and Windows x64, in about ten minutes, and prints why each test
was picked (`node scripts/quick-check.mjs` prints the same selection locally).
It is a pre-check: CI and Compatibility still decide.

## What a pull request runs

Two tiers (CONTRIBUTING.md): the fast tier (`ci.yml`) on every push to a pull
request, which is what it needs to merge, and both tiers on every push to main,
in full. On a pull request each runs on Linux alone: the tests its
change can affect, by Supercov's own `tests affected` over the Self Coverage
map of main
(`scripts/ci-affected.mjs`; each workflow's step summary says why each job ran
in full, in part, or not at all). macOS, Windows and ARM, every Node and the
whole Compatibility matrix run on a release pull request (titled
`Release <v>`, or a `release/` branch), each night on main, by hand, and on
a pull request labelled `full-ci`. A pull request that changes only the
compatibility corpus (`tests/compat`) runs the `compat` tests alone.

## A release

1. A release pull request carries the `Release <v>` commit. Its changelog
   section comes from `node scripts/changelog.mjs release <v>`: "Unreleased"
   and every fragment in `changelog.d/` made into `## <v>`, the fragments
   deleted. Release native builds (CI's `native-artifacts` job) start on
   it, beside both tiers, which run in full on every platform on every push
   to it.
2. Merge it (`gh pr merge <number> --merge --match-head-commit <sha>`) once
   release native builds have passed and the `Fast tier` and `Slow tier`
   statuses both say "Passed in full". Bring the branch up to date with main
   first (and let release native builds and both tiers pass on that commit),
   and merge nothing else in between: the merge commit then has the tree
   release native builds built, which is the tree a release publishes. With
   that tree, the run on main runs neither tier again: each says "Passed in
   full on <head>", the pull request's head that passed it
   (`scripts/ci-tiers.mjs reusedFrom`). A merge of any other tree (main moved
   in between) runs both tiers in full on main.
3. A failure of a download or the network (a job that says
   `SUPERCOV_INFRA_FAILURE`, a registry's 429 or 5xx) is rerun, not treated as a
   code failure.
4. After merging, publish (`publish.yml`). It publishes nothing unless the
   tree it publishes passed both tiers in full: on that commit, or on the
   release pull request's head of the same tree, whose results it reuses --
   nothing runs again on main (`scripts/ci-tiers.mjs verify-release`). If
   main moved past the release commit, its tree is a new one: run both tiers
   on it first (`gh workflow run ci.yml --ref main` and
   `gh workflow run slow-tier.yml --ref main`), and pass the release pull
   request's native build run as `reuse-run-id`.
5. Publishing pushes the corpus branch `compat/record-<v>`. Actions cannot open
   the pull request, so open it by hand:
   `gh pr create --head compat/record-<v> --title "Record <v> in the compatibility corpus" --fill`.

## The Gradle and Maven plugins

`publish.yml` has a job for each (`packaging/jvm`), and both are off until a
repository variable turns one on. A job runs the plugin's own tests against the
release just made, so it comes last, and nothing waits for it.

**Gradle Plugin Portal.** Make an account at <https://plugins.gradle.org>; its
page has an API key and a secret. The first version is
[reviewed by hand](https://plugins.gradle.org/docs/publish-plugin), and the
reviewers may ask for a TXT record on supercov.com.

```sh
gh secret set GRADLE_PUBLISH_KEY
gh secret set GRADLE_PUBLISH_SECRET
gh variable set PUBLISH_GRADLE_PLUGIN --body every
```

**Maven Central.** Make an account at <https://central.sonatype.com>, claim the
namespace `com.supercov`, which a TXT record on supercov.com proves, and
generate a user token. Every file is signed with a PGP key whose public half is
on a key server:

```sh
gpg --quick-generate-key "Supercorp <hello@supercorp.ai>" rsa4096 sign never
gpg --keyserver keyserver.ubuntu.com --send-keys <fingerprint>
gpg --armor --export-secret-keys <fingerprint> | gh secret set MAVEN_GPG_KEY
gh secret set MAVEN_GPG_PASSPHRASE
gh secret set MAVEN_CENTRAL_USERNAME
gh secret set MAVEN_CENTRAL_PASSWORD
gh variable set PUBLISH_MAVEN_PLUGIN --body weekly
```

`every` publishes each release, and `weekly` one where the newest version there
is a week old. Central takes
[seven releases a month](https://central.sonatype.org/publish/maven-central-publishing-limits/)
for free, and asks for a
[paid plan](https://central.sonatype.org/news/20260908_publisher_tiers_commercial_use/)
for artifacts it counts as commercial.

Maven's plugin is up since 5.3.0. Gradle's waits for its first review: once it
is up, take what says so out of `docs/supported-suites.md`, name the plugin in
`README.md` and `docs/getting-started.md`, and announce it with a fragment in
`changelog.d/added`.

`node scripts/publish-jvm-plugins.mjs maven --dry-run` (and `gradle`) makes and
signs the same files and uploads nothing.

## The .NET tool and the Dart package

`packaging/nuget` and `packaging/pub` are small launchers: each fetches the
archive of its own version from the GitHub release, so publishing takes them
after the release is made. Neither needs a secret. Both are set up; this is how:

**NuGet.** Sign in at <https://www.nuget.org> and add a trusted publishing
policy, in an organization whose email address is confirmed: repository owner `supercorp-ai`, repository `supercov`, workflow
`publish.yml`, no environment. Then tell the job whose policy it is:

```sh
gh variable set NUGET_USER --repo supercorp-ai/supercov --body <your NuGet user name>
```

**pub.dev.** The first version is published by hand, from the tag of a release:

```sh
cd packaging/pub && dart pub publish
```

Then, on the package's Admin page, turn on publishing from GitHub Actions:
repository `supercorp-ai/supercov`, tag pattern `v{{version}}`, and
`workflow_dispatch` events (not `push`). Then:

```sh
gh variable set PUBLISH_DART_PACKAGE --repo supercorp-ai/supercov --body true
```
