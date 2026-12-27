# Supercov

Test coverage, test by test, and mutation testing for xUnit, NUnit and MSTest
suites: lines, branches and MC/DC, and which test reached each.

```sh
dotnet tool install --global supercov
supercov -- dotnet test
```

Or for one repository, its version kept in `.config/dotnet-tools.json`:

```sh
dotnet new tool-manifest
dotnet tool install supercov
dotnet supercov -- dotnet test
```

Then find survivors, mutants no test fails for:

```sh
supercov mutants
```

The first run fetches Supercov's program for your machine from its
[GitHub release](https://github.com/supercorp-ai/supercov/releases) and keeps
it in your cache. It needs the .NET 8 SDK or newer.

[Documentation](https://supercov.com/docs/csharp) ·
[Source](https://github.com/supercorp-ai/supercov)
