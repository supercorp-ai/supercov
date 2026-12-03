- A Ruby mutant that no statement inside its method holds (a whole method
  body, a default argument, an `ensure`) is run against the tests that
  called the method. It was linked to the method's `def`, which runs once as
  the file loads and in no test, so every test was refused and the mutant
  was reported "no-coverage" although tests ran it: 65 of 67 disagreements
  with the mutant gem on dry-inflector, and most on erubi and dotenv.
