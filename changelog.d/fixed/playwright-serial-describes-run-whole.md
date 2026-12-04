- A Playwright strong pass runs a `test.describe.serial` whole: each run is a
  fresh copy of the describe, with its own `beforeAll`, and one mutant
  through all of its tests. Before, each test ran on its own, on the page and
  state that earlier runs had left. On a web app's suite, a run of "create a
  new poll" met the guest's open poll that an earlier run had made, stalled on
  the app's limit dialog, and the mutant was counted as a kill: seven false
  kills among ten mutants of the app's Sentry setup.
