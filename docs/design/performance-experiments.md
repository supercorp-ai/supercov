# Performance experiments: what worked, what didn't, what's left

A running log of speed work on Supercov, kept so future work starts from what is already known. The rule for every entry: **no accuracy loss.**
- Coverage answers must be byte-identical on deterministic fixtures.
- Mutation verdicts must not flip (killed↔survived, survivor→timeout, dropped kills). Speed may only turn undecided mutants into decided ones.
- Every kept change was checked with an old-vs-new comparison.

Numbers are from GitHub Actions 4-CPU Linux runners unless stated. Runner-to-runner noise is large (up to ±40% on one project between runs with no code change), so later comparisons run old and new in turns on the same runner.

Detailed logs live next to each area:
- `docs/performance.md`: JavaScript coverage breakdown and tooling.
- `docs/design/jvm-mutation-performance.md`: JVM mutation experiment log.
- `docs/design/mutation-pipeline-speed.md`: language-independent mutation pipeline (branch `perf/mutation-pipeline-exact`).
- `docs/design/non-js-coverage-overhead-2026-11-28.md`: coverage overhead outside JavaScript (branch `docs/non-js-overhead-log`).
- `docs/design/strong-mutation.md`: the resident Vitest and AVA hosts.

## Coverage overhead

The goal is a measured run at most 1.1× the plain test run.

### JavaScript / TypeScript

Where the time goes:
- **Large generated Next.js app:** +18–22% wall time and +22–23% CPU.
- **Excalidraw's Vitest suite:** +25% instructions.
- **Where it's spent:** the overhead is spread over about a dozen parts, and switching any one off saves at most about 2 points. The two biggest are both needed for exact attribution:
  - **Phase activation:** each action waits about 4–6 ms for the page to learn its phase.
  - **Evidence volume:** 779 MB written by Excalidraw's workers. The cost is per recorded item, not per byte.
- **After the tests:** about 13 s on Excalidraw's critical path for reading, mapping, building views and publishing.

| Tried | Result | Kept? |
|---|---|---|
| Shared browser runtime instead of a 37 KB copy per module | Client JS 12.8 → 4.8 MB, e2e extra time −43% | Kept (earlier) |
| Source maps off, `--enable-source-maps`, removing the async hook, compile-cache changes | ≈0; removing the compile cache made it worse | Dropped |
| Minified browser runtime | 0 | Dropped |
| Phase activation per action / phase cookies off | −2.2 / −1.3 points, but needed for exact attribution | Not changed |
| Compact Vitest evidence encoding (#366) | 46% smaller, +2.4% instructions: cost is per item | Dropped |
| Not copying already-parsed evidence | −0.09 s of 13 s | Dropped (too small) |
| Cheaper container-SDK export scan (skip listing big arrays) | 4.5 → 4.6 s, slightly slower; the earlier "−1 point" was noise | Dropped |
| Activation sent as a raw CDP call, still awaited | 4.7 → 6.3 ms, slower | Dropped |
| Time-stamped phase boundaries (unawaited, retroactive credit) | ≈0 gain | Dropped (earlier) |
| First runs of ufo and commander beside each project's own coverage, unchanged suite (plain, native, Supercov) | ufo on Vitest with V8 1.19, 1.35, 1.64 s; commander on `node --test` 3.19, 4.03, 6.65 s: Supercov is behind on both | Measured |
| Preload built-ins with `require` instead of `import`, SHA-256 of short texts and random names without `node:crypto` | 2–3 ms less per process alone; commander's 177 processes 8.71 → 8.72 s, ufo 2.59 → 2.55 s | Dropped |
| Keep the project's file times in the copy, so ts-jest reuses its cache | commander on Jest 6.11 → 5.48 s unchanged, 6.26 → 5.63 s after an edit; every round faster | Shipped (#879) |
| Share parsed source maps between the test files of a Jest worker | commander on Jest 6.32 → 5.77 s unchanged, 6.37 → 5.75 s after an edit | Shipped (#881) |
| Load Supercov's reporters outside Vite's bundling of the Vitest config | ufo 1.568 → 1.548 s, 11 of 15 rounds faster; after an edit 1.60 → 1.57 s, 12 of 15 | Shipped (#882) |
| Jest and Mocha records as columns, as Vitest's are | Express 3.90 → 3.78 s, commander on Jest 6.30 → 6.18 s; every round faster, decoded records the same | Shipped (#884) |
| Who reads a measured file under Jest: raw frames before mapped ones, a prefix check before `path.relative` | commander on Jest 4.89 → 4.80 s unchanged, 4.88 → 4.75 s after an edit; 14 of 15 rounds faster in each | Shipped (#885) |
| Where commander on Jest spends the rest (profile) | About 70 child processes a run at 62 ms each where plain takes 25 ms, which its tests wait for; Jest's own coverage does not measure them | Open |
| #879, #881, #882 and #884 together, before and after, 9 rounds (plain, usual tool, before, after) | commander on Jest 3.66, 5.59, 7.66, 6.12 s; ufo 1.85, 2.11, 2.50, 2.46 s; commander on `node --test` 5.04, 6.44, 10.58, 10.53 s, no change: none of the four reaches what it spends | Measured |
| Express on Mocha beside nyc (plain, nyc, Supercov) | 2.09, 2.54, 3.03 s unchanged; 2.10, 2.71, 3.05 s after an edit: Supercov is behind. Closed connections of earlier runs slowed the plain suite to 1.8–4.5 s until the kernel dropped them (`tcp_max_tw_buckets=0`) | Measured (#883) |
| Preload without `fs.promises`, `perf_hooks` or `syncBuiltinESMExports` | ≈0 per process | Dropped |
| A measured ES module's source map in a file, not in its text (Node walks the text a character at a time to count its lines) | One process 4.5 → 2.3 ms in that step on a Mac; on Linux, 15 rounds: commander on `node --test` 6.85 → 6.82 s, commander on Jest 6.97 → 6.96 s, Express 2.50 → 2.52 s, ufo 1.60 → 1.61 s | Dropped |
| Where commander on `node --test` spends the rest (Linux profile, 8 rounds) | CPU 14.4 s plain, 17.8 s Node's own coverage, 31.0 s Supercov: 93 ms more in each of 177 processes. The largest single part is running the tests with their hits recorded and attributed; Node's crypto modules are 3.4 ms, the rest is spread in parts of 1 to 5 ms | Open: no one change closes it |
| Test processes load neither Node's cryptography (a SHA-256 of our own names tests) nor `perf_hooks` (`process.hrtime`), and a test file's path, kind and journal name are worked out once | 15 paired rounds on Linux: commander on `node --test` 7.48 → 7.30 s (median pair −224 ms, faster in 14), Express −39 ms (15), commander on Jest −35 ms (13), ufo −9 ms (8, noise) | Kept |
| The evidence journal kept open between tests, not opened and closed for each | Paired, 15 rounds: Express −36 ms (10/15), commander `node --test` +54 ms (6/15), ufo 0. Commander under Jest, which does not use that code, moved −35 ms, so this is noise | Dropped |
| What commander's `node --test` run costs, part by part: 177 processes, plain 4.0 s and 12.6 s of CPU, six machines | Added, wall and CPU: Node's own coverage 1.09 / 2.81 s, Supercov 3.37 / 11.97 s. Of that: hits recorded and written 0.47 / 1.79 s, inline source maps read as files load 0.45 / 1.90, the test adapter's `after` hook and call sites 0.26 / 0.92, Node's own options over empty files 0.09 / 0.32, the async hook 0.07 / 0.30. About 0.33 s is outside the tests | Measured |
| A small preload: what every process needs, and the rest in files that load when first needed | commander on `node --test` 7.28 → 6.64 s unchanged, 7.05 → 6.46 s after an edit (Node's own coverage 4.74 and 4.55), every one of 15 paired rounds faster; commander on Jest 6.83 → 6.39 s and 6.90 → 6.52 s (Jest's own coverage 6.60 and 6.84), every round; Express −22 and −32 ms (12 and 15 of 15), ufo −18 and −25 ms (10 and 12) | Kept |
| The same preload as one bundled file, as ES modules, or with a shortened runtime | Against separate CommonJS files (−0.74 s wall, −2.61 s of CPU): −0.78 / −2.74, −0.70 / −2.48 and −0.78 / −2.74 s | Separate files kept: the others gain nothing beyond noise |
| Hits logged as numbers, made into records when the run is read | 15 paired rounds: commander on `node --test` 5.74 → 5.26 s unchanged, 5.88 → 5.37 s after an edit (plain 3.39 and 3.46, Node's own coverage 4.38 and 4.45), every round faster; the run is read 44 ms sooner. Commander on Jest −0.13 s (13 of 15), −0.04 s after an edit (9 of 15). Express −12 ms (10 of 15), ufo −24 ms (9 of 15). In the runtime itself, over commander's test processes: 2.34 → 1.39 s of CPU | Kept |
| A test under `node --test`: two of its callers looked at first instead of ten, one hash instead of two, the calls that place a file's tests compiled together, its context's methods adapted once on their class, and no hook of Supercov's own (what a test recorded is written once Node moves on from it, with the result Node gives it) | commander's test command alone, 15 paired rounds on two machines: 7.32 → 7.09 s (−226 ± 13 ms, every round) and 7.53 → 7.37 s (−224 ± 53 ms, 12 of 15). Without the adapter it would be 6.49 and 6.88 s, plain 4.98 and 5.49 s | Kept |
| What V8 compiled of Supercov's own files, kept beside Node's compile cache once those files have run, functions included (Node's own entry is made before a file runs and holds none of them): one script for all the CommonJS parts and the runtime, one kept copy for each kind of process | commander's test command alone, 15 paired rounds on two machines: 4.61 → 4.38 s (−233 ± 23 ms) and 7.14 → 6.69 s (−454 ± 6 ms), plain 3.26 and 5.01 s; CPU −0.71 and −1.36 s. Its Jest suite −84 ± 16 ms, ufo −33 ± 6 ms, Express −9 ± 4 ms | Kept |
| After it: npm's own process only notes the commands it runs, a host's processes log to one file each kind instead of one each, and Vitest's and Jest's outcomes are written together | ufo −63 ± 7 and −50 ± 14 ms of 1.89 and 2.14 s (plain 1.60 and 1.80 s), Express −28 ± 7 ms, commander on Jest −23 ± 18 ms | Kept |
| After that: the adapters for Vitest, Jest, Mocha, AVA and tap take Supercov's files from the kept script, not through Node's loader | ufo −26 ± 7 and −48 ± 8 ms, CPU −0.11 and −0.13 s; Express and commander on Jest unchanged | Kept |
| After that: Supercov's Vitest configuration loaded by Node (`--configLoader native`) instead of bundled by Vite | ufo, which has no configuration of its own: −1 ± 8 and −7 ± 5 ms; Express and Jest load none | Dropped: no gain that shows |
| Where the first of Vitest's workers found Vitest's modules, some 270 imports, written down for the others to read | ufo 1.396 → 1.264 s unchanged, 1.41 → 1.28 s after an edit (plain 1.196 and 1.19, V8's own coverage 1.363 and 1.36), every one of 15 paired rounds faster | Kept |
| The same numbers for a test under Mocha, Vitest and Jest, whose adapters read what it reached from their own process: before, each point's and condition's name once a test, its events in runs | the tests alone, 11 paired rounds a machine, what Supercov adds: Express 0.485 → 0.367 s and 0.670 → 0.508 s (nyc 0.521 and 0.605), commander on Jest 0.844 → 0.771 s (Jest's own coverage 1.404), both in every round; ufo −21 ± 8 ms (9 of 11). What each test's record says is the same | Kept |
| Source maps held back: a file runs without its map, and Node or Supercov reads it when a stack is printed, an assertion fails or something asks for a map | commander on `node --test` 6.66 → 6.37 s unchanged, 6.71 → 6.42 s after an edit (plain 3.80, Node's own coverage 4.89), every one of 15 paired rounds faster. Commander on Jest, Express and ufo within ±0.05 s, as far apart as two runs of one build. A first version, in which Node found out a file's module type by the text with the map and ran the text without it, missed its compile cache for such files in every process: 10 ms of an Express run | Kept |
| A finished process of `node --test` leaves as soon as Supercov has written what it recorded, where nothing of the program's could tell (exit code 0, no addon, worker thread, open database or socket, no listener of the program's after Supercov's). With it: a test's id is worked out when the run is read, an imported file's code is read without the map after it, and a stack's places are read from the map line by line and kept | the tests alone, 13 paired rounds a machine: commander on `node --test` −277 ± 19 ms of 6.89 s and −96 ± 23 of 4.26 s, Express −56 ± 9 and −50 ± 4 ms of 2.74 and 2.46 s; commander on Jest and ufo unchanged | Kept |
| After it: less at the start of a short process. V8 looks up every global name, regular expression and property of a literal the long way for a function's first calls, and a read of `process.env` is a call into Node | commander on `node --test` −108 and −132 ms, commander on Jest −36 ms, ufo −18 ms, Express −9 and −19 ms | Kept |
| After that: a test process has no async hook of Supercov's until its program could be called back in the middle of a call of its own. Node calls a hook around every callback and promise, and commander's 109 files need none. Each of 19 ways to change context is compared with what Node's own storage says there (`tests/runtime/contexts.test.mjs`) | commander on `node --test` −25 and −33 ms, the rest within noise | Kept |
| After that: a probe that follows another of the same test and phase goes straight into the log, with that one's time. A phase that begins in the millisecond of a line run before it no longer takes that line, which is the order they ran in | commander on `node --test` −55, −59 and −42 ms on three machines, the rest within noise | Kept |
| After that: the runtime's functions on one object made without a prototype, and the globals its files read handed to them once | commander on `node --test` −55, −15 and +14 ms, commander on Jest −87 ms, Express −12 ms | Kept |
| After that: Mocha's records written as `node:test`'s are, a setup named only where it ran something, and an event of a request told directly where its context is running already | Express −63, −58 and −73 ms on three machines of 3.08, 2.97 and 2.55 s (plain 2.67, 2.58 and 2.22, nyc 3.35, 3.24 and 2.79) | Kept |
| After that: the evidence journal kept open between tests, once more | Express 0, −21 and −2 ms, commander +15 and +14 ms | Dropped: and a program that closes a descriptor twice would have the next test's record written into a file of its own |
| After that: what a test reached written as short text while it runs, a few bytes a probe, not as a list of numbers made into JSON when it ends | 15 paired rounds on Linux after an edit: Express 2.59 → 2.55 s (plain 2.19, nyc 2.89), markdown-it 0.661 → 0.641 s (plain 0.44, c8 0.61), commander level on `node --test` and on Jest; decoded records the same | Kept |
| Tried beside them: a test's id hashed in WebAssembly; all of a measured file's functions compiled in Node's cache, not those that ran; Supercov's own code minified, or kept without V8's marks of what was hot; a probe's store followed at each probe; probes called without the proxy that keeps them out of the project's functions | commander on `node --test` 0.79 to 1.19 s slower with WebAssembly, no gain that shows with the others | Dropped |
| After that: a test's first probe of each module goes straight into the log as well, and a test's record reads nothing of the process's environment | 25 paired rounds on Linux after an edit: markdown-it −10 ms (18/25), Express −26 (14/25, noisy), ufo −7, commander +3; the answers the same | Kept |
| A file ts-node compiles is checked as its author wrote it and printed as the copy has it, both from one program, and what a `package.json` says is read once for all of a process's programs. From TypeScript 5.6 on, every file of a package asks for it, and ts-node makes a new program for each test file: NestJS's suite, plain, spends 23 of its 52 s of processor time parsing the same `package.json` files | NestJS with TypeScript 5.7.2 29.2 → 15.5 s (plain 25.9, nyc 26.7); with 5.9.3, which parses them faster, 16.8 → 14.7 s | Kept |
| ts-jest the same way, where each file was compiled a second time to report its type errors | `jest --no-cache`: class-validator 9.78 → 8.12 s (plain 5.74, `--coverage` 9.29); @nestjs/swagger 23.5 → 19.4 s (17.9, 18.9) | Kept |
| Beside them: the `node_modules/@types` around the copy hidden from TypeScript | 1 to 4% of NestJS's suite | Dropped: too small for the risk of a package found nowhere |
| A second program, or a second language service, for the copies; output without types (`transpileModule`) | The first two cost what they save. The third prints other code: an import used only as a type stays, and a `const enum` is not inlined | Dropped |
| TypeScript 7's `tsc` is a native program with nothing in it to hook. It checks the files as their author wrote them, in a view of the copy made of links, and a second compile beside it prints the copy's code | The check of measured files, which nothing did before, costs what it costs: Kysely's `npm test`, which builds, checks its tests and runs them, 5.88 → 6.69 s (plain 5.61, c8 6.98). h3 `--noEmit`, where nothing is printed, 0.68 → 0.40 s (plain 0.30) | Kept: a type error ends the command as it does without Supercov |
| After it: the second compile looks up nothing a file imports, where TypeScript prints each file by itself (`verbatimModuleSyntax`, or `isolatedModules` without JSX) | 139 configurations of 20 repositories print the same 15,006 files of code. TanStack Query's take 2.2 s for 6.6, Drizzle's 3.4 for 5.8. Effect's build of 1,505 files 67.3 → 59.5 s (plain 47.7) | Kept |
| The same for every project | Prints other code: an import used only as a type stays. With `isolatedModules` and JSX, `import React` stays where nothing uses it, in 7 of 3,530 files of TanStack Query and Redux Toolkit | Dropped |
| For the check: the author's text put into the copy while it runs, or the check in the project itself. For the code: a second build, `-b --force --noCheck` | A process running beside the check would read text that measures nothing; output and notes would land in the project; the build's notes would say that nothing is checked | Dropped |
| A command that failed names its failed tests from the results the run has just read, where it built the run's whole index to look them up | How long the failing run took to end after its tests: Effect 6.0 to 6.2 s, XState 3.5 to 5.3 s, React Router 3.0 to 3.3 s, the AI SDK 2.5 to 3.6 s. A run that passes takes 5 to 45 ms there, and now one that fails does too. The index is built by the first question | Kept |
| The links to installed packages are kept from the last run's copy and corrected, and made while the source is read | 1,500 packages on Linux, after an edit / with nothing changed: a project alone −28.9 / −30.8 ms; pnpm where no package uses the project, level; a hoisted repository +0.9 to +9.5 / +6 to +7 ms; pnpm where some do, +12 / +9 ms, as those packages are now copied | Kept: the added time is what finding and copying the packages that load the project costs, without which they ran the checkout's code |
| Starting the command's process while the copy is made: a Node program waits in a first preload and is told when the copy is ready | After an edit, 15 paired rounds on Linux: markdown-it −12 ms, Express −12, class-validator −11, Commander −16 (`node --test`) and −15 (Jest), ufo −50 (wide spread); faster in 68 of 90 pairs. Most of Node's start still falls after the copy is ready, which takes 20–30 ms | Yes, where the command is a Node program that reads nothing of the project before its preloads |
| The same for Python and Ruby, which run in the project itself: the process loads Supercov's runtime while the project is read, and waits before its plan | After an edit, 15 paired rounds on Linux: Jinja −27 ms, Rich −25, Click −15, faster in 37 of 45 pairs. i18n +2, Money −4, Liquid −7, faster in 24 of 45: chance | Python only, where the command starts Python itself |

**Not tried, on purpose: send-but-don't-wait activation.** For element actions, this would wait only until the activation is sent on the page's CDP session, relying on Chrome to process that session in order. It saves about 2 ms per element action, about 3% of e2e test time. It depends on Playwright internals that change between versions, and a wrong ordering assumption would misattribute work. Revisit only if Playwright exposes a supported hook.

### Rust

| Tried | Result | Kept? |
|---|---|---|
| Batch a file's doctests into one rustdoc (#388) | bytes (168 doctests) 4.53× → 3.11×; semver (4 doctests) slightly slower | Kept |
| Split a large file's doctests into parts across cores | bytes unchanged (10.4–10.6 s) | Dropped |
| Dropping probes inside straight-line code | Would credit statements a panic skipped | Not done (inexact) |
| After an edit, number the edited file's probes in the place it had, keep the times of unchanged files, and tell a crate built before the edit by its stamp: only the edited crate is built again | ripgrep after an edit 13.92 → 8.62 s (`cargo llvm-cov` 11.38, plain 6.01) | Kept |
| Caches (transforms, the compiled recorder, the build's description) written without waiting for the disk; each is checked when read | semver after an edit, with the row above and below, 0.93 → 0.64 s (`cargo llvm-cov` 0.66) | Kept |
| The code only `SUPERCOV_MUTANTS=1` uses left out of ordinary runs | a rebuild of semver 492 → 459 ms, bytes 1,215 → 1,099 ms | Kept |
| The embedded copy of the recorder left out where the compiled one is used | nothing (459 → 456 ms, 1,099 → 1,131 ms) | Dropped |
| A condition handed to its probe as `!!(…)`, not through a generic function | bytes: rebuild 1,190 → 1,124 ms, its hottest test 1,424 → 1,345 ms | Kept |
| Probes calling the recorder with no wrapper between; a hit's "seen" byte read inline | hottest test 1,425 and 1,379 ms against 1,345, and rebuilds slower | Dropped |
| What each kind of probe costs bytes' hottest test (one removed at a time; plain 677 ms, measured 1,089) | statements 170 ms, function entries 119, conditions 57, assertions 53; with none it runs as fast as plain | Measured |
| Room for an edit in a file's place from the first numbering on (#872) | after an edit that adds an `if`: bytes 2,761 → 2,411 ms (`cargo llvm-cov` 2,338), ripgrep 11,075 → 7,107 (8,866), semver and serde-json unchanged | Kept |
| One call for probes with nothing run between them: an assertion and the next statement, a condition of plain names and the statement each outcome goes to, a statement and the first in the block it opens | after an edit: bytes 3,483 → 3,336 ms on a slower machine (`cargo llvm-cov` 2,711), semver and serde-json unchanged; reports identical | Kept |
| The hottest test on its own, one test at a time (plain, `cargo llvm-cov`, Supercov) | Intel Xeon 6975P-C: 0.77, 1.38, 1.18 s. How far each tool is from plain depends on the processor: compare them only on one machine | Measured |
| A probe's "seen" check written as inline assembly | the test about 220 ms faster on x86, and more than that lost compiling it | Dropped |
| Probes the compiler knows cannot unwind (`extern "C"`) | after an edit, eight machines: bytes unchanged or up to 4% slower; semver, serde-json and ripgrep unchanged | Dropped |
| A probe's "seen" byte compared in place, as a plain read of a static, with the call made only the first time | after an edit: bytes 1-12% slower on eight machines, ripgrep, semver and serde-json 4-8% slower: more to compile, and the test no faster | Dropped |
| Probes called directly, not through the linker's table | bytes' hottest test 0-6% faster, nothing on the EPYC 7763; needs an unstable compiler flag | Dropped |
| Which processors bytes is behind on (plain, `cargo llvm-cov`, Supercov; hottest test) | EPYC 9V45 0.78, 1.39, 1.14 s; Xeon 6975P-C 0.82, 1.42, 1.22; EPYC 9V74 1.02, 1.11, 1.42; EPYC 7763 1.36, 1.42, 1.90. Supercov adds 40-50% on all; `cargo llvm-cov` 5-9% on the last two | Measured |
| Tests built with the debug information a backtrace reads (`debug = 1`), where nobody says how much | after an edit, without incremental compilation: serde-json 3,913 → 3,334 ms (`cargo llvm-cov` 4,914), indexmap 2,245 → 1,928 (2,016), bytes 2,824 → 2,575 (2,070), url 1,454 → 1,367 (969), semver 840 → 807 (796); with it: serde-json 1,608 → 1,462 (5,558), indexmap 1,096 → 1,052 (2,471), url 952 → 929 (1,269), semver 627 → 633 (1,005), bytes 2,208 → 2,319 (2,548), or 2,354 → 2,309 where the edit shifts lines; indexmap unchanged 503 → 459 | Kept |
| Line tables alone (`debug = "line-tables-only"`) | no faster than `debug = 1`, and a backtrace names functions without their paths: `inner`, not `traces::inner` | Dropped |
| Incremental compilation in the comparison with `cargo llvm-cov` | the toolchain action of the workflow turned it off, as nobody has it who edits and tests again. With it on, Supercov is ahead of `cargo llvm-cov` after an edit on url, indexmap, semver, serde-json and bytes; the comparison now has it on | Measured |

**Remaining on bytes:**
- About 30% is one test running instrumented code in a hot loop. Probes are about a fifth of its time. To profile a test binary outside a run, set `SUPERCOV_RUST_EVIDENCE_DIR`: without it every probe tries to open its record again, and the test looks three times slower than plain.
- About 25% is compiling doctests and about 15% is linking them; plain `cargo test` does that work too.
- Probes are already a few loads and compares.

### Go

| Tried | Result | Kept? |
|---|---|---|
| Give `go test` the last run's linked binaries and vet results where every input is the same (`go_tools.rs`) | nothing changed: cobra 197 → 118 ms (plain 124, `-cover` 130), gin 486 → 328 ms (387, 405); evidence identical | Kept |
| The same after an edit, for the packages it did not touch | gin 1.12 → 1.33–1.43 s: tests ready early wait for their turn to print and hold the places `go test` builds in | Only where test packages are at most half the processors (cobra's `doc` 239 → 223 ms) |
| Go: test files instrumented beside the sources, from one listing of the copy | preparing cobra 29.2 → 20.6 ms, gin 37.7 → 30.5 ms; cobra run 130 → 112 ms (`-cover` 146), gin 345 → 334 ms (478); evidence identical | Kept |
| Go: probes store into a global array of a constant size, not a slice (no bounds check to compile) | after an edit, against `-cover` in the same job: cobra 1.37 → 1.25×, gin 1.26 → 1.16×; unchanged cobra 1.05 → 0.98× | Kept |
| Go: an `if` with one condition stored by its arms instead of through an inlined call | 15 rounds on one machine: cobra after an edit 1.423 → 1.409 s, gin 2.234 → 2.239; unchanged runs the same | Dropped |
| Go: what the probes cost the compiler, one part removed at a time (13 builds each on Actions) | cobra 220 ms, plain 163: branch and condition calls 23, stores 14, line marks 4; gin 301, plain 234: 36, 10, 7. Perfect probes would save about 40 ms a build of a 300 ms gap after an edit | Measured |
| Go: tools started through Supercov only where nothing changed; no debug information compiled | `go test` after an edit, 15 rounds on one machine: cobra 1.653 → 1.539 s without the wrapper → 1.478 s without debug information (`-coverprofile` 1.425), gin 2.540 → 2.363 → 2.264 (2.343). The first repeat after an edit links again (cobra 0.42 → 0.55 s), later ones do not | Kept |
| tree-sitter allocating with mimalloc, the old copy deleted beside the tests, unchanged files' declarations kept (#869) | after an edit that adds an `if`: cobra 1,960 → 1,919 ms, gin 3,104 → 3,040 | Kept |
| A Go file keeps its probe numbers and instrumented code between runs (#870) | the same edit: gin 3,040 → 2,830 ms (native 2,832), cobra 1,919 → 1,918 (native 1,753) | Kept |
| Instrumenting Go sources beside the copy instead of after it | cobra 1,290 → 1,291 ms, gin 1,921 → 1,915 | Dropped |
| What Go's compiler pays for the probes: cobra's package, then with its tests | plain 178 and 613 ms, measured 230 and 699, `go build -cover` 249 and 702; without condition wrappers 204 and 663, without `/*line*/` 223 and 688 | Measured |
| The project's copy swapped in without syncing its directories | cobra on Actions, 40 rounds: with another process writing to the disk 1.243 → 1.060 s (`go test -cover` 0.847); on a quiet disk the same. With no sync at all, saving the run included, 0.854 s | Kept; saving the run still syncs |
| Go: test files' instrumented code kept between runs, as source files' was (#877) | preparing the copy, two machines each, after an edit and with nothing changed: gin 45-56 → 20-26 ms and 44-53 → 21-25, cobra 30-36 → 21-26 and 28-32 → 12-13; a whole unchanged gin run 5% faster | Kept |
| Go: unchanged source files read back beside the edited one being instrumented | with the row above, 1-2 ms on cobra after an edit, gin the same | Dropped |
| Go: the edited file instrumented on a thread while the copy is made | In the same rounds: cobra 0 ms, urfave/cli +15, zap −42 (faster in 22 of 45 pairs): chance | Dropped |
| Fixed evidence path, so Go's build cache reuses test packages (#362) | gin 3.5× → 1.84×, cobra 3.5× → 2.25×; test command 2.27 → 1.07 s | Kept |
| Go's compiler told to grow its heap to 256 or 512 MB before collecting (`-d=gcstart`) | whole runs after an edit, two machines each: cobra 0.4-1.6% and 2.3% faster, gin 1.3% and 0.3-1.4%; up to 512 MB for each package compiling at once, and Go 1.23 has no such setting | Dropped |
| `go vet` on the instrumented copy | off, it saves cobra 63 ms, and `go test -cover` 46: most of it is not Supercov's | Measured |
| The same work: `go test -coverpkg=./...` | cobra after an edit, four machines, default `-coverprofile`, `-coverpkg=./...`, Supercov: 1.40, 1.51, 1.55 s; 1.56, 1.69, 1.72; 1.10, 1.20, 1.20; 1.38, 1.50, 1.50 | Measured |
| The compile of a package with its tests started beside the one without, which Go does one after the other; other tools passed on by a two-line shell script | Prototype on 4 cores, an edit in the middle of the imports: urfave/cli −97 ms, cobra +42, zap +123, testify level: both compiles want every core. The script itself costs 5–18 ms a run | Dropped |

**Left:** on cobra, what Go's default leaves out. Its `doc` tests run code of the main package; `-coverprofile` compiles that package plain for them (145 ms) and does not record those lines. Supercov records them, so it compiles it measured (191 ms), and Go builds nothing of the main test binary until that is done. Beside that, about 0.1 s per run of Supercov's own work.

### Ruby

| Tried | Result | Kept? |
|---|---|---|
| Load the files an earlier run compiled (`supercov_kept.rb`), gems and tests too | liquid 477 → 421 ms (SimpleCov 465, plain 295), evidence byte-identical; the run that keeps them takes about 100 ms more, so a checkout's first run does not | Kept |
| The same, written out by the measured process | Ruby 3.4+ refuses to write out what it compiles with Coverage on, and the program's `Warning.warn` had to be watched | Dropped for a program of its own after the tests |
| Decisions recorded once per test, no allocation per condition (#367) | rack 2.25× → 1.98× | Kept |
| Batch decision records | A test whose process ended mid-test lost its decisions | Dropped (inexact) |
| A probe reads its slot of an array (`P0[3] \|\| (P0[3] = $hits << 3; true)`) where it stored into a Hash each time; one binary record a phase, its numbers packed by Ruby in C; an open evaluation as one integer | The test process of i18n above a plain one: 2,625 → 1,626 million instructions, its evidence 4.4 → 2.5 MB. On Linux after an edit, 15 paired rounds: i18n 1.28 → 1.12 s, liquid 0.94 → 0.91, money 0.43 → 0.42. Every answer and every record of the evidence the same | Kept |
| The same through a method (projects that start a Ractor), finding the block and the slot of a number there | csv 0.83 → 0.93 s: test-unit loads power_assert, which redefines `>>`, `&` and `[]`, so each of the four operators cost a call | One Hash read instead: 10% fewer instructions than before |
| A file's numbers start at a multiple of 16,384, by its length in steps of 1 KB | One edit had moved the numbers of every file after it, so 44 of i18n's 46 kept files were compiled again | Kept |
| The recorder itself loaded as Ruby compiled it | 2.5 ms of a process | Not done |
| What the suite records read and understood while it runs, on a thread of its own, whichever of the command's processes runs the tests | i18n's step after the tests 47 → 31 ms on a Mac; together with the hits below, 941 → 911 ms for the whole run on Linux, faster in 14 of 15 paired rounds; answers identical | Kept |
| A phase named once, by what was observed of it; the manifest indexed only for a run with a limitation; ids' digits written without the formatter | The same step 31 → 27 ms | Kept |

### Python

| Tried | Result | Kept? |
|---|---|---|
| Name and order probe slots once per run (#389) | jinja evidence 1.76 → 1.69 s | Kept (small) |
| `sys.monitoring` with disable-after-first-hit; caching the probe array in a local | Can attribute lines to the wrong test | Not done (inexact) |

Python's remaining cost on jinja is mostly the post-test analysis every language shares; see "After the tests" below.

### Java / Kotlin

| Tried | Result | Kept? |
|---|---|---|
| Keep build output between runs, so Maven or Gradle compiles only what changed (#368) | commons-cli 1.48× → 1.14× | Kept |
| Gradle: the copy's test tasks are never up to date, in place of `--rerun-tasks`, which ran every task of the build again, all compilation included | kotlinpoet, 5 paired rounds: 30.3 → 19.2 s on an unchanged project (plain 18.0, JaCoCo 21.5), 30.3 → 20.0 s after an edit (18.7, 22.2) | Kept |

### After the tests (all languages)

On small suites (jinja, cobra, rack) this fixed cost is what keeps Go, Python and Ruby above 1.1×. Building the coverage views (`create_coverage_view_with_model`) is the largest piece, about 23% of Supercov's CPU on jinja.

| Tried | Result | Kept? |
|---|---|---|
| Reports and gates read a run view kept beside the run (#359) | istanbul export 11.2 s / 10.3 GB → 0.45 s / 0.24 GB; HTML 11.1 → 0.31 s | Kept |
| Unfiltered diff skips per-line test lists; lock-free index reads (#360) | diff 10.0 → 2.1 s | Kept |
| Index stores a passed test's records once (#372) | index 941 → 554 MB, store 1.12 → 0.74 GB | Kept |
| Merge reads shard archives in parallel, once each (#358) | 16-shard merge 7.8 → 5.2 s | Kept |
| Build the merged run's index during the merge | −6 s, but peak memory 8.3 → 11.5 GB | Dropped |
| Decision slots by position instead of id strings | Excalidraw index build −4%; evidence step jinja 2.06–2.11 → 1.97–1.99 s, rack 0.72 → 0.70 s, cobra unchanged; answers identical (jinja within its own run-to-run noise) | Kept |
| A run's hits kept as places in one shared list until they are written, not as a copy of each id | i18n: Supercov's own instructions −15%, peak memory 166 → 122 MB, the step after the tests 52 → 47 ms; urfave/cli −7 ms, cobra and semver level; answers identical. An id that holds a quote or a backslash is still written by name: its place would put it into the evidence unescaped | Kept |
| Go, Python, Ruby, Java, Rust: ask git when a run starts, take its answer as the tests start | cobra after an edit: setup 17 → 4 ms (macOS); the git state recorded is the same | Kept |
| A test's hits and decisions written straight into a sized buffer, not value by value through the JSON writer | i18n 2,085 → 1,743 million instructions, jinja 6,880 → 6,319; the same bytes | Kept |
| Python: a transport's records checked and parsed side by side; ids marked in a bitmap, not sorted | jinja's evidence step 98 → 74 ms (macOS; on Linux the whole run 2,484 → 2,440 ms, faster in 15 of 15); all 14 views and the evidence equal | Kept |
| Go and the languages on its evidence format: a test's probes made into a map at once, claimed probes counted in an array | cobra's evidence step 13.5 → 9 ms (macOS) | Kept |
| A test's hits and decisions in the archive as runs of small numbers; each Ruby test's result built beside the others; a run checked while its archive's entries are made; the process ends without mimalloc's collection; rustc asked about its target once and the answer kept for the next run | After an edit, 15 paired rounds on Linux against the build before: Ruby i18n −15 ms, semver −64, indexmap −67, Jinja −106 on a noisy machine, markdown-it −1. i18n's archive went from 2.11 to 1.08 MB; every entry reads back the same | Kept |
| Unfiltered diff through a reader of its own that also skips decisions' vectors and tests | diff 10.0 → 0.32 s | Dropped: a second set of readers to keep exact and covered; the shared readers give 2.1 s |
| Merged run's index built after the archive is written, entries dropped as parsed | merge + first query 35.8 → 25.6 s, peak 8.2 → 11.0 GB | Dropped: memory |
| Merge writes its parts side by side on threads | part of the 7.8 → 5.2 s | Dropped: a part that cannot be kept must fail the merge, and test faults are per thread; parts are written one after another |
| All-tests and passing-tests views built side by side when an index is rebuilt | not tried | Dropped: the rebuild holds one view at a time on purpose (+1 view of memory) |
| A run's index holds one view: the passed and the failed results' are built when a question asks for them; lists of the same ids stored once; ids put in order by where they stand, not sorted; what a view relates built side by side | The first question after a run, 15 paired rounds on Linux: jsoup 1,382 → 588 ms, jinja 1,458 → 707, Hono 994 → 551, gson 603 → 283, click 625 → 326, commander on `node --test` 561 → 312, markdown-it 474 → 376, Express 192 → 159, urfave/cli 159 → 124, gin 151 → 91, semver 63 → 56. The index is 7–40% smaller. 45 questions of 11 runs in each view: no answer differs | Kept |

| Records of a JavaScript run checked as they are read, not built into values first; the archive packed in pieces on several threads and hashed as it is written; the run stored on several threads at once, and its copy cleared beside that (#913) | With the next row, 15 paired rounds: ufo 1.78 → 1.70 s unchanged and 1.75 → 1.64 s after an edit, Express 3.00 → 2.88 and 3.01 → 2.88 s, commander on `node --test` 5.78 → 5.62 and 5.78 → 5.59 s, on Jest 4.76 → 4.66 and 4.86 → 4.66 s; faster in 13 to 15 rounds of each. Every language's run is archived and stored this way | Kept |
| Before the tests of a JavaScript run: one read of the project's files for its digests, its copy, its instrumented sources and its manifest, and the copy made, linked and filled on several threads (#913) | See above. Outside the command, time on Linux went 78 → 54 ms on Express, 43 → 23 ms on ufo (two machines each) | Kept |
| Docker's address read from its own files, not asked of `docker` | A first run on a fresh checkout waited 35–890 ms for the command to start | Kept (#913) |
| Taking over the copy of the run before, or its `node_modules`; a hard link to each of the project's files; one link for the whole of `node_modules` | A test can write into them, so the next run or the project itself would change | Not done |

**Next:** the remaining view building.

## Mutation testing

### Language-independent pipeline

| Tried | Result | Kept? |
|---|---|---|
| Shard by mutant-id hash (#348) | Merged totals equal the shards' sum; fixes dropped and duplicated mutants | Kept (correctness) |
| Go type-check helper cached per toolchain (#356) | Fixes reuse after a Go upgrade | Kept (correctness) |
| Go helper built without `-trimpath` (#380) | Helper build after the project's `go test` 5.6–6.0 s → 1.6–1.9 s | Kept |
| Python: likely killers first (kill history) | 0.7% fewer test runs; 10 killed → timeout | Dropped: order decides killed vs timeout when a mutant both fails one test and hangs another |
| Python: one fork per test | Changes what each test runs after | Dropped |
| Higher-order batching (several mutants per run) | Exact only if no other batch mutant was evaluated; such batches save nothing | Dropped |
| Shard by measured cost | Busiest shard does 13–90% (4 shards) to 32–206% (8 shards) more than an even split. Exact only if every job plans from one measured run | Not built: needs a shared plan, which isn't automatic |
| Go timeouts: parallel second attempts, or a lower hit limit | Timeouts are most of Go test time (uuid 18.4 of 20.1 s), but either changes what counts as a timeout | Not done (inexact) |
| Go mutants longest-first across workers | Exact but small | Not done |
| Trivial compiler equivalence beyond JS | A Go compile per mutant costs about as much as a test run; Python AST equality catches little | Not done (low value) |

### JavaScript

| Tried | Result | Kept? |
|---|---|---|
| Resident Vitest host for Browser Mode (#352) | mini-throttle strong pass 121 → 70 s, 0 of 77 verdicts changed | Kept |
| Resident AVA host (#376) | dot-prop 185 → 116 s, all verdicts matched | Kept |
| Order a mutant's test files by kill history per (test file, source file) | Upper bound: ufo copies before the kill 728 → 154 | In progress (`perf/js-strong-kill-order`) |
| Rerun a timed-out Jest or Mocha job as a command | Could move the timeout boundary | Removed; only the new hosts do this |
| A Vitest worker finds Vitest's modules where the first one did (#894) | Six rounds each on one machine: ufo 103 → 81 s, cookie-es 50.7 → 38.6 s, pathe (with `_glob.ts`) 142 → 126 s, defu 9.1 → 7.3 s. No verdict changed | Kept |
| A constant's mutants run the tests that use it, and a test that never reached a mutant's own statement is no candidate (#893) | ufo 99.6 → 88.3 s, cookie-es 42.4 → 40.1 s, pathe even. No verdict changed | Kept |
| The same, with a test that ran only the mutant's function left out of its file's copy too | cookie-es ran half the tests and took as long: 137 second copies to confirm kills, not 86 | Dropped |
| Node's compile cache for workers started ahead, on top of both | cookie-es 30.77 → 30.79 s, pathe 162.6 → 162.2 s, ufo 68.9 → 69.2 s | Dropped |
| V8 heap flags, single-threaded GC and `--max-lazy` for a worker's start | Nothing measurable (locally) | Dropped |
| Confirm kills by a mutant's whole list of tests, so that mutants share them | ufo 158 → 124 second copies, but more of them on cookie-es and scule (counted, not timed) | Not done |
| A file's cheap earlier tests in each copy, so that kills need no confirmation | Loses kills StrykerJS counts (`strong-mutation.md`, Baselines) | Not done |

**Next:** the Playwright e2e strong pass, which is the most expensive per mutant. The Rallly benchmark splits time into attempts, baselines, controls, gaps and new workers.

### Rust

| Tried | Result | Kept? |
|---|---|---|
| Build each Worker once per pass and switch the mutant on in the served Worker (#351) | Removes a wasm rebuild per test launch, the cause of about one mutant per minute | Kept |
| Keep file times when a rebuild rewrites a file to the same bytes | rand: 6 switched builds 17.0 → 13.8 s, 1188/1188 verdicts identical | Kept |
| Run the likeliest killing test first | Changes `killedBy`; can turn a timeout into a kill | Dropped |
| Shared target dir for mutants built on their own | — | Pending measurement |

Native Rust mutants are already cheap: 0.4–1.4 s each once testing starts.

### Java / Kotlin

| Tried | Result | Kept? |
|---|---|---|
| Profile, and baselines shared across JVMs and rounds (#365) | commons-cli 5,712 → 2,744 baseline runs; strong pass 144 → 88 s | Kept |
| Retry rounds started from the test JVM (#387) | kotlinpoet: five retry builds (242 s) gone | Kept |
| Tests that killed the same file's mutants first | 12–14% fewer test runs | Dropped: the first timeout ends a mutant as the first kill does, so the order decides killed vs timeout |
| C1-only JIT in mutant JVMs, the generous round on the build's JIT (#404) | Strong pass 194 → 109 s (commons-cli); kotlinpoet even (JIT 2,485 → 151 s, tests slower by as much). C1 in the generous round turned two heap-filling mutants from killed to timeout; with the build's JIT there, no verdict changed beyond one that already flips between runs before C1 | Kept |
| Skip re-verifying classes, outside the generous round (#409) | First test per mutant about 17% cheaper | Kept |
| Predict the compiler's refused switches, to skip the rebuild (15–25 s on 7 of 12 kotlinpoet shards) | The refusals (`+=` on a `val` whose `+=` is `plusAssign`; `+` made `-` on a String) need types the switcher does not have; a wrong guess makes a viable mutant `unviable`, and a switch form that compiles turns `unviable` into a verdict | Not done (no exact prediction) |
| Kotlin reach probes for expression bodies | 35% fewer tests per mutant; changed mutants are ones PIT reports NO_COVERAGE | Deferred (#407, branch `perf/jvm-kotlin-reach`) |
| Run later tests in batches | Changed a verdict (`DefaultParser.java:711` survived → killed) and ran more tests | Dropped |
| Swap mutated classes in a long-lived JVM, as PIT does | Shares statics and caches between mutants, which is where PIT's wrong verdicts come from | Not done (inexact) |
| Record JVM test durations in the measured run | Can only raise limits; tighter limits would need dropping the baseline | Not done |

| One Maven or Gradle build for the measured run and the strong pass | About 31–36 s of each kotlinpoet shard, a fifth of the whole | Not done: a copy holding probes and switches is measured as other code than the project's (`strong-mutation.md`, **Not yet**) |

**Next:** Kotlin reach probes (#407), then the baselines (1,448 s on kotlinpoet, where each shard baselines the whole suite). Supercov still trails PIT end to end (run 46175719861): commons-cli 136 s vs 106 s, kotlinpoet 2,980 s vs 1,387 s.

## CI and the merge queue

GitHub-hosted runners, about 43 jobs at once for the account; no added runner spend.

| Tried | Result | Kept? |
|---|---|---|
| Self Coverage builds the measured workspace once; slices reuse it (#355) | Slice jobs 9–25 → 8–14 min; one 8 min build instead of one per slice | Kept |
| A workflow file runs in full only the workflows that use it (#355) | A fix to one benchmark workflow no longer measures Self Coverage for an hour | Kept |
| Ten-minute Self Coverage slices for pull requests (`SLICE_SECONDS` 900 → 600) (#355) | Shorter partial slices; full runs unchanged at ten slices | Kept |
| Merge queue instead of "branch up to date" (#374) | Two green #355 runs were refused because main moved during them (~40 min each); the queue tests on the newest main | Kept |
| A fast-tier failure no longer cancels the slow tier (#384) | A flaky fast-tier job had thrown away a 40 min slow-tier run | Kept |
| Slow tier only in the queue; a pull request's `Slow tier` passes as "runs in the merge queue" (#386) | Half the slow-tier runs; no `ready` label | Kept |
| Main's full Self Coverage (the map) every three hours, not on every merge (#400) | 127 job-minutes per merge before; about 105 saved per merge at two merges an hour | Kept |
| Cancel the queue's superseded runs (queue-sweep.yml) | Twelve superseded runs held about 110 jobs at once before | Kept |
| More concurrent queue groups (`max_entries_to_build` above 3) | Runners saturated (43 running, 121 waiting): more groups only add waiting jobs | Not done |

## Ideas not yet tried

- JS: a supported Playwright hook for unawaited phase activation, if one appears.
- JS coverage: an exact per-item reduction of evidence.
- After the tests: more view-building cuts.
- Mutation: a shared, automatic plan for cost-based sharding.
- Go: copying and re-instrumenting the workspace (about 0.3 s per run).
