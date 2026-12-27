# Supercov

Test coverage, test by test, and mutation testing for `dart test` and
`flutter test`: lines, branches and MC/DC, and which test reached each.

```sh
dart pub add --dev supercov
dart run supercov -- dart test
```

For a Flutter app:

```sh
flutter pub add --dev supercov
dart run supercov -- flutter test
```

Then find survivors, mutants no test fails for:

```sh
dart run supercov mutants
```

The first run fetches Supercov's program for your machine from its
[GitHub release](https://github.com/supercorp-ai/supercov/releases) and keeps
it in your cache. It needs Dart 3.0 or Flutter 3.10, or newer.

[Documentation](https://supercov.com/docs/dart) ·
[Source](https://github.com/supercorp-ai/supercov)
