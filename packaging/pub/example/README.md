```sh
# Run the tests with coverage.
dart run supercov -- dart test

# What no test reaches, file by file.
dart run supercov runs latest files

# Change the code in small ways and see which changes no test notices.
dart run supercov mutants
```
