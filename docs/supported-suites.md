# Supported languages and test suites

Supercov supports JavaScript, TypeScript, Rust, Python, Ruby, Go, Java, Kotlin, PHP, C#, Dart, C, C++, and Swift today. Start with
the same test command the repository already uses; Supercov detects supported
runners inside that command.

```sh
npx supercov -- npm test
npx supercov -- npx playwright test
npx supercov -- cargo test
npx supercov -- pytest
npx supercov -- rspec
npx supercov -- go test ./...
npx supercov -- mvn test
npx supercov -- vendor/bin/phpunit
npx supercov -- dotnet test
npx supercov -- flutter test
npx supercov -- ctest --test-dir build
npx supercov -- swift test
```

## Language support

| Language | Status | Start with | Mutation testing |
| --- | --- | --- | --- |
| JavaScript | Available | `npx supercov -- npm test` | StrykerJS 10.1.1's mutants |
| TypeScript | Available | `npx supercov -- npm test` | StrykerJS 10.1.1's mutants |
| Rust | Available | `npx supercov -- cargo test` | cargo-mutants 27.1.0's mutants |
| Python | Available | `npx supercov -- pytest` | mutmut 3.8.1's mutants (Linux and macOS) |
| Ruby | Available | `npx supercov -- rspec` | mutant 0.17.1's mutants |
| Go | Available | `npx supercov -- go test ./...` | Gremlins 0.6.0's mutants |
| Java | Available | `npx supercov -- mvn test` | PIT 1.17.1's mutants |
| Kotlin | Available | `npx supercov -- ./gradlew test` | PIT 1.17.1's mutants |
| PHP | Available | `npx supercov -- vendor/bin/phpunit` | Infection 0.35.16's mutants |
| C# | Available | `npx supercov -- dotnet test` | Stryker.NET 5.2.0's mutants |
| Dart and Flutter | Available | `npx supercov -- flutter test` | The mutants of `package:mutant` 0.1.0's rules |
| C and C++ | Available | `npx supercov -- ctest --test-dir build` | Mull 0.40.0's mutants and more |
| Swift | Available | `npx supercov -- swift test` | Muter 17's mutants |
| Zig | Coming soon | — | — |

The npm-distributed CLI requires Node.js 22 or newer for every language.

## Mutation testing

`npx supercov mutants -- <test command>` lists the mutants the language's
established tool would make of every source the run measured, says from the
run which ones no test reaches or infects, and runs the rest against the tests
that reach them. JavaScript, TypeScript, Rust, Java, Kotlin, Python, Go, Ruby,
PHP, C#, Dart, Swift, C and C++ are fully supported (the strong pass of Python,
Ruby and Swift on Linux and macOS), each validated against its tool on public
projects. The Mutation testing column of each runner table below says whether that runner's tests run against mutants.
A runner without a strong driver still gets the mutants list and the weak
report, from its coverage; its mutants are `error` in a strong pass, counted
per runner. See
[Mutation testing](mutation.md) for each language's limits and how its
verdicts compare with its tool's.

## What exact and aggregate mean

**Exact attribution** means Supercov knows which test, attempt, retry, and
runner produced the coverage. Queries such as `test`, `passed`, and `failed`
can use that identity.

**Aggregate coverage** means Supercov knows the source executed but cannot
truthfully assign it to one test. Whole-run `gaps` and `file` queries still
work; per-test questions are limited.

Supercov reports the level it actually observed. It does not guess.

## JavaScript and TypeScript

| Runner | Attribution | Mutation testing |
| --- | --- | --- |
| Playwright | Exact per test, worker, retry, outcome, action, and assertion phase | Yes: each test's mutant travels with its requests |
| Vitest | Exact per test, with setup execution kept separate; Browser Mode included | Yes, Browser Mode included |
| Jest | Exact per test, including parameterized tests, with the user's own configuration, setup files and reporters kept; the configuration is read from Jest 27 on (before 29.3 through `jest-config`'s own build); `projects` in any form, each project's tests its own | Yes |
| `node:test` | Exact per test | Yes |
| `bun:test` (Bun 1.2.17 and 1.4.4 verified) | Exact test-body coverage, including concurrent and parameterized tests; lifecycle hooks recorded as setup | Yes |
| Mocha | Exact per test and retry, `--parallel` included, with setup execution kept separate | Yes |
| AVA | Exact per test, concurrent tests included, in worker threads or child processes | Yes |
| node-tap 15 and newer | Exact per subtest, nested and parallel (`t.jobs`) subtests included | Yes |
| Other Node-based runners | Aggregate when their processes remain visible to Supercov | Weak report only |
| Browser component runners without an adapter | Aggregate structural coverage | Weak report only |

A test belongs to the test file it was registered from, also when a library in
`node_modules` or a helper file calls the runner for it: a property-testing
library's `propTest("sorts", ...)`, or a project's own `defineCases(...)`.

One command may launch several runners. Supercov combines their evidence into
one run and preserves runner identity wherever the runner exposes it.

### Bun

Run `supercov -- bun test` or the package script that launches it. Supercov
loads a native Bun adapter before configured preloads in the isolated copy,
and through `BUN_OPTIONS` for commands without them, preserving existing Bun
options, configured preloads, and the project's files. Named ESM imports,
namespace imports, and CommonJS `require('bun:test')` are supported. Bun ignores
Node's preload settings, so the Node adapter alone cannot attribute its tests.

Synchronous `describe` boundaries form the test title. Parameterized rows use
the registration's title template and original row index in Supercov's queries;
Bun keeps its own formatted reporter titles. Async test bodies retain their
identity across `await`, including concurrent execution. Lifecycle hooks have
separate setup identities and do not credit their coverage to the test body.

Bun can also run another test runner by its entry point, such as
`bun node_modules/vitest/vitest.mjs run` or `bun node_modules/mocha/bin/mocha.js`.
The Bun adapter sets that runner up as Node's preload would: Vitest gets
Supercov's generated config, which merges the project's own (including one given
by `--config`), and Mocha's runner is patched before it loads. Their tests are
attributed as they are under Node.

Callback completion supplies the recorded outcome. If Bun interrupts a callback
before it completes, Supercov preserves its named coverage with an **unknown**
outcome. Bun's final runner verdict can additionally reflect a timeout, hook
failure, assertion-count check, or unhandled error outside that callback; those
verdicts are not inferred from callback completion. The measured command's exit
status remains Bun's own. Coverage from an API copied by a module mock before
adaptation may remain unattributed.

### Vitest Browser Mode

Vitest Browser Mode runs the test file in a real browser. Supercov measures it
per test like any other Vitest run: lines, branches, MC/DC and assertion
coverage. Combined Node/browser projects are configured after Vitest resolves
inline definitions, config-file references, globs and project selection.
Evidence travels over Vitest's own browser command channel; the compatibility
suite exercises Chromium through the Playwright provider.

Component code is instrumented the same way as any other source, with one
addition that matters most here. A JSX tree is a single statement, so an
expression rendered inside it -- `aria-label={label(state)}`, a child
`{formatted(value)}` -- is measured on its own rather than counted as covered
because the component rendered once. This is also what lets a UI assertion be
explained precisely: `toHaveAccessibleName` names the attribute and
`toHaveTextContent` names the child, and each is credited separately.

Expressions that cannot independently fail to evaluate do not become
obligations. `{value}` is reached exactly when the tree is, and
`onClick={() => save()}` is measured where the handler is called rather than
where it is created.

### React and React Native

React components can use Testing Library with Vitest/jsdom, Vitest Browser Mode,
or Babel/Jest. React Native and Expo component tests run through their existing
Jest presets, including native mocks. This is JavaScript component-test coverage:
it does not measure Hermes, native modules, simulator/device execution, Detox or
Maestro. React SSR hydration is exercised in jsdom and Chromium; this does not
establish Next.js Server Components, streaming SSR or server actions.

Assertion coverage treats a JSX expression as a statement: it asks whether a
test would notice the displayed value, accessible name, disabled state or error
message becoming undefined. A button being rendered does not establish that its
disabled state was checked. Keep your existing runner and matchers.

The [React verification example](https://github.com/supercorp-ai/supercov/tree/main/examples/react-verification)
shows a fully executed checkout whose weak tests accept four UI regressions,
then adds four precise assertions and independently checks the broken copies.
The agent-authored maps credit only those four UI expressions.

### Builds and source formats

JavaScript and TypeScript projects may use Vite, Next, Turbopack, Webpack,
esbuild, SWC, `tsc`, or no build step. ESM, CommonJS, JavaScript, JSX,
TypeScript, and TSX are supported.

Supercov instruments an isolated copy. It does not ask you to add an import,
reporter, plugin, or alternate build output.

If tests import compiled output such as `dist/` or launch a script that uses it,
Supercov runs the project's build inside the isolated copy before testing.
Keep using your normal test and build commands. Instrumentation does not
require changing the project's TypeScript settings.

### Browsers, servers, and child processes

Playwright support includes Chromium, Firefox, and WebKit, along with pages,
frames, popups, workers, request contexts, WebSockets, and test-launched child
processes where the runner exposes their identity.

Browsers a suite launches itself are covered too. A fixture that calls
`chromium.launchPersistentContext`, or `launch`/`connect` and hands out its own
contexts and pages in place of Playwright's `page` fixture, is adopted by each
test's collector: its pages are read before the fixture closes them, and a
context kept for the whole worker follows the current test's identity. Actions
on such pages are not recorded as separate phases, so their evidence is
attributed to the test and its assertions rather than to individual clicks.

Node child processes inherit coverage automatically. Long-running servers get
a short drain window after the test command finishes so buffered evidence can
arrive. Work without a reliable test identity is kept as background coverage
instead of being assigned to an arbitrary test.

A child a test stops in teardown keeps the coverage it produced. Buffered
evidence is written when a terminating signal arrives—`SIGTERM`, `SIGINT`,
`SIGHUP`—not only when the process exits on its own, so killing a gateway
after the request it served does not lose the request. The program's own
signal handling is untouched: a process with no handler still dies from the
signal exactly as it would unmeasured, and one with its own handler keeps
it. `SIGKILL` cannot be caught by anything and is the one stop that loses
whatever was still buffered.

A program that hands its process over to another with `exec` keeps what it
ran: a cache front end that restores a key and then `process.execve`s the
runner's Node, or a Ruby script that calls `exec`, writes its evidence before
the new program starts. Python and Rust write as they run, so an `exec`
loses nothing there either.

## Rust

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| Cargo's standard libtest runner | Exact test, attempt, and passing-assertion identity | Rust 1.95; run with `npx supercov -- cargo test` | Yes |
| Cargo targets with `harness = false` | One result per test executable, including its coverage and exit status | `cargo test` | Yes |
| rustdoc doctests | Exact doctest identity; every doctest runs in a process of its own | Rust 1.95; part of `npx supercov -- cargo test` | Yes |
| cargo-nextest | Exact test, attempt, retry, and binary identity | cargo-nextest 0.9.138 or newer (tested with 0.9.140 and 0.9.148) | Yes, with the project's nextest configuration |

A target with `harness = false` has its own entry point. Supercov passes the
test name and arguments after `--` to that program and shows its output.
Coverage belongs to the whole executable. Supercov cannot distinguish
individual checks that the program runs internally.

Supercov preserves Cargo's test selection, scheduling, fail-fast behavior,
environment and exit status. Doctests run with their own identities; nextest
retries remain separate attempts.

Measured source follows the modules rustc compiles, including `#[path]` and
literal `include!` calls. Undeclared `.rs` files are not treated as application
modules. Statements, functions, branches, boolean decisions, loops and error
propagation are measured. Const contexts and macro expansions remain visible
with explicit measurement limitations.

Test code is not measured, as cargo-llvm-cov and cargo-tarpaulin leave it out:
files under a `tests`, `examples` or `benches` directory, files named
`tests.rs`, `*_tests.rs` or `*-tests.rs`, everything a test target or a
`#[cfg(test)]` module declares, and items marked `#[cfg(test)]`, `#[test]` or
`#[bench]`. Its assertions still mark which evidence a passing assertion
witnessed.

Neither is code the compiler never builds: a `#[cfg(windows)]` function on
Linux, an item or statement behind a feature the build leaves off, or one
behind a build script's `--cfg` that is not set. The target settles `unix`,
`windows` and `target_*` before the run; every other predicate is settled by
the build itself, as each crate's probes record what `cfg!` says of its gated
code. Code no build of the run compiled is left out and the run names it
(`N item(s) behind a #[cfg] no build compiled are outside the denominator`);
code of a crate no test reached stays counted, and the run says that too.

Use the repository's normal flags after the wrapped command:

```sh
npx supercov -- cargo test --workspace
npx supercov -- cargo nextest run --workspace
```

Tests are built with the debug information a backtrace reads, `debug = 1`,
which compiles faster than Cargo's default: files, lines and functions, but
no types or variables. A project that says how much it wants gets that, with
`debug` in `[profile.dev]` or `[profile.test]` of its `Cargo.toml` or Cargo's
configuration, or with `CARGO_PROFILE_DEV_DEBUG` or
`CARGO_PROFILE_TEST_DEBUG`. Tests that read types from their own binary need
`debug = true` there.

`cross` is not supported yet. Unsupported command shapes fail with an
explanation instead of silently falling back to plausible but inaccurate
attribution.

### Mutation testing

`supercov runs latest mutants` lists cargo-mutants' mutants (27.1.0) of the
files a Rust run measured, with what the run's tests tell of each, and
`supercov runs latest mutants test` runs them against the tests that reach
them, for `cargo test` (libtest and doctests) and `cargo nextest run`: every
mutant of a pass in one build, each test by its exact name in its own
process. A mutant that does not compile is `unviable`, as cargo-mutants
reports it. Tests built for wasm run against mutants in Node, under WASI
and in Chrome; tests run in Firefox, Safari or Edge, which are not measured,
have their mutants recorded as `error`. See `docs/design/rust-mutation.md`.

### Rust compiled to wasm in JavaScript tests

A crate wasm-bindgen exposes to JavaScript (a `cdylib` that depends on
`wasm-bindgen`) is measured when JavaScript tests load it: a Node suite
(Vitest, Jest, node:test, Mocha) through the `nodejs` or bundler glue, or a
Playwright suite whose page loads the `web` glue. Build the wasm in the test
command, as the suite already does when it tests the crate it ships
(`wasm-pack build && vitest`, or `cargo build --target wasm32-unknown-unknown`
and `wasm-bindgen`), so the module the tests load is built from Supercov's
copy:

```sh
npx supercov -- npm test
npx supercov -- npx playwright test
```

The JavaScript runtime remembers each wasm instance, in the test process and
in each page, and reads what the module ran at every test's end, so each test
is credited exactly with its own lines and decisions. The crate's coverage is
a Rust run beside the JavaScript run. What the copy built (`target/`, and the
generated `pkg/` with its instrumented wasm) stays in the copy.

`supercov runs <rust run> mutants test` runs the crate's mutants under the
tests that load it, in Node (node:test, Vitest, Jest and the other job
runners) and in Playwright's pages: the command builds the wasm from the
crate with the mutants switched in, and each wasm instance is handed the
mutant to run.

### A Rust Worker under browser tests

A Playwright suite that starts a Cloudflare Worker written in Rust with
`wrangler dev`, built by `worker-build`, measures the Worker:

```sh
npx supercov -- npx playwright test
```

The crate is rewritten with probes in the copy the suite runs in, and
`wrangler dev` builds it there as usual. The copy's wrangler configuration
(`wrangler.toml`, `wrangler.json` or `wrangler.jsonc`) points `main` at a
small entry of Supercov's that remembers the Worker's wasm instances and then
is your entry, and gives `[dev]` an inspector port unless you set one; your
own configuration and command are not changed. While the suite runs,
Supercov reads what the Worker ran through that inspector every 5 ms, and
each read is credited to the browser test that was running then, if only one
was, as for a [Go server](#a-go-server-under-browser-tests). Several Workers
in one `wrangler dev` (`-c a/wrangler.toml -c b/wrangler.toml`) are each
measured: wrangler's inspector shows one of them, so Supercov reads each
through workerd's own inspector, whose address a small preload in wrangler's
Node process reports. The Worker's
coverage is a Rust run of its own, published as the run or beside the browser
run. Requests made before the first test, such as the readiness check
`webServer` waits on, are the run's and no test's.

The build runs with `--cap-lints=warn`, so a crate that denies warnings still
builds with the probes in it.

### A Cloudflare Worker in Rust that `cargo test` starts

Integration tests that start `wrangler dev` themselves -- to test a Cloudflare
Worker written in Rust in workerd, Cloudflare's own runtime -- measure the
Worker too, Durable Objects included:

```sh
npx supercov -- cargo test
npx supercov -- cargo nextest run
```

The Worker crate is instrumented with the rest of the workspace, and `wrangler
dev` builds it in the copy as usual. The tests find a `wrangler` of
Supercov's first on `PATH`: for `wrangler dev` it picks an inspector port,
starts a reader of the Worker through it, and then runs your `wrangler` with
the test's own arguments, process and signals. What the Worker ran is
credited to the test that started it, exactly, as its own coverage. This
needs a `wrangler` on `PATH` when the run starts; without one, nothing is
put in front of it.

A Worker crate's code is what worker-build compiles: for wasm, as a release
unless its `[build]` command passes `--dev`, never as a test, with the
features the command and the crate's defaults enable. Code a
`#[cfg(target_arch = "wasm32")]`, a feature or `debug_assertions` keeps out
of that build is not counted, and wasm-only code is, whatever target
`cargo test` builds the rest for. The crate counts whether or not
`cargo test` compiles it (`cargo test -p host` does not) and whether or not
a test started its Worker, so every run of the workspace has one
denominator. Where no test of a run started a Worker, its files are not
measured, rather than read as code the tests missed: they leave the run's
totals, the file view, `files` and `gaps` say why, `scope` lists them as left
out, the run's measurement reads incomplete, the run names them after the
tests' output, and `runs check` refuses to judge a floor over a run that left
them unmeasured.

`wrangler dev --remote` runs the Worker on Cloudflare's edge, and wrangler
opens no inspector into it there, so nothing can read what it ran. A test
that starts it that way runs as usual; the Worker's files then say they ran
remotely and could not be read. Start the Worker with `wrangler dev` to
measure it.

Code in a Durable Object (`#[durable_object]` and its `impl DurableObject`)
is measured like the rest of the Worker and credited to the test whose
requests reached it. So is a Worker that runs beside another in one
`wrangler dev` (`-c plane/wrangler.toml -c runners/wrangler.toml`), reached
only through the first's service bindings: wrangler's inspector shows one
Worker of a session, and Supercov reads each through workerd's own, whose
address a small preload in wrangler's Node process reports. A test that
sets its own `NODE_OPTIONS` keeps them; the preload is added after. A workspace with several Worker crates counts each crate
once, and runs of different tests -- each starting different Workers, or
none -- merge with `supercov merge`. A crate the Worker is built with, such
as a core library the native tests call too, is measured inside the Worker:
its probes run in the Worker's wasm and are read with the Worker's, into the
same file as its native tests, each test credited what it reached either
way. Tests that run a Worker only when its `build/` exists, as a test
kit that will not start an unbuilt Worker does, run it: a `build/` you made
beforehand and keep out of git is in the copy, and `wrangler dev` builds the
crate with probes over it there.

What a project needs:

- `wrangler` on `PATH` in the job that runs Supercov, before the run starts,
  such as `node_modules/.bin` of a project that installs it.
- The `wasm32-unknown-unknown` target and `worker-build`, which the Worker's
  `[build]` command runs.
- The Worker crates inside the source Supercov measures, as workspace members
  or under the project root.

The project needs no `cfg` flag or build step of its own for Supercov.

#### What a test harness can rely on

- **Any configuration, anywhere.** A test may write its own wrangler
  configuration, per test, outside the crate, with a `main` of its own: a
  module that loads the built Worker and adds stand-ins or test controls.
  Supercov leaves every configuration as it was written. When a test runs
  `wrangler dev`, Supercov's `wrangler` hands it a copy of the configuration
  it was given (`-c`, or the one wrangler finds from its directory), beside
  the original as `.supercov-wrangler-<pid>-<n>.toml` (or `.json`), whose
  `main` is a small entry that remembers the Worker's wasm instances and then
  loads your `main`. The copy is removed once that `wrangler` exits. A Worker
  is read when wasm built from the crate's measured source runs in it,
  whatever the configuration's `main` imports.
- **The measured build.** The configuration's `[build]` builds the crate
  with worker-build (any `cwd`), or its `main` imports a build made in the
  run's copy. A `build/` made before the run, without probes, has nothing to
  read. Supercov builds nothing itself: as a JavaScript suite builds the wasm
  it loads, build the Worker in the measured command or in the tests.
- **Why a Worker was not measured.** Where tests started `wrangler dev` and
  no measured build ran in it, the Worker's files name each `wrangler dev -c
  <path>` the tests started, and why a configuration was left as it was (no
  `main`, say), in the file view, `scope` and the run's output.
- **`--inspector-port`.** A test may pass its own: Supercov reads the Worker
  through that port.
- **Knowing the run is measured.** `SUPERCOV_RUN_ID` is set in every process
  a measured command starts, holding the run's id. The other `SUPERCOV_`
  variables a test may see are Supercov's own wiring and change without
  notice.
- **Output.** `cargo test -- --nocapture` shows each test's output as it is
  written, as plain `cargo test` does.

The Worker built with probes stays in the copy: its `build/` output is never
returned to the project, nor are wrangler's `.wrangler/` state and the
configuration copies above. Writing them does not make the run stale.

### Rust tests compiled to wasm

`cargo test --target <wasm target>` runs each test through the target runner
Cargo is configured with, and so does Supercov, one test per process:

```sh
npx supercov -- cargo test --target wasm32-unknown-unknown
npx supercov -- cargo test --target wasm32-wasip1
```

- `wasm32-unknown-unknown` with `wasm-bindgen-test-runner` (what
  `wasm-pack test --node` sets up) runs each test module in Node. Supercov
  gives Node a hook that writes what the module ran, which lives in its
  memory, to the run as the test's process ends.
- `wasm32-wasip1` with `wasmtime` or `wasmer` as the runner: Supercov opens
  the test's evidence directory to the module (`--dir`) and names it in the
  module's environment (`--env`), and the module writes what it runs to a
  file there as it runs.

Each test is credited exactly, assertions included, as for a native test.

`wasm-pack test` works the same way. Supercov runs wasm-pack once to learn
the `cargo test` it would run (the runner, the browser driver), then runs
that command test by test:

```sh
npx supercov -- wasm-pack test --node
npx supercov -- wasm-pack test --headless --chrome
```

- In headless Chrome, Supercov stands between the runner and `chromedriver`,
  and reads what each test's module ran from the page before the runner
  closes it.
- Tests run in Firefox, Safari or Edge are run and reported, but not
  measured yet; the run says so.
- `wasm-pack test` is measured on Linux and macOS. On Windows, run the
  `cargo test --target wasm32-unknown-unknown` it runs.
- Deno is not supported. `wasm-bindgen-test-runner`'s Deno mode
  (`WASM_BINDGEN_USE_DENO=1`) does not run on Deno 2.

## Python

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| pytest | Exact test, worker, retry, and setup/call/teardown phase identity | CPython 3.9 or newer; run with `npx supercov -- pytest` or `python -m pytest` | Yes, on Linux and macOS |
| pytest-xdist | Exact per worker | Workers inherit the run through the environment | Yes: the pass turns xdist off and forks its own workers |
| pytest-rerunfailures | Exact per attempt; flaky tests are reported as such | | Preview, not verified |
| `python -m unittest` | Exact test and setUp/test/tearDown phase identity | Serial in-process; skips and expected failures are recorded; subtest failures roll up to the parent test | Yes, on Linux and macOS; not a suite that runs unittest through its own script |

Your project runs in place with its own interpreter and virtual environment.
Supercov adds its runner hooks through the process environment and places a
probe for every obligation into each measured module as it is imported --
nothing on disk changes, and tracebacks keep their line numbers. You do not
need to rewrite tests or configure a different build.

Coverage includes statements, functions, boolean decisions, loops,
comprehensions, short-circuit operators, `match` cases and exception paths.
Child interpreters, threads and thread pools can retain the calling test's
identity. The report also distinguishes execution before a passing assertion
from later execution. These phase records alone do not prove which values the
assertion checks; [assertion coverage](assertions.md) measures which executed
statements the pytest and unittest tests would catch breaking.

A test may put a stand-in for a function Supercov calls too, such as
`os.getpid`, `time.time`, `sys._getframe` or `builtins.open`. The code under
test gets the stand-in; Supercov keeps to the functions the interpreter
started with.

Interpreters launched with `-I`, `-E` or `-S` ignore the required startup hook
and are not measured. Code compiled from strings at runtime has no source
obligations. A measured module imported before Supercov starts, or compiled
past the import system, runs without probes; the run names it as a limitation
rather than reporting it uncovered. What a test executed survives the process
being killed -- `os._exit`, SIGTERM or SIGKILL -- but a corrupt or exhausted
evidence channel fails the run rather than reporting partial data as complete.

```sh
npx supercov -- pytest
npx supercov -- python -m pytest -n 4
npx supercov -- uv run pytest
npx supercov -- python -m unittest
```

### A Python server under browser tests

A Playwright suite that starts a Python server, through `webServer`, a fixture
or a test, measures the server when you run it under Supercov:

```sh
npx supercov -- npx playwright test
```

Each request runs as the test that sent it. Supercov's Playwright runtime names
the test in a header on the page's own requests and the request fixture's, and
in a cookie on the app's host; the server reads it in the standard library's
HTTP server, in any WSGI server running Flask or Django (gunicorn, waitress,
their own development servers) and in any ASGI server running Starlette,
FastAPI or Django (uvicorn, hypercorn). A request that names no test, such as
a webhook from a mock, is credited by time as it is for a Node server; see the
[coverage model](coverage-model.md). A Python process a test starts belongs to
that test.

The server's coverage is a Python run of its own. In a project with no
JavaScript source that run is the run. In one with a Node server or front end
too, the browser run is published as usual and the server's run beside it.
`runs latest` is the browser run, and its summary names the server's run
(`companions` in JSON); the server's run names the browser run it took its
tests from. The pull-request comment Action reports each server's run in a
section of its own. Each run's figures stand alone, and `supercov merge`
merges each language's runs separately.

A server the suite runs in its own process works without Playwright: a
pytest-django `live_server`, Django's `LiveServerTestCase`, or a Flask app in
a thread that a Selenium or pytest-playwright suite drives. Its requests name
no test, and each is credited to the test that was running in that process
when it came, and said to be.

The server runs in Supercov's copy of the project. A virtual environment
inside the project is used as it is, and a package installed editable from the
checkout is measured too. `SUPERCOV_SOURCE_ROOTS` applies to both languages:
when you set it, list the Python directories as well.

## Ruby

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| RSpec | Exact example and before/example/after phase identity | Ruby 3.3 or newer; run with `npx supercov -- rspec` or `bundle exec rspec` | Yes |
| Minitest (including Minitest::Spec and ActiveSupport::TestCase) | Exact test and setup/test/teardown identity; skips recorded | `ruby -Itest ...`, `rake test`, `rails test` | Yes |
| test-unit | Exact test and setup/test/teardown identity; omissions and pendings recorded | `ruby -Itest ...`, `rake test` | Yes (test-unit 3.7 verified) |
| parallel_tests, Rails process workers | Exact per worker process | Workers inherit the run through `RUBYOPT`; verified on a Rails app with bootsnap, Zeitwerk and two forked workers | Not verified |
| Thread-parallel Minitest (`parallelize_me!`, `parallelize(with: :threads)`) | Probe observations exact per test; line, method and simple-branch observations made while phases overlapped go to the run, declared | | Not verified |
| Cucumber | Exact scenario identity (`features/x.feature:LINE`), hook steps as setup/teardown | `cucumber`, `bundle exec cucumber` | Yes (Cucumber 12 verified) |

Every test is credited with every line it runs: each statement of an
instrumented file carries a probe. Code Supercov cannot instrument -- a file
it could not compile with its probes, or a `Ractor.new` block, where no probe
can run -- falls back to Ruby's one-shot line coverage, which reports a line
the first time it executes and never again. There a test is credited with the
lines it was first to reach; what it is not credited with is not evidence it
did not run the code. The run says so, per-test numbers there read "at least",
and `tests affected` reports a test whose own record cannot settle the
question as **undetermined**, so `--names` includes it in the set to run.

Your project runs in place with its own interpreter and bundle. Supercov loads
through `RUBYOPT`; application files on disk and their backtrace line numbers
stay unchanged. Code that uses Ruby's `Coverage` itself -- SimpleCov, or
a tool that starts it in a process it spawns -- gets a view of its own: not
running until it starts it, with the modes it asks for, and cleared or stopped
for it alone. A mode Supercov's own Coverage lacks (`lines`, `eval`,
`branches` or `methods`) restarts it, so a file compiled before
then is not in the view, as Ruby measures only files compiled after
`Coverage.start`. Where Supercov itself reads a file through `Coverage`
(one it could not instrument), the run declares that restart. Ruby 3.3 applies no `Coverage` to a file compiled with
probes, so there a file that loads while the program's own view is set up
loads without them, measured through `Coverage` for both, and the run
declares what only a probe would have proven. RSpec, Minitest and test-unit assertions can identify execution
before a passing assertion. That timing evidence alone does not show which
values the assertion checks.

Mutation testing of Ruby: `supercov mutants` lists a Ruby run's
mutants as the mutant gem (0.17.1, its light operators) makes them for every
method, and runs them under RSpec, Minitest, test-unit and Cucumber, one fork
of the loaded suite per mutant (`supercov runs latest mutants test` runs them
over a run already measured). `--stryker` also reads mutant's session results
(`.mutant/results`) and joins them by the method each mutation makes. See
[Mutation testing](mutation.md).

Ruby 3.3 and newer support statement, method, branch and MC/DC measurement,
including loops, iterator blocks, short-circuit operators, pattern matching,
optional calls and exception paths.

Some constructs have narrower coverage. Code written inside a `Ractor.new`
block keeps line coverage but may lack other observations. Code a non-main
Ractor calls elsewhere runs as it would without Supercov, but what it runs
there is not recorded: the run says so, and a line only a Ractor reached reads
as not executed. A project whose code or tests mention `Ractor` gets probes a
Ractor can call, which cost more than the usual ones (about a fifth more in a
tight loop). Certain nested-return expressions
limit normal-completion measurement. Constant predicates are folded as Ruby
folds them, so unreachable alternatives do not become obligations.

If a file cannot be instrumented safely, Supercov loads it unchanged and reports
the remaining limits. To apply that fallback to a known incompatible file, set
`SUPERCOV_RUBY_SKIP_PROBES` to a comma-separated list of path fragments. This
reduces measurement; it is not a way to claim that skipped obligations are covered.

A Spring preloader started before the run has no coverage hook. Restart it
within the measured command. JRuby and TruffleRuby are not supported.

Stop test-owned Ruby servers with `SIGTERM` or wait for normal exit so they can
report their evidence. `SIGKILL` and `exit!` can lose observations since the last
test boundary. A process that does not report leaves a measurement limit; its
missing evidence is not counted as uncovered application code.

```sh
npx supercov -- rspec
npx supercov -- bundle exec rspec
npx supercov -- ruby -Itest test/shapes_test.rb
npx supercov -- bin/rails test
```

### A Ruby server under browser tests

A Playwright suite that starts a Ruby server, a Rails, Sinatra or other Rack
app under Puma, WEBrick or another server, measures it the way it measures a
[Python server](#a-python-server-under-browser-tests): each request runs as the
test that sent it, a request that names no test is credited by time, a Ruby
process a test starts belongs to that test, and the server's coverage is a Ruby
run of its own, published as the run or beside the browser run. Gems installed
into the project (`bundle config set path vendor/bundle`) are used from the
copy the suite runs in.

A Rails system test runs its app in Capybara's Puma, in the test process: each
request is credited to the test that was running when it came, and said to
be.

```sh
npx supercov -- npx playwright test
npx supercov -- bin/rails test:system
```

## Crediting a test with what it reached

Most runners attribute exactly at no cost: Supercov runs each Rust test in its
own process, Python's workers are processes, and JavaScript keeps a coverage
map per test. Two cases cannot, because probes are a store into one array the
whole process shares and two tests running at once cannot both be credited
with what they reached:

| | Left as written | `--exact-attribution` |
| --- | --- | --- |
| A Go test calling `t.Parallel()` | counted run-wide | announced after it resumes, with `-parallel=1` |
| A JUnit suite with parallel execution enabled | counted run-wide | run in order |

```sh supercov
npx supercov --exact-attribution -- go test ./...
```

By default your command runs as you wrote it, and the run says what it could
not credit. `--exact-attribution` buys that back by running the suite in order,
which costs whatever its parallelism was worth — on sixteen I/O-bound JUnit
tests across fifteen cores, 3.6x. Either way the coverage totals are the same;
what changes is whether a line can be traced to the test that ran it.

`npx supercov runs latest` reports which you got, under `Attribution`.

## Go

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| `go test` | Exact per test | Go 1.22 or newer | Each package run whole, with the command's own flags |
| A test that calls `t.Parallel()` | Aggregate: its coverage counts run-wide | — | With the rest of its package |
| An `Example` with an `Output` comment, and a `Fuzz` target's seed corpus | Aggregate: measured, but named by no test | — | Preview, with the rest of their package |

Supercov instruments an isolated copy of the module and runs your own command
against it. Your tree is not touched, and your test sources are not rewritten
beyond one deferred line per test that binds it to its evidence.

`go test` builds one binary per package, so each test package records its own
evidence and Supercov merges them. It also caches packages that passed, and a
cached package does not run — so Supercov adds `-count=1` to `GOFLAGS` unless
your command or `GOFLAGS` already says otherwise, and tells you it did. Through
`GOFLAGS` it reaches `go test` however your command starts it, `make test`
included.

A directory's test files can be of two packages, its own and an external one
(`package cart_test`), some of them only for a build tag or a system. Go
builds one program from those that apply, with one `TestMain` between them, and
the copy keeps it that way: whichever of them your command builds are measured.

A test that calls `t.Parallel()` runs alongside others. Probes are a store into
one array shared by the process, so nothing can say which of two concurrent
tests reached a line. That coverage is reported against the run rather than
assigned to a test by guesswork: the lines count as covered, and no test claims
them. It counts only when the run passed, for the same reason a failing test's
coverage never counts — a failed run cannot say which of it came from the test
that failed.

When two goroutines evaluate the same expression, each records its own
conditions. For example, in `(a || b) && c` one call may skip `b` and another
may skip `c`. Both paths count in the run totals even if the tests overlap.

An `Example` with an `Output` comment and a `Fuzz` target's seed corpus are
measured the same way: `go test` runs both, and what they reach is real
coverage no test can claim.

Such a test is still recorded as having run, with its outcome, and credited
with no coverage. `npx supercov runs <id> test <name>` says that rather than
reporting zeroes, coverage percentages leave it out, and `tests affected` lists
it as **undetermined**: nothing can say a change missed it, so `--names`
includes it in the set to run. A package where every test calls `t.Parallel()`
is published like any other.

`-race` works as in a plain run. What a probe writes lies where the race
detector does not look, so it reports your code's races and none of
Supercov's. A test that runs several times (`-count=3`, `-cpu 1,4`) is one
test in the run: with what any of its runs reached, and failed where one of
them failed.

A file Supercov cannot parse is a hole, not the end of the run. It is named on
the line that reports the result and recorded in the run, and a run is refused
only when nothing is left to measure.

Supercov also writes evidence as the suite runs, not only at the end. Go offers
no way to run code on `os.Exit`, and a `TestMain` need not reach the `m.Run()`
call Supercov wraps — `goleak.VerifyTestMain(m)` runs the suite and exits
itself. Without periodic writes such a run recorded nothing at all.

A repository with several modules works either way it is laid out. A directory
with a `go.mod` of its own that no `go.work` names is a different module, and
`go test ./...` walks past it, so Supercov leaves it alone. A `go.work`
workspace has no module at its root, so each module it names gets a runtime of
its own.

```sh
npx supercov -- go test ./...
npx supercov -- go test -run TestParser ./internal/...
npx supercov -- go test ./core/... ./app/...
```

### Mutation testing in Go

`npx supercov mutants -- go test ./...` lists Gremlins 0.6.0's mutants of
every Go source the run measures and runs each against the tests that ran
its code, in test binaries built once (`go test -c`), one process per
mutant and package, tests picked by exact name. A mutant that does not
compile is reported `unviable` rather than run.

### A Go server under browser tests

A Playwright suite that starts a Go server with `go run` measures it: the copy
the suite runs in has its Go rewritten with probes, as for `go test`, and the
server is built from that copy. Go has no per-request context Supercov can
carry a test's name in to every probe, so the server sweeps what ran every
5 ms, and each sweep is credited to the browser test that was running then,
if only one was, and said to be. Work done while two tests ran at once, as
with parallel workers, is the run's and no test's; the run says how many tests
that left without their server work, and `--workers=1` gives each test its
own. The server's coverage is a
Go run of its own, published as the run or beside the browser run, as for a
[Python server](#a-python-server-under-browser-tests).

A server binary built before the run is not the one Supercov instruments:
start it with `go run`, or build it in the test command.

### A Java or Kotlin server under browser tests

A Playwright suite whose server is built by its own command (`./gradlew
bootRun`, `mvn spring-boot:run`, or `javac` and `java`) measures it the way it
measures a [Go server](#a-go-server-under-browser-tests): the copy's Java and
Kotlin are rewritten with probes, the runtime goes in each module's main
source set, and what the server ran is swept every 5 ms and credited by time
to the browser test running then, if only one was. A jar built before the run
is not the one Supercov instruments.

```sh
npx supercov -- npx playwright test
```

### A server in a container

A Playwright suite whose server runs in a container it builds measures it in
any of these languages: Node, Python, Ruby, Go, Java or Kotlin, whichever
client starts it: `docker compose up` with `build:` in the compose file,
`docker build` and `docker run` in `webServer`, testcontainers building from
a Dockerfile in a test, or a Docker SDK. The suite's `DOCKER_HOST` points at
a relay of Supercov's that passes every request to your Docker daemon and
gives each container whose image holds the copy's code the run's settings,
with the project's `.supercov` mounted at the same path, so the server
writes its coverage where the run reads it. Each request or window is
credited to its test as for a server started directly. When the command
ends, the run stops the containers it measured and the rest of their compose
projects; it never removes them.

An image holds the copy's code when it was built during the run, when an
earlier run recorded it as built from the same source (a build that finds
every layer cached returns it unchanged), or when it is a compose service
whose build context is in the copy: Supercov builds that service from the
copy before its container starts, so an image left over from an earlier run
is never used. An image built from an earlier copy, by a command outside the
run, is left as it is, and the run says to build it in the test command.

A container the project is mounted into runs the copy's code whatever its
image, as `.:/workspace` in a compose file does: Supercov runs the command
in the copy, so the mount is of the copy. It gets the run's settings with
each path into the copy moved to where the container sees it, and the
project's `node_modules`, which the copy's packages link to, mounted
read-only at its own path. The copy's `.supercov`, where the run's evidence
is written, is mounted writable where the container sees it, so a copy
mounted read-only (`.:/workspace:ro`) is measured as well. A mount of one
directory of the project (`./src:/app/src`) is not the copy, and is left
alone.

The tests can run in such a container too. A command `docker exec` (or
`docker compose exec`) starts in it, `npx playwright test` say, gets the
test command's settings, moved the same way, with `NODE_OPTIONS` added to
the container's own. Playwright then runs under Supercov's preload and
generated configuration, as it does beside Supercov, and each test is
credited with what it ran:

```yaml
services:
  tests:
    image: mcr.microsoft.com/playwright:v1.56.0-noble
    volumes: [".:/workspace"]
    working_dir: /workspace
    command: sleep infinity
```

```sh
npx supercov -- sh -c "docker compose up -d && docker compose exec tests npx playwright test"
```

When containers were given the run's settings and no test or coverage came
back from them, the run says so: what ran there is missing, not zero.

- Images pulled from a registry (`image:` with no `build:`, `postgres:16`)
  run code nobody instrumented, and are left as they are.
- testcontainers' reaper, Ryuk, is pointed at the daemon's own socket
  (`TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE`) unless you set one.
- A Python or Ruby image may keep the code at a path of its own
  (`COPY backend/ /srv/`): the runtime matches the image's files to the
  copy's by their paths' common ending, and only when several of them match.
- A Go image needs Supercov's runtime package, `_supercov_runtime/` at the
  module root: copy the whole module (`COPY . .`), not chosen directories.
- A daemon reached over TCP or SSH (`DOCKER_HOST=tcp://...`), and Windows,
  are not covered: there the containers run as written.

```sh
npx supercov -- npx playwright test
```

## Java and Kotlin

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| JUnit 5 (Jupiter) | Exact per test | JDK 17 or newer, Maven or Gradle | PIT's mutants |
| JUnit 4 (through Vintage) | Exact per test | — | PIT's mutants |
| Kotest | Exact per test, under the names Kotest itself reports | — | PIT's mutants, each test through Kotest's own filter |
| Spock | Exact per feature, under the names Spock itself reports | — | PIT's mutants |
| TestNG | Exact per test, each data-provider invocation its own | — | PIT's mutants |
| JUnit 4 alone | Exact per test, through Vintage — see below | Maven or Gradle | PIT's mutants |
| JUnit 4 under Ant's `<junit>` | Exact per test, under the names Ant's XML report uses | Ant 1.10 — see below | PIT's mutants |
| Any platform engine under Ant's `<junitlauncher>` | Exact per test, through the platform listener | Ant 1.10 — see below | PIT's mutants |
| TestNG under Ant's `<testng>` | Exact per test, through the TestNG listener | TestNG 6.x with its Ant task — see below | PIT's mutants |

Multi-module builds are measured module by module: each compiles its own source
set and forks its own JVM, so each gets a runtime and records evidence of its
own, and the run merges them. A build that forks several JVMs to run tests in
parallel — Gradle's `maxParallelForks`, surefire's `forkCount` — is measured
the same way: each JVM writes evidence of its own and the run merges every
one.

Attribution comes from the framework's own lifecycle rather than from rewritten
test sources: a JUnit Platform listener sees every engine built on the platform,
which is what covers Kotest and Spock, whose tests are not annotated methods any
rewriter could find. TestNG is not a platform engine and has a listener of its
own. Tests keep the names their framework chose, so a coverage report and a test
report name the same thing.

JUnit 4 on its own is not a platform engine and does not run on one. Maven and
Gradle choose a test provider from what is on the classpath, so putting the
platform there makes the build pick a provider that finds no engine and fail.
Supercov adds `junit-vintage-engine` to the copy — the platform's own way of
running exactly those JUnit 4 tests through the lifecycle it listens to — and
measures them; your own build still runs JUnit 4 as it did. In a Gradle build
the copy also switches each JUnit 4 module's test tasks to `useJUnitPlatform()`,
leaving any task the build already put on the platform or on TestNG as it was.
Tests that use Kotlin's own annotations alone (`kotlin.test`) are JUnit 4 tests
too, until your build calls `useJUnitPlatform()`, and are measured the same way.

Kotlin 1.4 or newer is needed: the copy holds a little Kotlin of Supercov's own
that 1.3 does not compile. A JUnit 4 test that names the exact exception
Mockito throws for wrong arguments may fail in the copy, since Mockito throws
another one where JUnit's platform is on the classpath.

A Kotlin Multiplatform module is measured in its JVM target: `src/jvmMain` and
`src/jvmTest` as another module's `main` and `test`. The code its targets share,
`src/commonMain`, is measured where the command builds it for the JVM alone:
where that is the only target, with `./gradlew jvmTest`, or with `./gradlew
test` where Android is not among the targets. Elsewhere the shared code is left
out of the numbers, since a probe in it would stop the other target's build.

A project that keeps the files of several builds, a `pom.xml` beside a Gradle
build, is measured with the one your command starts.

Supercov instruments an isolated copy and leaves your build file alone. In the
copy it adds a test-scoped `junit-platform-launcher`, because the listener is
compiled from the project's test sources and neither Maven nor Gradle puts that
API on the compile classpath; it disables JUnit's parallel execution, keeping
whatever else your `junit-platform.properties` set; and it stops the copy
failing its build on warnings, because the copy holds instrumented code your
project never wrote a style policy for. Warnings are still reported. For the
same reason a Maven build's checks of its sources and classes are skipped in
the copy, and the run names them: license headers, formatters, linters, and
which APIs may be called. Your own build still runs them.

Gradle skips a test task whose inputs are what they were, and a test that does
not run records no coverage. In the copy every task that runs tests or a
program (`Test`, `JavaExec`) therefore always runs; every other task runs only
where something changed, so a second run compiles what you edited and nothing
else. A task of your own that starts the tests another way, and that Gradle
finds up to date, needs `--rerun-tasks` in your command:
`npx supercov -- ./gradlew integrationTest --rerun-tasks`.

If tests do run concurrently anyway, Supercov says so and stops attributing
rather than reporting numbers nobody can trust: statements and branches still
count run-wide, and condition coverage is dropped, because concurrent
evaluations corrupt the state it is computed from.

Some conditions are read by the compiler as well as evaluated at runtime, and
those Supercov leaves exactly as written. `x instanceof String s`, a record
deconstruction pattern, and Kotlin's `x is String` or `x != null` all narrow a
type for the code beneath them; wrapping such a condition to observe its
operands would take the narrowing away and the code would stop compiling.
(Kotlin's `x == "a"` and `x?.length == 2` narrow too, and are measured like any
other: a contract in the copy tells the compiler what it needs to know.) An
`if` records both outcomes from inside its arms. That fully measures a single
condition. For `&&` or `||`, the arm alone cannot say which operands ran.
Supercov reports that limitation and leaves the decision out of MC/DC.
A loop has one arm and no place to record an
exit a `break` would not also reach, so a loop whose condition narrows a type
carries no branch obligation at all rather than one no test could close. The
same goes for a loop over a constant, `while (true)`, which can only go one
way. A Kotlin `contract { }` has to stay the first statement of its function,
so the probe that records the function being entered is written after it.

Mutation testing (`npx supercov mutants -- mvn test`) lists PIT's mutants of
the Java and Kotlin the run measured and runs them in the build's own test
JVM, under JUnit 5, JUnit 4 (through Vintage), Kotest and Spock on the JUnit
Platform, and TestNG, with Maven and Gradle; an Ant build's `<junit>`,
`<junitlauncher>` and `<testng>` tasks run them the same way. See
`docs/design/jvm-mutation.md`.

Every one of these is named in the run: `npx supercov runs latest gaps` marks
the files that have any, and `npx supercov runs latest file <file>` shows each
with its line and why it was left alone. A source file the parser cannot read
is declared there too, so a hole in the denominator stays visible after the
build log is gone.

Where the build stops at a compile error in a file that holds Supercov's
probes, it runs again with that file as you wrote it. If that was why, the run
goes on without the file, names it, and declares it in the same way; an error of
your own is there again, and the run fails as your build does. On Windows, a run
on a terminal does not see the build's errors and fails as before: redirect its
output, as CI does.

```sh
npx supercov -- mvn test
npx supercov -- ./gradlew test
npx supercov -- ./mvnw verify
```

### Gradle and Maven plugins

One line adds Supercov to a build, and nothing else has to be installed. The
first task that needs the binary downloads it, checks it against the SHA-256
the plugin carries, and keeps it for every later build on the machine. The
numbers are the ones `npx supercov -- ./gradlew test` and `npx supercov -- mvn
test` give.

With Gradle 7.6 or newer, in `settings.gradle.kts` or `settings.gradle`, below
`pluginManagement` where there is one:

```kotlin
plugins { id("com.supercov") version "VERSION" }
```

With Maven 3.6.3 or newer, among the `<plugins>` of the root `pom.xml`:

```xml
<plugin><groupId>com.supercov</groupId><artifactId>supercov-maven-plugin</artifactId><version>VERSION</version></plugin>
```

| | Gradle | Maven |
| --- | --- | --- |
| Run the tests and say what they cover | `./gradlew supercovTest` | `mvn supercov:test` |
| Say which lines of your change no test runs | `./gradlew supercovChanges` | `mvn supercov:changes` |
| Say which [mutants](mutation.md) of your change no test kills | `./gradlew supercovMutants` | `mvn supercov:mutants` |
| Run any other command | `./gradlew supercov --args="runs latest gaps"` | `mvn supercov:run -Dsupercov.args="runs latest gaps"` |

The second and third read the last run, and run the tests first where there is
none or a file changed since. What you give the build goes to the tests as
well: `-P`, `-D`, `-x`, `-pl` and `--offline` do what they do without Supercov.

Your change is everything since the branch it left: the one a pull request
merges into in CI, and the repository's default branch elsewhere. CI needs the
history for that, `fetch-depth: 0` with `actions/checkout`:

```yaml
- uses: actions/checkout@v6
  with:
    fetch-depth: 0
- run: ./gradlew supercovChanges -Psupercov.minChangedLines=80
```

The settings are properties. Give one on the command line, `-P` with Gradle and
`-D` with Maven, or keep it in `gradle.properties` or the POM's `<properties>`:

| Setting | What it says |
| --- | --- |
| `supercov.testTasks` (Gradle), `supercov.testGoals` (Maven) | What runs the tests, with any options: `check`, or `verify -Pslow`. `test` where it is not set. |
| `supercov.base` | The branch or commit your change left. |
| `supercov.minChangedLines` | The percentage of the changed lines the tests have to run. Fewer fail `supercovChanges`. |
| `supercov.failOn` | The verdicts that fail `supercovMutants`: `survived`, `no-coverage`, `timeout`, `error`, or several with commas between. |
| `supercov.downloadUrl` | A mirror that has the release's archives, for machines that do not reach GitHub or npm. |
| `supercov.binary` | A Supercov binary on this machine, in place of a download. |

To have the tasks in every build on your machine and change no project, put an
init script in `~/.gradle/init.d/supercov.gradle`:

```groovy
initscript {
    repositories { gradlePluginPortal() }
    dependencies { classpath 'com.supercov:supercov-gradle-plugin:VERSION' }
}
apply plugin: com.supercov.gradle.SupercovPlugin
```

Maven needs only the goal's full name:

```sh
mvn com.supercov:supercov-maven-plugin:VERSION:test
```

### Ant and Ivy

A project with a `build.xml` (and no Maven or Gradle build) is an Ant build.
Ant has no layout convention, so Supercov reads the build: it follows the
`<import>` chain with the properties it defines, takes the directories each
`<batchtest>` or `<testclasses>` scans as the tests — or, where it scans
compiled classes, the sources the `<javac>` writing them compiles — and what
its other `<javac>` tasks compile as the code they test, leaving out the
directories the build writes into. Java elsewhere, such as the sources a test
compiles as its input, is left alone. Where a `<javac>` compiles from a path
the build makes only at run time, every other `src` directory holding Java is
taken as product code too.
When the build names its tests where that cannot be read — a path a custom
task builds at run time — say where they are:

```sh
SUPERCOV_TEST_ROOTS=test/src npx supercov -- ant test
```

`SUPERCOV_SOURCE_ROOTS` narrows the product code the same way as for any
project.

Ant's `<junit>` task runs JUnit 4 itself, not on the JUnit Platform, so in the
copy each `<junit>` task gets a result formatter of Supercov's next to its own
formatters. The task loads it in every JVM it forks — one per test class by
default — and it tells the runtime when each test starts and ends. Each JVM
writes its evidence at the end of its suite and on shutdown, so a JVM the
task stops for running past its timeout still leaves what it recorded, and
the run merges every one. The formatter is compiled by the copy's build just
before the task, against the task's own classpath and Ant's runtime. Tests
keep the names Ant's XML reports give them, `Class#method`; a test a suite
runs is named within it, `Suite#Class#method`, and a test two tasks or
filesets both run is numbered in the second (`[2]`). A test the task stops
for its timeout is recorded as failed, with what it ran until then. A build
that names no tests where they can be read keeps the `src/main` and
`src/test` convention.

Ant's `<junitlauncher>` runs tests on the JUnit Platform, so it gets the same
platform listener Maven and Gradle builds get, as a `<listener>` of the task,
compiled the same way against the task's classpath. TestNG's `<testng>` task
gets the TestNG listener in its own `listeners` attribute, beside any the
build names.

Many Ant builds import a shared harness from beside the project —
`<import file="../../../tools/master/build/common/common-build.xml"/>` — and
the `<junit>` task lives there. The copy is laid out at the project's place
within the closest directory holding it and everything its build imports,
with links standing for the rest, so `../` reaches what it reaches in the
checkout. A file outside the project that holds a `<junit>` task — the
harness, or a wrapper script's own build file beside it — is changed in the
copy's own version of that file; the original and the rest of the harness
are only read. Small files and directories beside the project are copied
rather than linked, so a wrapper script that writes beside itself writes into
the copy; anything larger than 4 MB stays a link.

Only the project's own sources are measured: modules resolved as jars, Ivy's
included, are not instrumented. Code that is not Java or Kotlin — XSLT,
sitemaps, scripts run by the JVM — is outside what the figure covers.

```sh
npx supercov -- ant test
npx supercov -- ../../../run-single-test.sh . ALL
```

## PHP

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| PHPUnit 8 to 13 | Exact per test, each case of a data provider its own | PHP 7.4 or newer, 64-bit | Infection's mutants |
| Pest 1 to 5 | Exact per test, under the names Pest gives them | — | Infection's mutants |
| ParaTest 6 and 7, `pest --parallel`, `php artisan test --parallel` | Exact per test, in every worker | — | Infection's mutants |
| PHPUnit 8 or 9 as a PHAR, and PHPUnit 10.0 | Aggregate: its coverage counts run-wide | — | No |
| Codeception, Behat, PHPSpec, Kahlan, Nette Tester, or a script of your own | Aggregate | — | No |

Supercov writes its probes into an isolated copy of the project and runs your
own command there. It needs neither Xdebug nor PCOV and changes no setting of
PHP's, of PHPUnit's or of Composer's.

A test is credited with what it ran, its `setUp` and `tearDown` included, and
with what the PHP processes it started ran: a script it runs, a test PHPUnit
puts in a process of its own, a fork. `setUpBeforeClass` is a set-up of its
own. What runs outside every test counts for the run and for no test: the
bootstrap file, code at the top of a test file, and data providers, which
PHPUnit calls before the first test. A PHPUnit group is a tag, so
`--tag slow` picks the tests of `#[Group('slow')]`. A test PHPUnit tries again
(`#[Retry]`, `--retry`) is its last attempt: what a failed one ran proves
nothing and is left out.

What counts as source is what the project says. The directories and files
`phpunit.xml` includes as source come first (`<source>`; `<coverage>` and
`<filter>` in older ones), less what it excludes. Without them it is what
`composer.json` autoloads, `autoload-dev` left out, and without either every
PHP file outside the tests. What Composer installed, Blade templates and
compiled caches (`var/cache`, `storage/framework`, `bootstrap/cache`) are
never source. `SUPERCOV_SOURCE_ROOTS` names it another way.

Every statement, function, branch and decision is measured: `if` and loops,
`?:`, `??`, `??=` and `?->`, each `case` and each arm of a `match`, each
`catch`, and `&&`, `||`, `and` and `or`, whether they are a condition, give a
value or guard a statement (`$file or die()`). A few places allow no probe.
They are left as they are, and the run names each: whether a `try` completed
in a function that returns by reference, an arrow function that does (`fn&`),
and a `?->` inside a string.

Measuring costs less than PHPUnit's own line coverage does, on suites that
take a second or two (4 CPUs, PHP 8.5, medians of five, 2026-12-27; how many
times as long as the plain suite each takes):

| Project | PHPUnit with PCOV | PHPUnit with Xdebug | Supercov |
| --- | ---: | ---: | ---: |
| guzzle/psr7 | 3.2x | 8.3x | 1.6x |
| nikic/PHP-Parser | 7.8x | | 1.8x |
| laravel/pennant | 1.9x | | 1.1x |

Composer's scripts are followed, so `composer test` works as it does for you.
Static analysers and formatters in the same script (PHPStan, Psalm, Rector,
PHP-CS-Fixer, Pint and others in `vendor/bin`) read and fix the project's own
files, not the copy with probes. Name another one in `SUPERCOV_SOURCE_TOOLS`.

A few things to know:

- Run `composer install` before the measured command, not as part of it: it
  writes the autoloader anew, and Supercov's runtime is loaded from there.
  `simple-phpunit` installs its PHPUnit the first time it runs; let it do that
  once before you measure.
- In Docker, Laravel Sail or DDEV, run Supercov inside the container, where
  PHP is.
- Leave out Pest's `--tia`: a test it takes from its cache runs nothing, so
  there is nothing to measure.
- A test that compares the project's source as text sees the probes, unless a
  Composer package it uses reads the file for it (Pest's architecture tests
  do), which gets the text as written.
- A process that a signal kills cannot say what it ran since the last test
  ended. The run says how many there were and during which tests; see
  [Troubleshooting](troubleshooting.md#gaps-shows-a-measurement-limit).

```sh
npx supercov -- vendor/bin/phpunit
npx supercov -- vendor/bin/pest
npx supercov -- php artisan test
npx supercov -- composer test
npx supercov mutants -- vendor/bin/phpunit
```

## C#

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| xUnit 2, 3 and 4 | Exact per test, each row of a theory its own | .NET 8 SDK or newer | Yes, on .NET 5 or later |
| NUnit 3 to 5 | Exact per test, each case its own | — | Yes, on .NET 5 or later |
| MSTest 2 to 4 | Exact per test, each row of data its own | — | Yes, on .NET 5 or later |
| TUnit, another framework, or a program of your own | Aggregate: its coverage counts run-wide | — | No |

Supercov runs your own command in an isolated copy of the project, and
compiles the C# there in the compiler's place: the same sources and options,
with probes in your own code. It adds no package and changes no file of yours.
What it compiles with is the compiler of the SDK your project uses, so every C#
that SDK knows is measured, source generators' work beside it. The first run
of a project builds Supercov's own part with that compiler, in a few seconds;
later runs find it, and compile only what you changed since the last one.

A test is credited with what it ran, on any thread and after every `await`, so
tests that run at the same time keep their coverage apart. The constructor and
`Dispose` of a test's class, `[SetUp]` and `[TestInitialize]` belong to each
test. What runs once for several tests, such as a fixture of a class, is a
set-up of its own, and what runs outside every test counts for the run and for
no test. A request to ASP.NET Core's `TestServer` (`WebApplicationFactory`) is
handled in the name of the test that sent it.

Every method, accessor, lambda and statement is measured, and every branch
and decision: `if`, loops and `?:`; `&&` and `||` as a value; each `case`,
each arm of a `switch` expression and its `when`; `??`, `??=` and `?.`. The
value of an arm is a statement too, so an arm on a line of its own is a line
that is covered or not. A pattern that declares a variable
(`value is string s && s.Length > 2`) is a condition like any other. A few
places allow no probe. They are left as they are, and the run names each: a
lambda that is data for a query provider (an expression tree), a condition
whose operands are no `bool`, and one of `dynamic`.

A library built for several frameworks is compiled for each, and its code is
counted once: covered where a test of any of them reached it.

How many times as long as the plain `dotnet test` each takes (4 CPUs, .NET 9
and 10, medians of three, 2026-12-27), run again as it is, and after an edit of
one source file:

| Project | coverlet, again | Supercov, again | coverlet, after an edit | Supercov, after an edit |
| --- | ---: | ---: | ---: | ---: |
| GuardClauses | 1.14x | 1.04x | 1.10x | 1.30x |
| FluentValidation | 1.30x | 1.04x | 1.29x | 1.23x |
| MediatR | 1.04x | 1.09x | 1.07x | 1.19x |
| MoreLINQ | 2.39x | 1.14x | 1.97x | 1.37x |

What an edit costs more is the start of Supercov's part, a second or two: it
ends with each run, where the SDK's own compiler stays for the next build.
MediatR is compiled each time, edited or not. coverlet and Supercov say the
same of every line that both measure in these four.

A few things to know:

- F#, Visual Basic, Razor views and components, and .NET Framework's own
  MSBuild (`msbuild.exe`) are not measured. Such projects build as ever beside
  the C# ones.
- Code marked `[ExcludeFromCodeCoverage]`, and what a source generator or a
  tool wrote (`*.g.cs`, `*.Designer.cs`), is left out.
- The measured build runs no analyzers and prints no warnings: your own build
  does. A project that treats warnings as errors and has some passes here.
- With `--no-build` or `--no-restore` Supercov builds or restores the same
  target in the copy first, as nothing is built there yet.
- `dotnet test` is measured through VSTest and, where your `global.json` says
  so, through Microsoft's own testing platform.
- A test that MSTest ignores is not in the list of tests: it tells no one of
  it. xUnit's and NUnit's are there, as skipped.
- A test that reads a method's compiled code, and does not only run it, sees
  the probes in it, and may fail.
- What a program that a test starts ran counts for the run, and for no test.
- In Docker, run Supercov inside the container that has the SDK.

```sh
npx supercov -- dotnet test
npx supercov -- dotnet test tests/Shop.Tests -c Release --filter Category=unit
npx supercov -- dotnet vstest tests/Shop.Tests/bin/Release/net8.0/Shop.Tests.dll
```

## Dart and Flutter

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| `dart test` | Exact per test | Dart 3.0 or newer | Yes |
| `flutter test`, widget tests included | Exact per test | Flutter 3.10 or newer | Yes |
| `melos run test`, `very_good test`, `build_runner test` | Exact per test, in the tests they start | — | Yes |
| A Dart program of your own | Aggregate: its coverage counts run-wide | — | No: it has no tests to run |
| Tests in a browser or on a device | Not measured yet | — | Not yet |

Supercov writes its probes into an isolated copy of the project and runs your
own command there. Your `pubspec.yaml` stays as it is, no package is added,
and no line moves: a stack trace names the lines you wrote, though the column
on a line can differ.

A test is credited with what it ran, its `setUp` and `tearDown` and the code
after each `await` included, and with what the isolates and the Dart programs
it started ran. `setUpAll` and `tearDownAll` are set-ups of their own. What
runs outside every test counts for the run and for no test. A tag stays a tag,
so `--tag slow` picks the tests with `tags: 'slow'`. A test that is tried again
(`retry:`) is its last attempt: what a failed one ran proves nothing.

What counts as source is the Dart in the `lib`, `bin` and `web` of each
package. Generated files are left out: those named as generators name them
(`.g.dart`, `.freezed.dart` and others), those that say so at their top, and
what `flutter gen-l10n` writes.
A package inside yours counts too when it has tests, when another package
depends on it by its path, or when yours is a workspace; to measure less, name
what you want in `SUPERCOV_SOURCE_ROOTS`.

Every statement, function, branch and decision is measured: `if` and loops,
also in a list, `?:`, `??`, `??=` and `?.`, each `case` and its `when`, each
`catch`, and `&&` and `||` wherever they stand. Constants are not, as they are
worked out before the program runs.

A few places are not counted, because a probe there would keep the code from
compiling or change what it does: a `??` or `?.` on something other than a
local variable where Dart learns from it that the value is not null, `..a ??= b`
in a cascade, `?x` in a list, and an `if (x case …)` without `else` in one. Two
others are named in the run as measurement limits: a `const` constructor that
branches, and a decision of more than 24 conditions, which keeps its outcome
and has no MC/DC.

What it costs, in seconds, beside the same command alone and with Dart's own
`--coverage`: each project on one GitHub `ubuntu-latest` runner, everything
compiled once before, 2026-12-26:

| Project | Alone | Supercov | `--coverage` |
| --- | ---: | ---: | ---: |
| bloc | 4.6 | 4.7 | 4.9 |
| shelf | 2.1 | 2.3 | 3.1 |
| riverpod | 12.1 | 14.7 | 17.4 |
| petitparser | 9.9 | 11.2 | 16.4 |
| yaml | 4.9 | 7.1 | 5.7 |
| markdown | 4.4 | 5.9 | 5.7 |
| flutter_bloc | 7.2 | 7.8 | 10.7 |
| fl_chart | 22.7 | 24.2 | 42.0 |
| go_router | 31.5 | 33.4 | 42.1 |

Of 23 projects timed this way, yaml and markdown are the two where
`--coverage` is quicker: they spend their time in tight loops of small
statements. Of the 16,092 lines both count in flutter_riverpod, flutter-quill
and flame, 37 differ, where a call was skipped or a closure was made and never
called.

A few things to know:

- Run `dart pub get` or `flutter pub get` once before you measure. Without it
  the copy resolves the packages itself, in every run.
- `// coverage:ignore-line` and its siblings are not read: the lines they stand
  at are reported like any other.
- A file for a Dart older than 2.12, before null safety, is not measured, and
  the run names it.
- A test that ends its process (`exit()`) keeps the ones after it from running.
  The run says that it is not complete.

```sh
npx supercov -- dart test
npx supercov -- flutter test
```

## Swift

| Runner | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| Swift Testing, with `swift test` | Exact per test, tests that run at the same time included | Swift 6.2 or newer | Yes |
| XCTest, with `swift test` | Exact per test, `--parallel` included | Swift 6.2 or newer | Yes |
| A program of a package, with `swift run` | Aggregate: its coverage counts run-wide | Swift 6.2 or newer | No: it has no tests to run |
| Swift Testing and XCTest, with `xcodebuild test` | Exact per test, tests that run at the same time included | Xcode 26.3 or newer; the Mac and simulators | Yes |

Swift is measured on Linux and macOS, and not on Windows yet.

Supercov writes its probes into an isolated copy of the package and runs your
own command there. Your `Package.swift` stays as it is, nothing has to be
installed, and no line moves: a failure and a crash name the lines you wrote.
The copy keeps what it built, so the next run compiles only what you changed.
The first run also builds the tool that writes the probes, once for each Swift
you use. For that it keeps about 1 MB in your cache directory (`~/.cache/supercov`,
or `~/Library/Caches/supercov` on a Mac), which you can delete at any time.

A test is credited with what it ran and what the tasks it started ran, its
`setUp`, `init` and `tearDown` included. Each argument of a parameterized test
counts for that test. What code hands to another thread or to a dispatch queue
counts for the run and for no test. So does a program that a test starts on
macOS, and a Swift Testing exit test there; on Linux both are credited to the
test. A tag of Swift Testing stays a tag, so `--tag slow` picks the tests with
`.tags(.slow)`, from Swift 6.3 on: 6.2 tells nobody of a test's tags.

What counts as source is the Swift of the targets the package describes, tests
excluded. The C, C++ and Objective-C in a package is not measured, nor are
packages it depends on, those beside it on disk included. What `#if` leaves out
on the system you run on is not there to measure.

Every statement, function, branch and decision is measured: `if`, `guard`,
`while` and `repeat` with each of their conditions, optional bindings among
them, `where`, `?:`, `??`, the cases of a `switch`, whether a `for` had anything
to go through, and `&&` and `||` wherever they stand. `?.` is not a branch, and
a pattern (`if case`) or `#available` has a branch and no condition for MC/DC.

A decision of more than 24 conditions keeps its outcome and has no MC/DC.

Where the compiler refuses a probe, Supercov takes that probe out, builds again,
and names the place in the run as a measurement limit. Two more places are
limits: a `?:`, `??`, `&&` or `||` in the first value of a property or in a
default argument, where no probe can stand, and code given to a macro. In a
result builder, a SwiftUI `body` for example, a `for` has no branch for having
nothing to go through.

### Xcode projects

`xcodebuild test` is measured with the scheme, destination and settings that
you give it, for the Mac, Mac Catalyst and every simulator. So are
`build-for-testing` and the `test-without-building` after it, in one command of
yours. Supercov asks Xcode what it would build, for that destination, and
measures the Swift of every target of yours in it: apps, frameworks, extensions
and the packages in your project's own directory. Test bundles, `Pods`,
`Carthage` and packages from elsewhere are left out. Your project file is not
touched, and the copy signs what it builds as your project does.

- An app that is kept in the Mac's sandbox gets one more permission in the copy:
  to write to the directory that its coverage goes to.
- Tests on a physical device run and are not measured: an app there cannot write
  to your Mac.
- UI tests start the app as a program of its own, so what they reach counts for
  the run and for no test.
- `archive`, `analyze` and an `xcodebuild` that only builds are not touched.
- `supercov test` does not choose a scheme for you: give it the command.

### Against Swift's own coverage

In the [31 December comparison](https://github.com/supercorp-ai/supercov/actions/runs/52886111730),
each package ran on one four-core Linux runner with Swift 6.4.4. Times are
medians in seconds for plain `swift test`, `swift test --enable-code-coverage`
and Supercov, in that order. Each command ran from a clean build three times,
again nine times and after a source edit three times. Test counts include
all XCTest and Swift Testing bundles. Each command ran the same number of
tests for its package.

For Vapor we used the [last complete comparison](https://github.com/supercorp-ai/supercov/actions/runs/52849448834).
All 45 commands passed. We excluded two later batches in full. An assertion in
SwiftNIO failed once with plain tests and once with Supercov, then twice
with plain tests in the [second batch](https://github.com/supercorp-ai/supercov/actions/runs/52896492156).
Supercov's line counts matched across all 191 files in all three exports.

| Package | Tests | First run | Run again | After an edit |
| --- | ---: | ---: | ---: | ---: |
| swift-log | 187 | 12.6 / 11.8 / 15.6 | 1.3 / 1.4 / 0.6 | 8.1 / 7.7 / 8.3 |
| swift-algorithms | 224 | 11.8 / 14.0 / 13.5 | 5.3 / 5.7 / 2.5 | 9.5 / 10.4 / 8.2 |
| swift-argument-parser | 569 | 39.1 / 39.6 / 47.1 | 3.8 / 4.0 / 4.4 | 29.2 / 28.1 / 29.8 |
| Vapor | 660 | 262.2 / 281.6 / 284.8 | 11.1 / 21.9 / 12.3 | 57.9 / 70.4 / 50.3 |
| swift-collections | 949 | 236.8 / 240.5 / 259.0 | 207.1 / 209.0 / 213.6 | 220.4 / 224.1 / 231.6 |

Supercov also records branches, MC/DC and which tests reached each line.
In the first round, both tools reported 30,431 lines across 718 files.
They agreed on whether 30,259 of those lines ran (99.4%).
The comparison leaves out lines that only one tool reports. Nine files
appeared only in LLVM's report, including six examples, a snippet,
a conditional invariant check and Vapor's compiler plugin.

For example, LLVM can count an entire `else { return nil }` line when the
test only reached the end of the preceding branch. Supercov counts the
return when it runs. Processes that exit early, programs started by the
tests and tests that use random input can also give different results.

We put markers inside the disputed statements in swift-algorithms (15),
swift-argument-parser (24) and Vapor (33). All 72 agreed with Supercov
about whether the statement ran. The Argument Parser check used macOS,
which ran 575 tests. The [Vapor check](https://github.com/supercorp-ai/supercov/actions/runs/52864367002)
ran all 660 tests on Linux three times.

In swift-collections the tools differed on 99 lines of code and one line
with only a brace. Random inputs can reach different statements each time.
We [marked the 99 lines](https://github.com/supercorp-ai/supercov/actions/runs/52909449746)
and compared each marker with what Supercov recorded **in the same run**.
Across three runs of 949 tests, 56 markers changed between runs. All 99
matched Supercov every time.

A few things to know:

- `swift test` in a script, a Makefile or `sh -c` is measured too. For a package
  in a directory below the one you run Supercov in, the command has to say
  `swift test` itself.
- A condition given to a function as an `@autoclosure` that never looks at it
  still counts as run.
- On Linux, `swift build` itself crashes now and then in Swift 6.4.0, 6.4.1 and
  6.4.4, with `_dispatch_event_loop_drain` in what it prints, and Supercov then
  publishes no run. [It is Swift's own](https://github.com/swiftlang/swift-build/issues/1786):
  use 6.4.3, or run the command again.
- When a test crashes the process, what it ran until then is kept, and the
  tests after it do not run, as without Supercov.

```sh
npx supercov -- swift test
npx supercov -- swift test --parallel
npx supercov -- swift test --filter ParserTests
npx supercov mutants -- swift test
npx supercov -- xcodebuild test -scheme Shop -destination 'platform=macOS'
npx supercov -- xcodebuild test -scheme Shop -destination 'platform=iOS Simulator,name=iPhone 17'
npx supercov mutants -- xcodebuild test -scheme Shop -destination 'platform=macOS'
```

## Containers, VMs, and remote execution

Supercov can collect from supported processes launched through a container, VM,
or remote executor when it can see the launch boundary, carry the instrumented
workspace into that environment, and receive evidence back.

Mounted workspaces and local child-process launchers are the most direct path.
If an executor hides how code is launched or cannot return evidence, Supercov
reports the missing boundary rather than claiming unseen code was measured.

## If your runner is not listed

For a Node-based runner, try the complete command and inspect the result:

```sh
npx supercov -- npm test
npx supercov runs latest runners
npx supercov runs latest scope
```

Aggregate coverage may already be useful even without exact per-test identity.
If a supported runner appears incomplete, see [Troubleshooting](troubleshooting.md)
and include the exact command and runner output when opening an issue.

## C and C++

| Tests | Attribution | Current requirement | Mutation testing |
| --- | --- | --- | --- |
| GoogleTest 1.8 or newer | Exact per test, each parameter its own | GCC 9, Clang 14, Apple Clang 16 or Visual Studio 2019, or newer | Yes |
| Catch2 2 and 3 | Exact per test case; its sections count together | — | Yes |
| doctest 2.4 or newer | Exact per test case; its subcases count together | — | Yes |
| Boost.Test 1.59 or newer | Exact per test case, each of its types its own, and from 1.62 each of its data | — | Yes |
| CppUTest 3.8 or newer | Exact per test | — | Yes |
| Unity | Exact per test | — | Yes |
| Any other program, or a script, that `ctest` runs | Exact per `ctest` test | CMake 3.16 or newer | Yes |
| Any other program, or a script, that Automake's `make check` runs | Exact per test of `TESTS` | Automake 1.12 or newer | Yes |
| Any other program your command runs | Exact per program | — | Yes |

A program of Qt Test, CppUnit, cmocka, Criterion or Check is one test, or as
many as `ctest` has for it: these frameworks tell nobody which test runs, or
Supercov does not listen to them yet.

Linux, macOS and Windows: there with Visual Studio's `cl`, clang-cl and MinGW's
GCC, through Ninja, `make` or CMake's Visual Studio generator. Visual Studio
builds are of several configurations: name yours as you would without Supercov
(`supercov -- ctest --test-dir build -C Debug`). Its ClangCL toolset is not
measured: use clang-cl with Ninja. MSBuild takes no path of more than 260
characters, and the copy's are longer than your own by about 40 and the name of
the project's folder: in a deep folder with a long name, build with Ninja.

Run the command you test with: `supercov -- ctest --test-dir build`,
`supercov -- ./build/tests/all`, `supercov -- make test`, or a script of your
own. Supercov writes its probes into an isolated copy of the project, builds
that copy with your settings and runs your command there. It changes no build
file, asks for no option, and leaves your build directory as it is.

How the copy is built depends on your command:

- With CMake, the build directory the command names is configured again in the
  copy with everything your own cache says, and built. One you never
  configured is configured with the defaults, so configure it first where the
  tests need an option (`-DBUILD_TESTING=ON`).
- With Meson (`meson test -C build`, `ninja -C build test`), the build directory
  is set up again in the copy with the options and the compiler you gave it.
- A command that builds by itself (`make test`, `cmake -B build && …`) does so
  in the copy. The compiler it calls, `cc`, `g++-14`, `clang++` or what `CC`
  and `CXX` name, is called through Supercov.
- With Autotools, `make check` goes on from what your own build made, in the
  source directory or one beside it, and does not run `configure` again.
  `./configure && make check` as one command works too.
- What CMake's `FetchContent` has downloaded is used again and not measured.
- Precompiled headers are made in the copy as the build makes them, and what
  they hold of the project's is measured.

A second run compiles only what changed since the last.

A test is credited with what it ran, and with what the programs it started
ran. What runs before the first test or after the last, a constructor of a
global included, counts for the run and for no test.

Every statement, function, branch and decision is measured: `if`, loops, `?:`,
each `case`, each `catch`, `&&` and `||`, in templates and headers too. A
function in a header that several files compile is one function. Code the
preprocessor left out (`#ifdef _WIN32` on Linux) is not in the totals, since
no test of this build could reach it.

A few places allow no probe, and the run names each:

- A `consteval` function, and what a macro of the project's hides.
- A `constexpr` function that only a macro says is one. The compiler refuses
  the probe, and Supercov takes that one out and compiles again.
- A file that does not compile with probes at all is compiled as you wrote it.
  What ran in it is not observed, and the run says so.

Not measured yet: C++20 modules, builds that call a compiler by its full path
from a hand-written makefile, and builds by Bazel or a Visual Studio project
that CMake did not make. A test that compares the text of your source files
sees the probes.

What it says agrees with what the compilers' own coverage says. On 24 public
projects built with Clang 22, 80,402 statements have the same answer from both
and 108 another (0.1%), such as those after an exception or in a header that is
compiled in two ways. On 29 built with GCC 15, 89,934 lines are as gcov has them
and 90 are not.

What it costs beside them, in seconds, on 4 CPUs of one machine for each row
(2026-12-27; from nothing once, with nothing to build the median of three;
"gcov" is GCC 13's with gcovr, "Clang's" is the source-based coverage of Clang
18 with `llvm-cov`, both with branches and neither with the tests that ran each
line):

| Project | From nothing: plain | Its tool | Supercov | Nothing to build: plain | Its tool | Supercov |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| fmt, gcov | 43.2 | 51.1 | 46.5 | 0.24 | 6.42 | 0.47 |
| yaml-cpp, gcov | 24.1 | 33.7 | 25.8 | 1.01 | 3.28 | 1.61 |
| CLI11, gcov | 37.0 | 52.0 | 38.3 | 0.30 | 5.54 | 0.55 |
| cJSON, gcov | 2.8 | 3.3 | 4.8 | 0.12 | 1.12 | 0.26 |
| fmt, Clang's | 55.5 | 64.0 | 66.3 | 0.43 | 0.97 | 0.76 |
| yaml-cpp, Clang's | 14.9 | 17.4 | 17.4 | 0.68 | 0.80 | 1.03 |
| CLI11, Clang's | 51.5 | 54.8 | 52.5 | 0.34 | 0.60 | 0.67 |
| cJSON, Clang's | 1.8 | 1.7 | 4.5 | 0.09 | 0.14 | 0.18 |

Where the tests take less than a second, Clang's own coverage can be the
quicker of the two by some tenths of one.

`supercov mutants -- ctest --test-dir build` runs Mull's mutants, and a few
more, in the programs that run built. See [Mutation testing](mutation.md#c-and-c).
