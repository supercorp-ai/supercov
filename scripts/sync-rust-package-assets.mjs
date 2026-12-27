#!/usr/bin/env node

import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";

const repository = resolve(import.meta.dirname, "..");
const mappings = [
  ["docs/getting-started.md", "crates/supercov-cli/assets/docs/getting-started.md"],
  ["docs/agent-loop.md", "crates/supercov-cli/assets/docs/agent-loop.md"],
  ["docs/assertions.md", "crates/supercov-cli/assets/docs/assertions.md"],
  ["docs/mutation.md", "crates/supercov-cli/assets/docs/mutation.md"],
  ["docs/ci-mutants.md", "crates/supercov-cli/assets/docs/ci-mutants.md"],
  ["docs/quality.md", "crates/supercov-cli/assets/docs/quality.md"],
  ["docs/security.md", "crates/supercov-cli/assets/docs/security.md"],
  ["docs/troubleshooting.md", "crates/supercov-cli/assets/docs/troubleshooting.md"],
  ["docs/cli.md", "crates/supercov-cli/assets/docs/cli.md"],
  ["docs/coverage-model.md", "crates/supercov-cli/assets/docs/coverage-model.md"],
  ["docs/evidence.md", "crates/supercov-cli/assets/docs/evidence.md"],
  ["docs/supported-suites.md", "crates/supercov-cli/assets/docs/supported-suites.md"],
  ["docs/verification.md", "crates/supercov-cli/assets/docs/verification.md"],
  ["docs/performance.md", "crates/supercov-cli/assets/docs/performance.md"],
  ["docs/workspace-isolation.md", "crates/supercov-cli/assets/docs/workspace-isolation.md"],
  ["docs/reports.md", "crates/supercov-cli/assets/docs/reports.md"],
  ["contracts/v1/contract.json", "crates/supercov-contracts/assets/v1/contract.json"],
  ["contracts/probe-v2/contract.json", "crates/supercov-contracts/assets/probe-v2/contract.json"],
  ["contracts/frontend-v2/contract.json", "crates/supercov-contracts/assets/frontend-v2/contract.json"],
  ["contracts/frontend-v2/examples/javascript-mixed-runners.json", "crates/supercov-contracts/assets/frontend-v2/examples/javascript-mixed-runners.json"],
  ["contracts/frontend-v2/examples/python-pytest-xdist.json", "crates/supercov-contracts/assets/frontend-v2/examples/python-pytest-xdist.json"],
  ["contracts/python-coverage-v1/contract.json", "crates/supercov-contracts/assets/python-coverage-v1/contract.json"],
  ["contracts/evidence-v3/contract.json", "crates/supercov-contracts/assets/evidence-v3/contract.json"],
  ["contracts/coverage-model-v1/contract.json", "crates/supercov-contracts/assets/coverage-model-v1/contract.json"],
  ["contracts/rust-coverage-v1/contract.json", "crates/supercov-contracts/assets/rust-coverage-v1/contract.json"],
  ["contracts/coverage-model-v1/vectors.json", "crates/supercov-engine/test-assets/coverage-model-v1/vectors.json"],
  ["contracts/probe-v2/vectors.json", "crates/supercov-engine/test-assets/probe-v2/vectors.json"],
  ...[
    "pytest-basic.json",
    "pytest-concurrency.json",
    "pytest-outcomes.json",
    "pytest-paths.json",
    "pytest-retry.json",
    "pytest-worker-crash.json",
    "pytest-xdist.json",
  ].map(name => [
    `contracts/python-coverage-v1/examples/${name}`,
    `crates/supercov-engine/test-assets/python-coverage-v1/${name}`,
  ]),
  ...["agent-error.json", "agent-page.json", "agent-success.json"].map(name => [
    `tests/golden/${name}`,
    `crates/supercov-engine/test-assets/agent/${name}`,
  ]),
  // The runtime shims the engine embeds. `runtime/` at the repository root is
  // what the npm package ships and what the language runtimes are developed
  // in; the engine reads these copies so that the crate cargo packages -- which
  // holds nothing outside its own directory -- still builds from source.
  ...runtimeFiles("javascript", [
    "atomic.cjs",
    "authoredView.cjs",
    "ava.mjs",
    "beforeProgram.cjs",
    "bootstrap.cjs",
    "bunTest.mjs",
    "capability.mjs",
    "childProcesses.cjs",
    "coverageTools.cjs",
    "diagnostics.cjs",
    "failureOutput.cjs",
    "frameworks.cjs",
    "jest.cjs",
    "jest.config.mjs",
    "jestReporter.mjs",
    "jestRuntime.cjs",
    "jestTransform.cjs",
    "launchSupervisor.cjs",
    "mocha.mjs",
    "moduleHooks.cjs",
    "nodeAssert.cjs",
    "nodeAssert.mjs",
    "nodeAssertAdapter.cjs",
    "nodeAssertStrict.cjs",
    "nodeAssertStrict.mjs",
    "nodeTest.cjs",
    "nodeTest.mjs",
    "nodeTestTopLevel.cjs",
    "nodeTypes.cjs",
    "playwright.mjs",
    "playwrightCacheThread.mjs",
    "playwrightEntry.cjs",
    "playwrightReporter.mjs",
    "playwrightStrong.mjs",
    "playwrightStrongReporter.mjs",
    "processStart.cjs",
    "provenance.cjs",
    "register.mjs",
    "resolve-loader.mjs",
    "runnerEntry.cjs",
    "runnerEvidence.cjs",
    "runtime.mjs",
    "snapshots.mjs",
    "sourceMaps.cjs",
    "sourceText.cjs",
    "strongAvaHost.mjs",
    "strongJestHost.mjs",
    "strongJob.cjs",
    "strongJobs.mjs",
    "strongMochaHost.mjs",
    "strongNodeHost.mjs",
    "strongVitestHost.mjs",
    "supportNotes.cjs",
    "tap.mjs",
    "transport.cjs",
    "typeChecks.cjs",
    "v8Coverage.cjs",
    "v8CoverageHook.cjs",
    "vitest.mjs",
    "vitestBrowser.mjs",
    "vitestCache.cjs",
    "vitestReporter.mjs",
    "vitestStrong.mjs",
    "vitestStrongReporter.mjs",
    "vitestStrongSpawner.mjs",
  ]),
  ...runtimeFiles("python", [
    "sitecustomize.py",
    "supercov_pytest.py",
    "supercov_runtime.py",
    "supercov_unittest.py",
    "supercov_probes.py",
    "supercov_instrument.py",
    "supercov_strong.py",
    "supercov_strong_pytest.py",
  ]),
  ...runtimeFiles("swift", [
    "package/SupercovProbes.swift",
    "package/SupercovTests.swift",
    "package/sc.c",
    "package/sc.h",
    "rewriter/Coverage.swift",
    "rewriter/Edits.swift",
    "rewriter/Mutants.swift",
    "rewriter/Project.swift",
    "rewriter/main.swift",
  ]),
  ...runtimeFiles("csharp", [
    "supercov.targets",
    "runtime/Supercov.cs",
    "runtime/Netstandard.cs",
    "hooks/AspNet.cs",
    "hooks/MSTest.cs",
    "hooks/NUnit.cs",
    "hooks/Tests.cs",
    "hooks/Xunit2.cs",
    "hooks/Xunit3.cs",
    "compiler/Compile.cs",
    "compiler/Coverage.cs",
    "compiler/FileMap.cs",
    "compiler/Generators.cs",
    "compiler/Hooks.cs",
    "compiler/Library.cs",
    "compiler/Mutants.cs",
    "compiler/Program.cs",
    "compiler/Renderer.cs",
    "compiler/Sample.cs",
    "compiler/Server.cs",
  ]),
  // Nested rather than flat: a Go package is a directory and a JVM class is
  // its package path, so the layout is part of what makes these compile.
  ...runtimeFiles("go", [
    "supercov/supercov.go",
    "supercov/hits.go",
    "supercov/race.go",
    "supercov/race_windows.go",
    "supercov/values.go",
    "supercov/strong.go",
    "supercov/mutants.go",
    "supercov/size.go",
    "mutants/main.go",
    "mutants/go.mod",
  ]),
  ...runtimeFiles("jvm", [
    "com/supercorp/supercov/Supercov.java",
    "com/supercorp/supercov/SupercovListener.java",
    "com/supercorp/supercov/SupercovTestNGListener.java",
    "com/supercorp/supercov/SupercovAntFormatter.java",
    "com/supercorp/supercov/SupercovStrong.java",
    "com/supercorp/supercov/SupercovStrongPass.java",
    "com/supercorp/supercov/SupercovStrongTestNG.java",
    "com/supercorp/supercov/SupercovStrongJUnit4.java",
    "com/supercorp/supercov/SupercovStrongAnt.java",
    "com/supercorp/supercov/SupercovStrongListener.java",
    "com/supercorp/supercov/SupercovStrongTestNGListener.java",
    "com/supercorp/supercov/SupercovSwitch.kt",
  ]),
  ...runtimeFiles("dart", [
    "attach.dart",
    "engines.dart",
    "hybrid.dart",
    "mutants.dart",
    "record.dart",
    "record_none.dart",
    "runner.dart",
    "supercov.dart",
  ]),
  ...runtimeFiles("cpp", ["scv_hook.h", "scv_mut.h", "scv_rt.h", "scv_win.h"]),
  ...runtimeFiles("php", [
    "supercov_runtime.php",
    "supercov_phpunit.php",
    "supercov_phpunit9.php",
    "supercov_shared.php",
    "supercov_strong.php",
    "supercov_strong_phpunit.php",
    "supercov_strong_phpunit9.php",
    "supercov_suite.php",
  ]),
  ...runtimeFiles("ruby", [
    "supercov_cucumber.rb",
    "supercov_minitest.rb",
    "supercov_rspec.rb",
    "supercov_runtime.rb",
    "supercov_strong.rb",
    "supercov_kept.rb",
    "supercov_testunit.rb",
  ]),
];

function runtimeFiles(language, names) {
  return names.map(name => [
    `runtime/${language}/${name}`,
    `crates/supercov-engine/runtime-assets/${language}/${name}`,
  ]);
}
const check = process.argv.includes("--check");

for (const [source, destination] of mappings) {
  const expected = readFileSync(resolve(repository, source));
  const destinationPath = resolve(repository, destination);
  if (check) {
    assert.deepEqual(
      readFileSync(destinationPath),
      expected,
      `${destination} differs from ${source}; run npm run sync:rust-assets`,
    );
  } else {
    mkdirSync(dirname(destinationPath), { recursive: true });
    writeFileSync(destinationPath, expected);
  }
}

console.log(
  check
    ? `[rust-package-assets] ${mappings.length} packaged assets are exact`
    : `[rust-package-assets] synchronized ${mappings.length} packaged assets`,
);
