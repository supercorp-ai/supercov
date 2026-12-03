- A Kotlin mutant in an expression body (`fun f() = e`) runs only against the
  tests that ran the body: such a body has no statement for the measured run
  to see, so every test was its candidate. On kotlinpoet and picnic a third
  fewer tests run per mutant, the strong pass is 10–20% shorter, and mutants
  no test ran are `no-coverage`, as PIT says, instead of `survived`.
