- JavaScript mutation runs give priority to test files that caught other
  changes in the same function. A miss still runs the remaining candidates.
- A mutation command such as `npm run build && node --test` now builds once
  even if the package's `test` script includes a build. Parallel jobs could
  rebuild the package under each other and report false kills.
