- A Ruby strong pass over a test-unit suite runs its mutants. The pass runs
  tests through test-unit's mediator, which test-unit loads only for its
  console runner, the one the pass replaces: a suite run as `ruby -Ilib
  test/x_test.rb` had every mutant come out an error (`uninitialized
  constant Test::Unit::UI::TestRunnerMediator`).
