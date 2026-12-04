- Playwright tests under Supercov spend less of the test process's time
  telling the browser each action's phase: the cookies are built once per
  action instead of once for every open browser context, and each page and
  worker gets the activation as a ready-made call instead of a function and
  an argument Playwright compiles and checks every time. The answers are the
  same.
