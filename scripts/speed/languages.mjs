// How much longer a public project's tests take under Supercov than without
// it, for one project (SPEED_PROJECT names one of `projects`).
// Plain and each binary of SUPERCOV_BINARIES (`name=path,...`) take turns,
// in an order that turns each round (ABBA). First runs come first, each from
// the project as its setup left it (`asSetUp`); then the same command again
// and again. The project's `.supercov` is kept between those, as an
// agent's loop keeps it, so a compiled language reuses its instrumented build
// as the plain run reuses its own. Each Supercov run writes its answers
// (answers.mjs) so binaries can be compared byte for byte.
import assert from 'node:assert/strict';
import { allPages } from './query-pages.mjs';
import { readArchive } from './archive.mjs';
import { dartResults, dartSaved } from './dart-results.mjs';
import { rustSaved } from './rust-results.mjs';
import { failedCommands, goResults, goSaved, goTopLevel, junitCounts, median, score } from './coverage-score.mjs';
import { compareSamples } from './compare-samples.mjs';
import { spawnSync } from 'node:child_process';
import { appendFileSync, existsSync, globSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { basename, extname, join, resolve } from 'node:path';

// What shows that a native tool measured the run: covered code, in a report
// the run wrote (`file`, removed before it) or in what it printed. A project
// can keep a tool from attaching without a word, as gson's own `argLine` kept
// JaCoCo's agent, and an unmeasured run then stood as the tool's time.
const reports = {
  rust: { covered: /^TOTAL\s.*\s[1-9][\d.]*%/m },
  python: { covered: /^TOTAL\s.*\s[1-9][\d.]*%/m },
  go: { file: 'cover.out', covered: /^\S+:\S+ \d+ [1-9]\d*$/m },
  ruby: { file: 'coverage/.last_run.json', covered: /"line":\s*[1-9]/ },
  // gcovr's table, and that of llvm-cov.
  cpp: { covered: /^TOTAL\s.*\s[1-9][\d.]*%/m },
  // PHPUnit's summary.
  php: { covered: /^\s*Lines:\s+[1-9]/m },
  // coverlet's report, from its first line.
  csharp: { covered: /<coverage line-rate="(?:1|0\.\d*[1-9])/ },
  // The report `dart test` writes, and the one `swift test` does.
  dart: { file: 'coverage/lcov.info', covered: /^DA:\d+,[1-9]/m },
  swift: { covered: /"covered":[1-9]/ },
  // Istanbul's, V8's and Node's own table.
  js: { covered: /^\W*all files\s*\|\s*[1-9]/im },
  // The fifth column is the instructions covered.
  jvm: { file: 'target/site/jacoco/jacoco.csv', covered: /^(?:[^,\n]*,){4}[1-9]/m },
};

// A function of its own at the end of one source file (`edit`), another each
// round: an edit that compiles anywhere and that no test reaches. Java's goes
// into the file's class: gson builds with warnings as errors, a second class
// in a file among them.
const edits = {
  rust: (round) => `\n#[allow(dead_code)]\nfn supercov_edited() -> u32 {\n    ${round}\n}\n`,
  python: (round) => `\n\ndef supercov_edited():\n    return ${round}\n`,
  go: (round) => `\nfunc supercovEdited() int { return ${round} }\n`,
  ruby: (round) => `\nmodule SupercovEdited\n  def self.value\n    ${round}\n  end\nend\n`,
  php: (round) => `\nfunction supercov_edited(): int\n{\n    return ${round};\n}\n`,
  // Inline: a header is part of many files.
  cpp: (round) => `\ninline int supercov_edited() {\n  return ${round};\n}\n`,
  c: (round) => `\nint supercov_edited(void);\nint supercov_edited(void) {\n  return ${round};\n}\n`,
  csharp: (round) => `\nstatic class SupercovEdited\n{\n    internal static int Value() => ${round};\n}\n`,
  dart: (round) => `\nint supercovEdited() => ${round};\n`,
  swift: (round) => `\nfunc supercovEdited() -> Int { ${round} }\n`,
  js: (round) => `\nfunction supercovEdited() {\n  return ${round};\n}\n`,
  jvm: (round) => `\n  static int supercovEdited() {\n    return ${round};\n  }\n`,
  // Exported: a compiler told to refuse unused functions does.
  typescript: (round) => `\nexport function supercovEdited(): number {\n  return ${round};\n}\n`,
  kotlin: (round) => `\ninternal fun supercovEdited(): Int = ${round}\n`,
};

// No two runs of this script make the same edit: a build cache that outlives
// one, as setup-go's did, otherwise has it compiled already, and the "edited"
// run times an unchanged one.
const firstEdit = (Math.floor(Date.now() / 1000) % 1_000_000) * 1000;

const editedText = (language, file, text, round) => {
  const kind = { '.c': 'c', '.kt': 'kotlin', '.ts': 'typescript' }[extname(file)] ?? language;
  const at = kind === 'jvm' ? text.lastIndexOf('}') : text.length;
  return text.slice(0, at) + edits[kind](firstEdit + round) + text.slice(at);
};

// SimpleCov around a whole command, with branches.
const simplecov = '(grep -q simplecov Gemfile || echo \'gem "simplecov", "1.4.0"\' >> Gemfile) && bundle install --quiet && printf \'require "bundler/setup"\\nrequire "simplecov"\\nSimpleCov.start { enable_coverage :branch }\\n\' > .simplecov-start.rb';

// PHPUnit starts another PHP for isolated tests. It inherits the scan
// directory, but not the parent interpreter's -d options. Only the native
// command and its children should load the coverage extension.
const phpunit = (settings) => ({
  nativeSetup: `mkdir -p .coverage-driver && printf '%s\\n' ${settings.join(' ')} > .coverage-driver/coverage.ini`,
  native: 'PHP_INI_SCAN_DIR="${PHP_INI_SCAN_DIR-}:$PWD/.coverage-driver" php vendor/bin/phpunit --colors=never --coverage-text',
});
const pcov = (source) => phpunit(['extension=pcov.so', 'pcov.enabled=1', `pcov.directory=${source}`]);
const xdebug = phpunit(['zend_extension=xdebug.so', 'xdebug.mode=coverage']);

// A project of CMake, built again and tested by one command, as whoever
// edits it does. Its own tool is a build with the compiler's coverage on, in
// a build directory of its own: gcov through gcovr with GCC, llvm-cov with
// Clang, neither with MC/DC, which GCC has from version 14 on.
const cmake = ({ options = '', source, programs, ...rest }) => {
  const both = (compiler, flags) => `cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug -DCMAKE_POLICY_VERSION_MINIMUM=3.5 ${compiler} -DCMAKE_C_FLAGS="${flags}" -DCMAKE_CXX_FLAGS="${flags}" ${options}`;
  const test = 'sh -c "cmake --build build -j4 && ctest --test-dir build -j4"';
  const gcc = '-DCMAKE_C_COMPILER=gcc-13 -DCMAKE_CXX_COMPILER=g++-13';
  const clang = '-DCMAKE_C_COMPILER=clang-18 -DCMAKE_CXX_COMPILER=clang++-18';
  const filters = source.map((path) => `--filter '${path}'`).join(' ');
  return {
    gcc: {
      ...rest, test,
      setup: both(gcc, ''),
      configure: `rm -r build && ${both(gcc, '')}`,
      nativeConfigure: `rm -r build && ${both(gcc, '--coverage')}`,
      nativeSetup: `python3 -m venv .venv && .venv/bin/pip install -q gcovr==8.9 && rm -r build && ${both(gcc, '--coverage')}`,
      native: `find build -name '*.gcda' -delete && ${test} && .venv/bin/gcovr -r . --gcov-executable gcov-13 -j 4 --merge-mode-functions=separate ${filters} build`,
    },
    clang: {
      ...rest, test,
      setup: both(clang, ''),
      configure: `rm -r build && ${both(clang, '')}`,
      nativeConfigure: `rm -r build && ${both(clang, '-fprofile-instr-generate -fcoverage-mapping')}`,
      nativeSetup: `rm -r build && ${both(clang, '-fprofile-instr-generate -fcoverage-mapping')}`,
      native: `rm -rf profiles && LLVM_PROFILE_FILE="$PWD/profiles/%p-%m.profraw" ${test} && llvm-profdata-18 merge -sparse -o all.profdata profiles/*.profraw && llvm-cov-18 report -instr-profile=all.profdata $(find build -type f -executable -name '${programs}' -printf '-object %p ')`,
    },
  };
};

const fmt = cmake({
  edit: 'src/os.cc', source: ['include/', 'src/'], programs: '*-test',
  options: '-DFMT_DOC=OFF', repo: 'https://github.com/fmtlib/fmt', ref: '11.0.2',
});
const yaml = cmake({
  edit: 'src/tag.cpp', source: ['include/', 'src/'], programs: 'yaml-cpp-tests',
  options: '-DYAML_CPP_BUILD_TOOLS=OFF -DYAML_CPP_BUILD_TESTS=ON', repo: 'https://github.com/jbeder/yaml-cpp', ref: '0.8.0',
});
const cjson = cmake({
  edit: 'cJSON.c', source: ['cJSON'], programs: '*_test*',
  options: '-DENABLE_CJSON_UTILS=ON', repo: 'https://github.com/DaveGamble/cJSON', ref: 'v1.7.18',
});
// All in headers, so an edit compiles every test again.
const cli11 = cmake({
  edit: 'include/CLI/Version.hpp', source: ['include/'], programs: '*Test',
  options: '-DCLI11_BUILD_EXAMPLES=OFF -DCLI11_BUILD_DOCS=OFF', repo: 'https://github.com/CLIUtils/CLI11', ref: 'v2.4.2',
});

// coverlet as `dotnet test --collect` runs it, and its report's first line.
const coverlet = ({ framework, tests, ...rest }) => {
  const test = `dotnet test ${tests} -f ${framework}`;
  return {
    ...rest, test,
    native: `rm -rf coverlet-results && ${test} --collect "XPlat Code Coverage" --results-directory coverlet-results && grep -h "<coverage " coverlet-results/*/coverage.cobertura.xml`,
    nativeSetup: `dotnet add ${tests} package coverlet.collector --version 10.1.1`,
    setup: `dotnet restore ${tests}`,
    stop: 'dotnet build-server shutdown',
  };
};

// A package of a repository that holds many.
const dart = ({ test = 'dart test', ...rest }) => ({
  ...rest,
  native: `${test} --coverage-path=coverage/lcov.info --branch-coverage`,
  setup: 'dart pub get',
  test,
});

const flutter = (rest) => ({
  ...rest,
  native: 'flutter test --coverage --branch-coverage',
  setup: 'flutter pub get',
  test: 'flutter test',
});

// Its report is among what was built, in a folder named after the machine.
const swift = (rest) => ({
  ...rest,
  native: "swift test --enable-code-coverage && grep -om1 '\"covered\":[1-9]' $(find .build/ -path '*/codecov/*.json') | head -1",
  setup: 'swift package resolve',
  test: 'swift test',
});

const psr7 = {
  edit: 'src/Rfc7230.php',
  ...pcov('src'),
  repo: 'https://github.com/guzzle/psr7', ref: '2.13.9',
  setup: 'COMPOSER_ROOT_VERSION=2.x-dev composer update --no-interaction --no-progress --quiet',
  test: 'vendor/bin/phpunit',
};

const projects = {
  'rust-semver': {
    edit: 'src/lib.rs',
    native: 'cargo llvm-cov',
    compared: 'cargo test --tests',
    repo: 'https://github.com/dtolnay/semver', ref: '1.0.23',
    test: 'cargo test',
  },
  'rust-ripgrep': {
    edit: 'crates/core/main.rs',
    native: 'cargo llvm-cov --workspace',
    compared: 'cargo test --workspace --tests',
    repo: 'https://github.com/BurntSushi/ripgrep', ref: '14.1.1',
    test: 'cargo test --workspace',
  },
  'rust-bytes': {
    edit: 'src/bytes.rs',
    native: 'cargo llvm-cov',
    compared: 'cargo test --tests',
    repo: 'https://github.com/tokio-rs/bytes', ref: 'v1.7.2',
    test: 'cargo test',
  },
  'rust-serde-json': {
    edit: 'src/value/mod.rs',
    native: 'cargo llvm-cov',
    compared: 'cargo test --tests',
    repo: 'https://github.com/serde-rs/json', ref: 'v1.0.128',
    test: 'cargo test',
  },
  'python-click': {
    edit: 'src/click/utils.py',
    native: '.venv/bin/python -m pytest -q -p no:cacheprovider --cov=click --cov-branch',
    nativeSetup: '.venv/bin/pip install -q pytest-cov==7.1.0 coverage==7.18.1',
    repo: 'https://github.com/pallets/click', ref: '8.1.7',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  'python-h11': {
    edit: 'h11/_util.py',
    native: '.venv/bin/python -m pytest -q -p no:cacheprovider --cov=h11 --cov-branch',
    nativeSetup: '.venv/bin/pip install -q pytest-cov==7.1.0 coverage==7.18.1',
    repo: 'https://github.com/python-hyper/h11', ref: 'v0.14.0',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  'go-cobra': {
    edit: 'command.go',
    native: 'go test -count=1 -coverprofile=cover.out ./...',
    repo: 'https://github.com/spf13/cobra', ref: 'v1.8.1',
    setup: 'go mod download',
    test: 'go test -count=1 ./...',
  },
  'go-gin': {
    edit: 'binding/binding.go',
    native: 'go test -count=1 -coverprofile=cover.out ./...',
    repo: 'https://github.com/gin-gonic/gin', ref: 'v1.10.0',
    setup: 'go mod download',
    test: 'go test -count=1 ./...',
  },
  'ruby-rack': {
    // TESTOPTS reaches the combined suite. Rack also starts Minitest
    // directly for each file, where the first request initializes a parser.
    env: { SEED: '1' },
    edit: 'lib/rack/utils.rb',
    native: 'RUBYOPT="-r$PWD/.simplecov-start.rb" bundle exec rake test TESTOPTS=--seed=1',
    nativeSetup: simplecov,
    repo: 'https://github.com/rack/rack', ref: 'v3.2.9',
    setup: 'bundle config set --local path vendor/bundle && bundle install --quiet',
    test: 'bundle exec rake test TESTOPTS=--seed=1',
  },
  'python-jinja': {
    edit: 'src/jinja2/utils.py',
    native: '.venv/bin/python -m pytest -q -p no:cacheprovider --cov=jinja2 --cov-branch',
    nativeSetup: '.venv/bin/pip install -q pytest-cov==7.1.0 coverage==7.18.1',
    repo: 'https://github.com/pallets/jinja', ref: '3.1.4',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3 trio',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  'ruby-liquid': {
    edit: 'lib/liquid/utils.rb',
    native: 'RUBYOPT="-r$PWD/.simplecov-start.rb" bundle exec rake base_test TESTOPTS=--seed=1',
    nativeSetup: simplecov,
    repo: 'https://github.com/Shopify/liquid', ref: 'v5.6.0',
    setup: 'bundle config set --local path vendor/bundle && bundle install --quiet',
    test: 'bundle exec rake base_test TESTOPTS=--seed=1',
  },
  // PCOV, and Xdebug on the same project.
  'php-psr7': psr7,
  'php-psr7-xdebug': { ...psr7, ...xdebug },
  'php-parser': {
    edit: 'lib/PhpParser/Internal/TokenPolyfill.php',
    ...pcov('lib'),
    repo: 'https://github.com/nikic/PHP-Parser', ref: 'v5.10.0',
    setup: 'COMPOSER_ROOT_VERSION=5.x-dev composer update --no-interaction --no-progress --quiet',
    test: 'vendor/bin/phpunit',
  },
  // A Laravel package: each test starts an application. Composer is told the
  // version, which a shallow clone does not say and other packages ask for.
  'php-pennant': {
    edit: 'src/Feature.php',
    ...pcov('src'),
    repo: 'https://github.com/laravel/pennant', ref: 'v1.28.0',
    setup: 'COMPOSER_ROOT_VERSION=1.x-dev composer update --no-interaction --no-progress --quiet',
    test: 'vendor/bin/phpunit',
  },
  'dart-path': dart({
    // io_test changes the process working directory while the map and set
    // tests resolve relative paths. Run all files serially for every tool.
    test: 'dart test -j 1',
    directory: 'pkgs/path', edit: 'lib/src/utils.dart',
    repo: 'https://github.com/dart-lang/core', ref: 'path-v1.9.1',
  }),
  'dart-args': dart({
    directory: 'pkgs/args', edit: 'lib/src/utils.dart',
    repo: 'https://github.com/dart-lang/core', ref: 'args-v2.7.0',
  }),
  'dart-markdown': dart({
    directory: 'pkgs/markdown', edit: 'lib/src/util.dart',
    repo: 'https://github.com/dart-lang/tools', ref: 'markdown-v7.4.0',
  }),
  // Flutter's packages, whose tests `flutter test` runs.
  'dart-flutter-provider': flutter({
    directory: 'packages/provider', edit: 'lib/src/provider.dart',
    repo: 'https://github.com/rrousselGit/provider', ref: 'provider-v6.1.6',
  }),
  'dart-flutter-bloc': flutter({
    directory: 'packages/flutter_bloc', edit: 'lib/src/bloc_provider.dart',
    repo: 'https://github.com/felangel/bloc', ref: 'flutter_bloc-v9.1.4',
  }),
  'dart-flutter-fl-chart': flutter({
    edit: 'lib/src/utils/utils.dart',
    repo: 'https://github.com/imaNNeo/fl_chart', ref: '1.3.2',
  }),
  'swift-rainbow': swift({
    edit: 'Sources/Rainbow.swift',
    repo: 'https://github.com/onevcat/Rainbow', ref: '4.2.2',
  }),
  'swift-log': swift({
    edit: 'Sources/Logging/LogHandler.swift',
    repo: 'https://github.com/apple/swift-log', ref: '1.18.0',
  }),
  'swift-argument-parser': swift({
    edit: 'Sources/ArgumentParser/Parsing/ArgumentSet.swift',
    repo: 'https://github.com/apple/swift-argument-parser', ref: '1.8.2',
  }),
  'cpp-fmt': fmt.gcc,
  'cpp-fmt-clang': fmt.clang,
  'cpp-yaml': yaml.gcc,
  'cpp-yaml-clang': yaml.clang,
  'cpp-cjson': cjson.gcc,
  'cpp-cjson-clang': cjson.clang,
  'cpp-cli11': cli11.gcc,
  'cpp-cli11-clang': cli11.clang,
  // xUnit, and NUnit in MoreLINQ.
  'csharp-guardclauses': coverlet({
    edit: 'src/GuardClauses/Guard.cs', framework: 'net10.0', tests: 'test/GuardClauses.UnitTests/GuardClauses.UnitTests.csproj',
    repo: 'https://github.com/ardalis/GuardClauses', ref: 'v6.0.0',
  }),
  'csharp-fluentvalidation': coverlet({
    edit: 'src/FluentValidation/Internal/MessageFormatter.cs', framework: 'net10.0', tests: 'src/FluentValidation.Tests/FluentValidation.Tests.csproj',
    repo: 'https://github.com/FluentValidation/FluentValidation', ref: '12.2.0',
  }),
  'csharp-mediatr': coverlet({
    edit: 'src/MediatR/Mediator.cs', framework: 'net10.0', tests: 'test/MediatR.Tests/MediatR.Tests.csproj',
    repo: 'https://github.com/LuckyPennySoftware/MediatR', ref: 'v15.0.0',
  }),
  'csharp-morelinq': coverlet({
    edit: 'MoreLinq/MoreEnumerable.cs', framework: 'net9.0', tests: 'MoreLinq.Test/MoreLinq.Test.csproj',
    repo: 'https://github.com/morelinq/MoreLINQ', ref: 'v4.4.0',
  }),
  // One project per runner: Vitest, Jest, node:test and Mocha.
  'js-ufo': {
    edit: 'src/utils.ts',
    native: 'npx vitest run --coverage --coverage.provider=v8 --coverage.reporter=text',
    repo: 'https://github.com/unjs/ufo', ref: 'v1.6.4',
    setup: 'corepack enable && pnpm install --frozen-lockfile',
    test: 'npx vitest run',
  },
  'js-commander-jest': {
    edit: 'lib/help.js',
    native: 'npx jest --coverage --coverageReporters=text',
    repo: 'https://github.com/tj/commander.js', ref: 'v12.1.0',
    setup: 'npm ci --no-audit --no-fund',
    // Its configuration turns Jest's own coverage on for every run.
    test: 'npx jest --coverage=false',
  },
  'js-commander-node': {
    edit: 'lib/help.js',
    native: 'node --test --experimental-test-coverage',
    repo: 'https://github.com/tj/commander.js', ref: 'v15.1.0',
    setup: 'npm ci --no-audit --no-fund',
    test: 'node --test',
  },
  'js-express': {
    edit: 'lib/utils.js',
    native: 'npx nyc --exclude examples --exclude test --exclude benchmarks --reporter=text npm test',
    nativeSetup: 'npm install --no-save --no-audit --no-fund nyc@18.0.0',
    repo: 'https://github.com/expressjs/express', ref: 'v5.1.0',
    // Its tests open thousands of servers. The closed connections of the runs
    // before hold their ports for a minute and slow each search for a free one:
    // the plain suite took 1.8 to 4.5 s. The kernel is told to keep none.
    setup: 'npm install --no-audit --no-fund && sudo sysctl -q -w net.ipv4.tcp_max_tw_buckets=0',
    test: 'npm test',
  },
  // What a JVM project's setup downloads and compiles is there for every first
  // run; what it compiled is cleaned away, since Supercov's copy has none of it.
  'jvm-gson': {
    edit: 'gson/src/main/java/com/google/gson/internal/Primitives.java',
    // Surefire's `argLine` in its POM replaces the one JaCoCo sets, so its
    // agent never started: `@{argLine}` is how a project keeps both.
    nativeSetup: "sed -i 's|<argLine>--illegal-access=deny</argLine>|<argLine>@{argLine} --illegal-access=deny</argLine>|' gson/pom.xml && grep -q '@{argLine}' gson/pom.xml",
    nativeReport: 'gson/target/site/jacoco/jacoco.csv',
    native: 'mvn -q -B org.jacoco:jacoco-maven-plugin:0.8.16:prepare-agent test org.jacoco:jacoco-maven-plugin:0.8.16:report -pl gson',
    repo: 'https://github.com/google/gson', ref: 'gson-parent-2.11.0',
    setup: 'mvn -q -B -DskipTests install -pl gson -am && mvn -q -B test -pl gson && mvn -q -B clean -pl gson',
    test: 'mvn -q -B test -pl gson',
  },
  'jvm-commons-cli': {
    edit: 'src/main/java/org/apache/commons/cli/Util.java',
    // Its parent POM runs JaCoCo in the test phase: plain skips it.
    native: 'mvn -q -B -Drat.skip -Djapicmp.skip -Danimal.sniffer.skip -Dcheckstyle.skip -Dspotbugs.skip -Dpmd.skip -Dcommons.jacoco.version=0.8.16 test org.jacoco:jacoco-maven-plugin:0.8.16:report',
    repo: 'https://github.com/apache/commons-cli', ref: 'rel/commons-cli-1.9.0',
    setup: 'mvn -q -B -Drat.skip -Djapicmp.skip install && mvn -q -B clean',
    test: 'mvn -q -B -Drat.skip -Djapicmp.skip -Danimal.sniffer.skip -Dcheckstyle.skip -Dspotbugs.skip -Dpmd.skip -Djacoco.skip test',
  },

  // The projects above were chosen first and Supercov was made faster on
  // them. Those below show whether that holds for others: other runners,
  // compilers and sizes.
  'js-hono': {
    edit: 'src/utils/url.ts',
    // Its configuration turns V8's coverage on for every run, and has more
    // projects: those of other runtimes, which need a build.
    native: 'npx vitest --run --project main --coverage.reporter=text',
    repo: 'https://github.com/honojs/hono', ref: 'v4.12.10',
    setup: 'npx --yes bun@1.2.20 install --frozen-lockfile',
    test: 'npx vitest --run --project main --coverage.enabled=false',
  },
  'js-vue': {
    edit: 'packages/shared/src/general.ts',
    native: 'npx vitest run --project unit --coverage --coverage.reporter=text',
    repo: 'https://github.com/vuejs/core', ref: 'v3.5.13',
    setup: 'corepack enable && PUPPETEER_SKIP_DOWNLOAD=1 pnpm install --frozen-lockfile',
    test: 'npx vitest run --project unit',
  },
  // Jest through ts-jest, and through SWC with jsdom.
  'js-class-validator': {
    edit: 'src/utils/convert-to-array.util.ts',
    native: 'npx jest --coverage --coverageReporters=text',
    repo: 'https://github.com/typestack/class-validator', ref: 'v0.14.1',
    setup: 'npm ci --no-audit --no-fund',
    test: 'npx jest',
  },
  'js-react-hook-form': {
    edit: 'src/utils/isObject.ts',
    native: 'npx jest --config ./scripts/jest/jest.config.js --coverage --coverageReporters=text',
    repo: 'https://github.com/react-hook-form/react-hook-form', ref: 'v7.54.2',
    // It names no version of pnpm, and its lockfile is one of pnpm 9's.
    setup: 'CYPRESS_INSTALL_BINARY=0 npx --yes pnpm@9.15.4 install --frozen-lockfile',
    test: 'npx jest --config ./scripts/jest/jest.config.js',
  },
  // Mocha with ES modules, and with ts-node.
  'js-markdown-it': {
    edit: 'lib/common/utils.mjs',
    // Its pathological inputs are tests of how long the parser takes, and
    // `test/cjs.js` is one of the built bundle.
    native: 'npx c8 --exclude dist --exclude test --reporter=text mocha --ignore test/pathological.mjs --ignore test/cjs.js',
    nativeSetup: 'npm install --no-save --no-audit --no-fund c8@12.0.0',
    repo: 'https://github.com/markdown-it/markdown-it', ref: '14.1.0',
    setup: 'npm install --no-audit --no-fund',
    test: 'npx mocha --ignore test/pathological.mjs --ignore test/cjs.js',
  },
  'js-nest': {
    edit: 'packages/common/utils/shared.utils.ts',
    // Node 24 takes the types out of TypeScript itself, and refuses the
    // decorators and parameter properties that ts-node compiles.
    env: { NODE_OPTIONS: '--no-experimental-strip-types' },
    // The ignored tests expect the words of an older V8's JSON errors.
    native: 'npx nyc --reporter=text mocha "packages/**/*.spec.ts" --ignore packages/microservices/test/json-socket/message-parsing.spec.ts',
    nativeSetup: 'npm install --no-save --no-audit --no-fund --legacy-peer-deps nyc@18.0.0',
    repo: 'https://github.com/nestjs/nest', ref: 'v10.4.15',
    setup: 'npm ci --no-audit --no-fund',
    test: 'npx mocha "packages/**/*.spec.ts" --ignore packages/microservices/test/json-socket/message-parsing.spec.ts',
  },
  'js-p-queue': {
    edit: 'source/lower-bound.ts',
    native: 'npx c8 --reporter=text ava',
    nativeSetup: 'npm install --no-save --no-audit --no-fund c8@12.0.0',
    repo: 'https://github.com/sindresorhus/p-queue', ref: 'v8.0.1',
    setup: 'npm install --no-audit --no-fund',
    test: 'npx ava',
  },
  'js-semver': {
    edit: 'internal/parse-options.js',
    // The edit adds an uncalled function. Keep tap's coverage report,
    // without requiring that this new function ran.
    native: 'npx tap --no-check-coverage',
    repo: 'https://github.com/npm/node-semver', ref: 'v7.6.3',
    setup: 'npm install --no-audit --no-fund',
    // tap measures every run unless it is told not to.
    test: 'npx tap --no-coverage',
  },
  // node:test through borp, a process for each of 184 files.
  'js-fastify': {
    edit: 'lib/noop-set.js',
    // In a GitHub action its runner reports to GitHub.
    env: { GITHUB_ACTION: '' },
    native: 'npx borp --coverage',
    repo: 'https://github.com/fastify/fastify', ref: 'v5.12.10',
    setup: 'npm install --no-audit --no-fund --ignore-scripts',
    test: 'npx borp',
  },
  'js-elysia': {
    edit: 'src/utils.ts',
    native: 'bun test --coverage ./test',
    repo: 'https://github.com/elysiajs/elysia', ref: '1.4.34',
    setup: 'npm install --global --no-audit --no-fund bun@1.4.4 && bun install --frozen-lockfile',
    test: 'bun test ./test',
  },
  'python-flask': {
    edit: 'src/flask/helpers.py',
    native: '.venv/bin/python -m pytest -q -p no:cacheprovider --cov=flask --cov-branch',
    nativeSetup: '.venv/bin/pip install -q pytest-cov==7.1.0 coverage==7.18.1',
    repo: 'https://github.com/pallets/flask', ref: '3.1.0',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3 asgiref==3.8.1 blinker==1.9.0 click==8.1.8 itsdangerous==2.2.0 jinja2==3.1.5 python-dotenv==1.0.1 werkzeug==3.1.3',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  'python-rich': {
    edit: 'rich/_ratio.py',
    env: { TERM: 'unknown' },
    native: '.venv/bin/python -m pytest -q -p no:cacheprovider --cov=rich --cov-branch',
    nativeSetup: '.venv/bin/pip install -q pytest-cov==7.1.0 coverage==7.18.1',
    repo: 'https://github.com/Textualize/rich', ref: 'v13.9.4',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3 attrs==24.3.0 pygments==2.18.0',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  'python-attrs': {
    edit: 'src/attr/_cmp.py',
    native: '.venv/bin/python -m pytest -q -p no:cacheprovider --cov=attr --cov=attrs --cov-branch',
    nativeSetup: '.venv/bin/pip install -q pytest-cov==7.1.0 coverage==7.18.1',
    repo: 'https://github.com/python-attrs/attrs', ref: '24.3.0',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3 hypothesis==6.122.3 cloudpickle==3.1.0 pympler==1.1',
    test: '.venv/bin/python -m pytest -q -p no:cacheprovider',
  },
  // unittest, without pytest.
  'python-markdown': {
    edit: 'markdown/util.py',
    native: '.venv/bin/python -m coverage run --branch --source=markdown -m unittest discover tests && .venv/bin/python -m coverage report',
    nativeSetup: '.venv/bin/pip install -q coverage==7.18.1',
    repo: 'https://github.com/Python-Markdown/markdown', ref: '3.11.5',
    setup: 'python -m venv .venv && .venv/bin/pip install -q -e . pyyaml==6.0.2',
    test: '.venv/bin/python -m unittest discover tests',
  },
  'go-chi': {
    edit: 'mux.go',
    native: 'go test -count=1 -coverprofile=cover.out ./...',
    repo: 'https://github.com/go-chi/chi', ref: 'v5.1.0',
    setup: 'go mod download',
    test: 'go test -count=1 ./...',
  },
  'go-testify': {
    edit: 'assert/assertions.go',
    native: 'go test -count=1 -coverprofile=cover.out ./...',
    repo: 'https://github.com/stretchr/testify', ref: 'v1.10.0',
    setup: 'go mod download',
    test: 'go test -count=1 ./...',
  },
  'go-zap': {
    edit: 'field.go',
    native: 'go test -count=1 -coverprofile=cover.out ./...',
    repo: 'https://github.com/uber-go/zap', ref: 'v1.27.0',
    setup: 'go mod download',
    test: 'go test -count=1 ./...',
  },
  'go-urfave-cli': {
    edit: 'flag.go',
    native: 'go test -count=1 -coverprofile=cover.out ./...',
    repo: 'https://github.com/urfave/cli', ref: 'v2.27.5',
    setup: 'go mod download',
    test: 'go test -count=1 ./...',
  },
  'rust-url': {
    edit: 'url/src/parser.rs',
    native: 'cargo llvm-cov --package url',
    compared: 'cargo test --package url --tests',
    repo: 'https://github.com/servo/rust-url', ref: 'v2.5.4',
    test: 'cargo test --package url',
  },
  'rust-indexmap': {
    edit: 'src/util.rs',
    native: 'cargo llvm-cov',
    compared: 'cargo test --tests',
    repo: 'https://github.com/indexmap-rs/indexmap', ref: '2.7.0',
    test: 'cargo test',
  },
  'rust-chrono': {
    edit: 'src/weekday.rs',
    native: 'cargo llvm-cov',
    compared: 'cargo test --tests',
    repo: 'https://github.com/chronotope/chrono', ref: 'v0.4.39',
    test: 'cargo test',
  },
  // Most of its tests are QuickCheck's: hot loops.
  'rust-itertools': {
    edit: 'src/size_hint.rs',
    native: 'cargo llvm-cov',
    compared: 'cargo test --tests',
    repo: 'https://github.com/rust-itertools/itertools', ref: 'v0.13.0',
    test: 'cargo test',
  },
  'ruby-i18n': {
    edit: 'lib/i18n/utils.rb',
    // Seed 50 runs the custom interpolation test first. It mutates the
    // patterns array, which an earlier test can leave in use as a hash key.
    native: 'RUBYOPT="-r$PWD/.simplecov-start.rb" bundle exec rake test TESTOPTS=--seed=50',
    nativeSetup: simplecov,
    repo: 'https://github.com/ruby-i18n/i18n', ref: 'v1.15.2',
    setup: 'bundle config set --local path vendor/bundle && bundle install --quiet',
    test: 'bundle exec rake test TESTOPTS=--seed=50',
  },
  'ruby-money': {
    edit: 'lib/money/currency/loader.rb',
    native: 'RUBYOPT="-r$PWD/.simplecov-start.rb" bundle exec rspec --seed 1',
    nativeSetup: simplecov,
    repo: 'https://github.com/RubyMoney/money', ref: 'v7.2.0',
    setup: 'bundle config set --local path vendor/bundle && bundle install --quiet',
    test: 'bundle exec rspec --seed 1',
  },
  'jvm-jsoup': {
    edit: 'src/main/java/org/jsoup/internal/Normalizer.java',
    nativeSetup: "sed -i 's|<argLine>-Xss640k</argLine>|<argLine>@{argLine} -Xss640k</argLine>|' pom.xml && grep -q '@{argLine}' pom.xml",
    native: 'mvn -q -B org.jacoco:jacoco-maven-plugin:0.8.16:prepare-agent test org.jacoco:jacoco-maven-plugin:0.8.16:report',
    repo: 'https://github.com/jhy/jsoup', ref: 'jsoup-1.18.3',
    setup: 'mvn -q -B test && mvn -q -B clean',
    test: 'mvn -q -B test',
  },
  'jvm-commons-csv': {
    edit: 'src/main/java/org/apache/commons/csv/Constants.java',
    native: 'mvn -q -B -Drat.skip -Djapicmp.skip -Danimal.sniffer.skip -Dcheckstyle.skip -Dspotbugs.skip -Dpmd.skip -Dcommons.jacoco.version=0.8.16 test org.jacoco:jacoco-maven-plugin:0.8.16:report',
    repo: 'https://github.com/apache/commons-csv', ref: 'rel/commons-csv-1.12.0',
    setup: 'mvn -q -B -Drat.skip -Djapicmp.skip -Dmaven.javadoc.skip install && mvn -q -B clean',
    test: 'mvn -q -B -Drat.skip -Djapicmp.skip -Danimal.sniffer.skip -Dcheckstyle.skip -Dspotbugs.skip -Dpmd.skip -Djacoco.skip test',
  },
  // Kotlin, built by Gradle, which runs no unchanged test unless its results
  // are taken away.
  'jvm-kotlinpoet': {
    edit: 'kotlinpoet/src/main/java/com/squareup/kotlinpoet/Util.kt',
    native: `./gradlew -q --init-script ${resolve(import.meta.dirname, 'jacoco-init.gradle')} :kotlinpoet:cleanTest :kotlinpoet:test :kotlinpoet:jacocoTestReport`,
    nativeReport: 'kotlinpoet/build/reports/jacoco/test/jacocoTestReport.csv',
    repo: 'https://github.com/square/kotlinpoet', ref: '1.14.2',
    setup: './gradlew -q :kotlinpoet:test && ./gradlew -q clean',
    stop: './gradlew -q --stop',
    test: './gradlew -q :kotlinpoet:cleanTest :kotlinpoet:test',
  },
};

// The other tools that a language's users choose, each on a project that is
// here with the usual one already. `covered` shows that it measured, where it
// says so in its own way.
const another = (of, name, tool) => { projects[`${of}-${name}`] = { ...projects[of], ...tool }; };
const pytest = '-m pytest -q -p no:cacheprovider';
const slipcover = (source) => ({
  covered: /"percent_covered": [1-9]/,
  native: `.venv/bin/python -m slipcover --branch --json --out slipcover.json --source ${source} ${pytest} -W ignore::pytest.PytestAssertRewriteWarning && grep -o '"percent_covered": [1-9][0-9.]*' slipcover.json | tail -1`,
  nativeSetup: '.venv/bin/pip install -q slipcover==1.1.0',
});
another('python-click', 'slipcover', slipcover('src/click'));
another('python-jinja', 'slipcover', slipcover('src/jinja2'));
another('python-rich', 'slipcover', slipcover('rich'));
// What coverage.py does with branches from Python 3.14 on, which the workflow
// gives these.
const sysmon = (source) => ({
  native: `COVERAGE_CORE=sysmon .venv/bin/python ${pytest} --cov=${source} --cov-branch`,
  nativeSetup: '.venv/bin/pip install -q pytest-cov==7.1.0 coverage==7.18.1',
});
another('python-click', 'sysmon', sysmon('click'));
another('python-h11', 'slipcover', slipcover('h11'));
another('python-h11', 'sysmon', sysmon('h11'));
const tarpaulin = (more) => ({
  covered: /^[1-9][\d.]*% coverage/m,
  native: `cargo tarpaulin --engine llvm --skip-clean --tests ${more}`,
});
another('rust-semver', 'tarpaulin', tarpaulin(''));
another('rust-url', 'tarpaulin', tarpaulin('--package url'));
const microsoft = ({ test }) => ({
  native: `rm -rf own-results && ${test} --collect "Code Coverage;Format=cobertura" --results-directory own-results && grep -rh --include='*.xml' "<coverage " own-results`,
  // The one a project's tests bring can be from before it was for Linux.
  nativeSetup: `dotnet add ${test.split(' ')[2]} package Microsoft.CodeCoverage --version 18.13.0`,
});
another('csharp-guardclauses', 'microsoft', microsoft(projects['csharp-guardclauses']));
another('csharp-mediatr', 'microsoft', microsoft(projects['csharp-mediatr']));
another('csharp-fluentvalidation', 'microsoft', microsoft(projects['csharp-fluentvalidation']));
// The code that has its source here, and not the tests: what coverlet
// measures. A build that writes no real paths into its symbols (`CI`) has none
// here, and `only` names its library instead.
const altcover = ({ test }, { version = '9.1.2', key, only } = {}) => {
  const [, , tests] = test.split(' ');
  const report = 'altcover-report.xml';
  return {
    covered: /<Summary [^>]*visitedSequencePoints="[1-9]/,
    native: `find . -name '${report.replace('.xml', '*.xml')}' -delete && ${test} -p:AltCover=true -p:AltCoverForce=true ${only ? `"-p:AltCoverAssemblyFilter=^(?!${only})"` : '-p:AltCoverLocalSource=true'} "-p:AltCoverAssemblyExcludeFilter=Tests?$" -p:AltCoverReport="$PWD/${report}"${key ? ` -p:AltCoverStrongNameKey="$PWD/${key}"` : ''} && cat altcover-report*.xml | grep -om1 '<Summary [^>]*>'`,
    nativeSetup: `dotnet add ${tests} package AltCover --version ${version}`,
  };
};
another('csharp-guardclauses', 'altcover', altcover(projects['csharp-guardclauses']));
// Signed, and the tests see its internals by that key.
another('csharp-mediatr', 'altcover', altcover(projects['csharp-mediatr'], { key: 'MediatR.snk', only: 'MediatR' }));
another('csharp-fluentvalidation', 'altcover', altcover(projects['csharp-fluentvalidation']));
// Its global.json asks for .NET 9's SDK, which AltCover 9 does not run on.
another('csharp-morelinq', 'altcover', altcover(projects['csharp-morelinq'], { version: '8.9.3', only: 'MoreLinq' }));
// OpenClover rewrites the sources before they are compiled, and reports after
// the tests, both in the one command.
const openclover = ({ test }) => {
  const goal = (name) => `org.openclover:clover-maven-plugin:5.1.1:${name}`;
  return {
    covered: /<metrics [^>]*coveredelements="[1-9]/,
    native: test.replace(/ test\b/, ` ${goal('setup')} test ${goal('clover')}`),
    nativeReport: 'target/site/clover/clover.xml',
    nativeSetup: undefined,
  };
};
// It cannot read jsoup's sources ("unexpected token: private"), and gson's
// compiler checks refuse what it writes into gson's.
another('jvm-commons-cli', 'openclover', openclover(projects['jvm-commons-cli']));
another('jvm-commons-csv', 'openclover', openclover(projects['jvm-commons-csv']));
another('jvm-kotlinpoet', 'kover', {
  covered: /<counter [^>]*covered="[1-9]/,
  native: `./gradlew -q --init-script ${resolve(import.meta.dirname, 'kover-init.gradle')} :kotlinpoet:cleanTest :kotlinpoet:test :kotlinpoet:koverXmlReport`,
  nativeReport: 'kotlinpoet/build/reports/kover/report.xml',
});
another('js-ufo', 'istanbul', {
  native: 'npx vitest run --coverage --coverage.provider=istanbul --coverage.reporter=text',
  nativeSetup: 'pnpm add -D @vitest/coverage-istanbul@$(node -p "require(\'vitest/package.json\').version")',
});
another('js-commander-jest', 'v8', { native: 'npx jest --coverage --coverageProvider=v8 --coverageReporters=text' });
// SimpleCov as it is without being asked for branches.
const linesOnly = { nativeSetup: simplecov.replace(' { enable_coverage :branch }', '') };
another('ruby-rack', 'lines', linesOnly);
another('ruby-liquid', 'lines', linesOnly);

// The workflow asks which projects there are.
if (process.argv[2] === '--projects') {
  console.log(Object.keys(projects).join('\n'));
  process.exit();
}

const name = process.env.SPEED_PROJECT;
const project = projects[name];
// `cargo llvm-cov` leaves doctests out, which `cargo test` runs: beside it,
// plain and Supercov run the tests it does (`compared`).
if (process.env.SPEED_NATIVE === '1' && project?.compared) project.test = project.compared;
// Cargo downloads what a first build needs; that is no part of its time.
if (name?.startsWith('rust-')) project.setup = 'cargo fetch';
assert.ok(project, `SPEED_PROJECT names no project: ${name}`);
// SPEED_ARGS gives a variant flags of its own, by label (`{"lines":
// "--metric lines"}`): one binary measured two ways is two variants.
const variantArgs = JSON.parse(process.env.SPEED_ARGS || '{}');
const binaries = (process.env.SUPERCOV_BINARIES ?? '').split(',').filter(Boolean).map((entry) => {
  const [label, path] = entry.split('=');
  return { label, path: resolve(path), args: variantArgs[label] ?? '' };
});
const rounds = projects[process.env.SPEED_PROJECT]?.rounds ?? Number(process.env.SPEED_ROUNDS ?? 2);
const output = resolve(process.env.SPEED_OUTPUT ?? 'speed-languages');
mkdirSync(join(output, 'logs'), { recursive: true });
mkdirSync(join(output, 'answers'), { recursive: true });
const answers = resolve(import.meta.dirname, 'answers.mjs');

function shell(cwd, command, label, mayFail = false) {
  // What an earlier command wrote reaches the disk before this one's time
  // begins. Supercov waits for the disk as it saves a run, and in every other
  // round it came right after the other tool: with that one's build still
  // being written, serde_json took 0.25 to 0.54 s, and 0.16 in the others.
  spawnSync('sync');
  const started = process.hrtime.bigint();
  const result = spawnSync('bash', ['-c', command], {
    cwd, encoding: 'utf8', timeout: 3_600_000, maxBuffer: 1 << 30,
    // SUPERCOV_PHASE_TIMING=1 of the caller's says where a run's time goes
    // in its log. It is no part of what is compared: with it on, each Node
    // process says a line of its own as it ends.
    env: { ...process.env, CI: 'true', ...project.env },
  });
  const seconds = Number(process.hrtime.bigint() - started) / 1e9;
  writeFileSync(join(output, 'logs', `${label}.log`), `$ ${command}\nexit ${result.status}\n${result.stdout}${result.stderr}`);
  const run = { seconds, status: result.status, stdout: result.stdout, text: result.stdout + result.stderr };
  if (!mayFail) checkExit(run, label);
  return run;
}

function checkExit(run, label) {
  assert.equal(run.status, 0, `${label} failed (exit ${run.status}): see logs/${label}.log\n${run.text.slice(-3000)}`);
}

// Setups download from registries that fail now and then (Maven
// Central's artifact descriptors, rubygems); a step that downloads is tried
// three times, a minute apart, before the leg fails. Timed steps are not.
function downloading(cwd, command, label) {
  for (let attempt = 1; ; attempt += 1) {
    const result = shell(cwd, command, attempt === 1 ? label : `${label}-retry-${attempt}`, attempt < 3);
    if (result.status === 0) return result;
    console.log(`${label} failed (exit ${result.status}); retrying in 60 s`);
    spawnSync('sleep', ['60']);
  }
}

// Each binary measures its own clone, so one's cache never serves another.
// A path two characters longer can wrap a traceback in Rich, exercising
// different branches in the same test. Pad the prefix, keeping labels distinct.
const withNative = process.env.SPEED_NATIVE === '1' && project.native;
const labels = ['plain', ...(withNative ? ['native'] : []), ...binaries.map(({ label }) => label)];
assert.equal(new Set(labels).size, labels.length, 'each variant needs its own checkout');
const width = Math.max(...labels.map((label) => label.length));
const rootOf = (label) => resolve(output, '..', `project${'_'.repeat(width - label.length)}-${label}`);
function clone(label) {
  const root = rootOf(label);
  const dir = join(root, project.directory ?? '');
  if (!existsSync(dir)) {
    shell(resolve(output, '..'), `git clone -q --depth 1 --branch ${project.ref} ${project.repo} ${root}`, `clone-${label}`);
    if (project.setup) downloading(dir, project.setup, `setup-${label}`);
    if (label === 'native' && project.nativeSetup) downloading(dir, project.nativeSetup, `setup-native-${label}`);
  }
  return dir;
}

function newestRun(dir) {
  const runs = join(dir, '.supercov', 'runs');
  if (!existsSync(runs)) return undefined;
  const entries = readdirSync(runs).filter((entry) => statSync(join(runs, entry)).isDirectory());
  entries.sort((a, b) => statSync(join(runs, b)).mtimeMs - statSync(join(runs, a)).mtimeMs);
  return entries[0];
}

function findTimings(value) {
  if (!value || typeof value !== 'object') return undefined;
  if (value.timings && typeof value.timings === 'object' && 'testCommandMs' in value.timings) return value.timings;
  for (const child of Object.values(value)) {
    const found = findTimings(child);
    if (found) return found;
  }
  return undefined;
}

function runTimings(dir, run) {
  const runDir = join(dir, '.supercov', 'runs', run);
  for (const file of readdirSync(runDir).filter((entry) => entry.endsWith('.json'))) {
    try {
      const found = findTimings(JSON.parse(readFileSync(join(runDir, file), 'utf8')));
      if (found) return found;
    } catch {}
  }
  return undefined;
}

const samples = join(output, 'samples.jsonl');
function record(sample) {
  appendFileSync(samples, `${JSON.stringify(sample)}\n`);
  console.log(JSON.stringify(sample));
}

// SPEED_NATIVE=1 adds the language's own coverage tool (`native`), run as its
// users run it, with branch coverage where it has it, in a clone of its own.
const native = withNative ? clone('native') : undefined;
const plainDir = clone('plain');
const dirs = Object.fromEntries(binaries.map(({ label }) => [label, clone(label)]));

// What a command leaves outside the clone: the caches that Go, Clang, SwiftPM
// and Supercov keep for the user, what Gradle made of its build scripts, and
// what Jest keeps in the temporary directory. Only on a machine that is the
// job's own: on another they are other programs' too.
const isOwn = process.env.GITHUB_ACTIONS === 'true';
const userCaches = isOwn ? ['.cache', '.gradle', '.kotlin'].map((directory) => join(homedir(), directory)) : [];
const temporary = isOwn ? tmpdir() : undefined;
const kept = resolve(output, '..', 'as-set-up');
const same = (from, to) => {
  for (const directory of [from, to]) mkdirSync(directory, { recursive: true });
  // What Gradle downloaded stays: downloading is nobody's work here.
  const { status, stderr } = spawnSync('rsync', ['-a', '--delete', '--exclude=/caches/modules-2', `${from}/`, `${to}/`], { encoding: 'utf8' });
  assert.equal(status, 0, `rsync ${from} ${to}: ${stderr}`);
};
for (const place of [...labels.map(rootOf), ...userCaches]) same(place, join(kept, basename(place)));
const before = new Set(temporary && readdirSync(temporary));

// The project as its setup left it, for a first run: nothing that an earlier
// run built, cached or left running, whichever tool's it was. The commands
// went one after another before, once each, and all but the first found the
// user's caches filled: with Go's standard library compiled already, Testify
// took 10 s under Supercov, where the plain run before it took 34.
function asSetUp(variant) {
  if (project.stop) shell(plainDir, project.stop, `stop-before-${variant}`, true);
  for (const place of [rootOf(variant), ...userCaches]) same(join(kept, basename(place)), place);
  for (const entry of temporary ? readdirSync(temporary) : []) {
    if (before.has(entry)) continue;
    try {
      rmSync(join(temporary, entry), { recursive: true, force: true });
    } catch {
      // Another user's, as the system's services have.
    }
  }
}

// A first run configures the build where one has to be configured: Supercov
// does it for its own copy, inside its run, so the others' is timed too.
const configured = (kind, dir, command) =>
  kind === 'cold' && command ? shell(dir, command, `cold-configure-${basename(dir)}`).seconds : 0;

// Only the reports returned to the project count, never another copy in
// Supercov's workspace. The runner must have written reports this time.
const failures = [];
function timed(directory, command, kind, round, variant) {
  const label = `${kind}-${round}-${variant}`;
  const check = process.env.SPEED_SCORE && name.startsWith('jvm-');
  const reports = () => globSync(['{,*/}target/surefire-reports/TEST-*.xml', '*/build/test-results/test/TEST-*.xml'], { cwd: directory })
    .map((file) => join(directory, file));
  const last = check && new Map(reports().map((file) => [file, statSync(file).mtimeMs]));
  const run = shell(directory, command, label, true);
  if (run.status !== 0) {
    // A failed test can stop the job before the final score. Leave an
    // exclusion in the summary even if a run or a report is missing.
    if (process.env.SPEED_SCORE) {
      failures.push({ variant, kind, round, status: run.status });
      writeFileSync(process.env.SPEED_SCORE, JSON.stringify(failedCommands(name, project.edit, failures)));
    }
    if (variant !== 'native') checkExit(run, label);
  }
  if (check && run.status === 0) {
    const files = reports();
    assert.ok(files.length, `${label} wrote no JUnit reports`);
    for (const file of files) {
      assert.ok(!last.has(file) || statSync(file).mtimeMs > last.get(file), `${label} left a stale report at ${file}`);
    }
    const counts = junitCounts(files.map((file) => readFileSync(file, 'utf8')));
    appendFileSync(join(output, 'logs', `${label}.log`), `\nJUnit totals: ${counts.join(' ')}\n`);
  }
  return run;
}

const verifyGo = process.env.SPEED_SCORE && name.startsWith('go-');
const savedGo = new Map();
const verifyRust = process.env.SPEED_SCORE && name.startsWith('rust-');
let rustTests;
const verifyDart = process.env.SPEED_SCORE && name.startsWith('dart-') && !name.startsWith('dart-flutter-');
const savedDart = new Map();
function measure(variant, round, kind) {
  if (variant === 'plain') {
    const before = configured(kind, plainDir, project.configure);
    const { seconds, status } = timed(plainDir, project.test, kind, round, variant);
    record({ project: name, variant, round, kind, seconds: before + seconds, status });
    return;
  }
  if (variant === 'native') {
    const report = reports[name.split('-')[0]];
    const file = report.file && join(native, project.nativeReport ?? report.file);
    if (file) rmSync(file, { force: true });
    const before = configured(kind, native, project.nativeConfigure);
    const { seconds, status, text } = timed(native, project.native, kind, round, variant);
    const written = file ? (existsSync(file) ? readFileSync(file, 'utf8') : '') : text;
    assert.match(written, project.covered ?? report.covered, `${kind}-${round}-native measured nothing: ${file ?? 'its output'} shows no covered code`);
    record({ project: name, variant, round, kind, seconds: before + seconds, status });
    return;
  }
  const binary = binaries.find(({ label }) => label === variant);
  const dir = dirs[variant];
  const { seconds, status, text } = timed(dir, `${binary.path} ${binary.args} -- ${project.test}`, kind, round, variant);
  const run = newestRun(dir);
  assert.ok(run, `${variant} did not produce a coverage run`);
  const timings = runTimings(dir, run);
  // The first query after the run, timed: it analyses the run's evidence,
  // which publication leaves to it.
  const firstQuery = shell(dir, `${binary.path} runs ${run} --json`, `${kind}-${round}-${variant}-first-query`).seconds;
  // And what each test ran, which the workflow compares across binaries.
  shell(dir, `${binary.path} runs ${run} tests affected --json`, `${kind}-${round}-${variant}-executions`);
  if (verifyGo || verifyRust) {
    // Read each run before the next cold checkout discards it. Keep this
    // query outside both the measured command and the first query.
    const label = `${kind}-${round}-${variant}-outcomes`;
    const { data } = allPages('tests', (offset) => {
      const command = `${binary.path} runs ${run} test '' --limit 0 --offset ${offset} --json`;
      const { stdout } = shell(dir, command, offset ? `${label}-${offset}` : label);
      const page = JSON.parse(stdout);
      assert.equal(page.data.run, run);
      return page;
    });
    if (verifyGo) savedGo.set(label, goSaved(data.tests));
    if (verifyRust) {
      const current = rustSaved(name, text, data.tests);
      rustTests ??= current;
      assert.deepEqual(current, rustTests, `Rust test IDs or outcomes changed in ${label}`);
    }
  }
  if (verifyDart) {
    const records = readArchive(join(dir, '.supercov', 'runs', run, 'evidence.raw.gz'));
    const tests = dartSaved(records, run);
    const label = `${kind}-${round}-${variant}-outcomes`;
    writeFileSync(join(output, 'logs', `${label}.jsonl`), tests.join('\n') + '\n');
    savedDart.set(label, tests);
  }
  record({ project: name, variant, round, kind, seconds, status, run, timings, firstQuery, checkout: basename(rootOf(variant)) });
  if (kind === 'warm' && round <= (process.env.SPEED_FULL_ANSWERS === '1' ? 0 : 1)) {
    // Two of each binary: what differs between them is the suite's own
    // variation, against which the binaries are compared.
    const out = join(output, 'answers', round === 0 ? `${variant}.json` : `${variant}-2.json`);
    // Every file, line and decision where the evidence's records change
    // shape between binaries (SPEED_FULL_ANSWERS=1): those answers are
    // compared, the records are not.
    const quick = process.env.SPEED_FULL_ANSWERS === '1' ? [] : ['--quick'];
    const result = spawnSync('node', [answers, binary.path, dir, run, out, ...quick], { encoding: 'utf8', maxBuffer: 1 << 30 });
    assert.equal(result.status, 0, `answers for ${variant} failed: ${result.stderr.slice(-2000)}`);
  }
}

const inTurn = (round) => (round % 2 === 0 ? labels : [...labels].reverse());
// First runs, reported apart: each has everything to build, as in CI.
const firstRounds = Number(process.env.SPEED_FIRST_ROUNDS ?? 3);
for (let round = 0; round < firstRounds; round += 1) {
  for (const variant of inTurn(round)) {
    asSetUp(variant);
    measure(variant, round, 'cold');
  }
}
// They leave the user's caches as the last of them did: a run of each fills
// those again. It is the second run in its checkout, the first to keep what a
// later one reuses (Go's linked binaries, Ruby's compiled files).
for (const variant of labels) measure(variant, 0, 'second');
for (let round = 0; round < rounds; round += 1) {
  for (const variant of inTurn(round)) measure(variant, round, 'warm');
}

// Right after an edit of one source file, where the project names one: each
// round's edit is another, so nothing kept from an earlier round fits.
if (project.edit) {
  const file = project.edit;
  const language = name.split('-')[0];
  const originals = new Map([plainDir, native, ...Object.values(dirs)].filter(Boolean).map((dir) => [dir, readFileSync(join(dir, file), 'utf8')]));
  for (let round = 0; round < rounds; round += 1) {
    // Nobody edits in the second the last run compiled in. Supercov waits that
    // second out for builds that compare times by whole seconds.
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1000);
    for (const [dir, text] of originals) writeFileSync(join(dir, file), editedText(language, file, text, round));
    for (const variant of inTurn(round)) measure(variant, round, 'edited');
  }
  for (const [dir, text] of originals) writeFileSync(join(dir, file), text);
}

let goTestCount;
let goSavedTestCount;
if (verifyGo) {
  const outcomes = (directory, command, label) => {
    const { text } = shell(directory, command.replace('go test', 'go test -json'), `verify-${label}`);
    return goResults(text);
  };
  const expected = outcomes(plainDir, project.test, 'plain');
  goTestCount = expected.length;
  const modulePath = shell(plainDir, 'go list -m', 'verify-module').stdout.trim();
  const list = project.test.replace('go test', "go test -json -list '^(Test|Fuzz|Example)'");
  const top = goTopLevel(expected, modulePath, shell(plainDir, list, 'verify-list').stdout);
  goSavedTestCount = top.length;
  assert.ok(top.length, 'go test -json reported no top-level results');
  assert.equal(savedGo.size, binaries.length * (firstRounds + 1 + rounds + (project.edit ? rounds : 0)));
  for (const [label, saved] of savedGo) assert.deepEqual(saved, top, `${label} differ from plain Go`);
  assert.deepEqual(outcomes(native, project.native, 'native'), expected, 'native Go tests differ from plain');
  for (const { label, path, args } of binaries) {
    assert.deepEqual(outcomes(dirs[label], `${path} ${args} -- ${project.test}`, label), expected, `${label} Go tests differ from plain`);
  }
}

// The JSON reporter collects a stack trace for every declaration. Only
// request it after all rounds, in the plain and native checkouts.
let dartTestCount;
let dartMismatch;
if (verifyDart) {
  const expected = dartResults(shell(plainDir, `${project.test} --reporter=json`, 'verify-plain').stdout);
  const covered = dartResults(shell(native, `${project.native} --reporter=json`, 'verify-native').stdout);
  assert.equal(savedDart.size, binaries.length * (firstRounds + 1 + rounds + (project.edit ? rounds : 0)));
  for (const [label, tests] of [['native', covered], ...savedDart]) {
    if (tests.length !== expected.length || tests.some((test, i) => test !== expected[i])) {
      dartMismatch = `Dart test identities or outcomes differ from plain in ${label} (${tests.length} vs ${expected.length})`;
      break;
    }
  }
  if (!dartMismatch) dartTestCount = expected.length;
}

// Diagnostics, apart from the timed rounds: where the measured run's time goes.
const diagnose = process.env.SPEED_DIAGNOSE === '1' ? binaries[binaries.length - 1] : undefined;
if (diagnose) {
  const dir = dirs[diagnose.label];
  const diag = join(output, 'diag');
  mkdirSync(diag, { recursive: true });
  const workspace = join(dir, '.supercov', 'workspaces', 'workspace', basename(rootOf(diagnose.label)));
  if (name.startsWith('go-') && project.edit) {
    // Every step of the build after an edit, with its times, for each
    // variant; and each wait for the disk in an unchanged run.
    const file = project.edit;
    const commands = [['plain', plainDir, project.test], ['native', native, project.native], [diagnose.label, dir, `${diagnose.path} -- ${project.test}`]];
    for (const [label, at, command] of commands.filter(([, at]) => at)) {
      const text = readFileSync(join(at, file), 'utf8');
      writeFileSync(join(at, file), editedText('go', file, text, 999));
      shell(at, command.replace('go test', `go test -debug-actiongraph=${join(diag, `actions-${label}.json`)}`), `diag-go-actions-${label}`, true);
      writeFileSync(join(at, file), text);
    }
    for (const attempt of [1, 2, 3, 4, 5]) {
      shell(dir, `strace -f -tt -T -y -e trace=fsync,fdatasync,syncfs,sync_file_range,rename,renameat,renameat2 -o ${join(diag, `disk-${attempt}.txt`)} ${diagnose.path} -- ${project.test}`, `diag-go-disk-${attempt}`, true);
    }
  }
  if (name.startsWith('go-')) {
    // The instrumented copy run by plain go: build reuse and probe cost apart
    // from Supercov's own phases.
    for (const attempt of [1, 2]) {
      const { seconds } = shell(workspace, project.test, `diag-go-workspace-${attempt}`, true);
      record({ project: name, variant: 'diag-go-workspace', round: attempt, kind: 'diag', seconds });
    }
    const { seconds } = shell(dir, `${diagnose.path} -- ${project.test.replace('go test', 'go test -x')}`, 'diag-go-x', true);
    record({ project: name, variant: 'diag-go-x', round: 0, kind: 'diag', seconds });
  }
  if (name.startsWith('ruby-')) {
    // Install outside the checkout and all measured rounds. The suite can
    // use Bundler without adding the profiler to its own dependencies.
    const gems = mkdtempSync(join(tmpdir(), 'speed-ruby-'));
    const hook = join(import.meta.dirname, 'ruby-profile.rb');
    try {
      shell(dir, `gem install stackprof --version 0.2.28 --install-dir "${gems}" --no-document`, 'diag-ruby-install');
      for (const [label, cwd, command] of [['plain', plainDir, project.test], [diagnose.label, dir, `${diagnose.path} -- ${project.test}`]]) {
        const prefix = `ruby-${label}`;
        const env = `SUPERCOV_PROFILE_GEMS="${gems}" SUPERCOV_PROFILE_OUT="${join(diag, prefix)}" RUBYOPT="-r${hook} $RUBYOPT"`;
        const { seconds, status } = shell(cwd, `${env} ${command}`, `diag-${prefix}`);
        assert.ok(globSync(`${prefix}-*.txt`, { cwd: diag }).length, `no Ruby CPU samples from ${label}`);
        record({ project: name, variant: `diag-${prefix}`, round: 0, kind: 'diag', seconds, status });
      }
    } finally {
      rmSync(gems, { recursive: true, force: true });
    }
  }
  if (process.env.SPEED_PERF && (name.startsWith('python-') || name.startsWith('ruby-') || name.startsWith('go-') || name.startsWith('rust-'))) {
    // Supercov's own process: where its evidence and publication time goes.
    const data = join(diag, 'perf.data');
    process.env.SUPERCOV_VERBOSE = '1';
    const { seconds } = shell(dir, `${process.env.SPEED_PERF} record -F 999 -g -o ${data} -- ${diagnose.path} -- ${project.test}`, 'diag-perf', true);
    delete process.env.SUPERCOV_VERBOSE;
    record({ project: name, variant: 'diag-perf', round: 0, kind: 'diag', seconds });
    shell(dir, `${process.env.SPEED_PERF} report -i ${data} --stdio --no-children --comm supercov --sort symbol --percent-limit 0.3 -g none > ${diag}/perf-supercov.txt 2>&1; ${process.env.SPEED_PERF} report -i ${data} --stdio --children --comm supercov --sort symbol --percent-limit 2 -g none > ${diag}/perf-supercov-inclusive.txt 2>&1; ${process.env.SPEED_PERF} report -i ${data} --stdio --no-children --sort comm,dso --percent-limit 0.5 > ${diag}/perf-processes.txt 2>&1; rm -f ${data}`, 'diag-perf-report', true);
  }
  if (name.startsWith('python-') && process.env.SUPERCOV_PYSPY_BIN) {
    process.env.SUPERCOV_PYSPY = diag;
    const { seconds } = shell(dir, `${diagnose.path} -- ${project.test}`, 'diag-python-pyspy', true);
    delete process.env.SUPERCOV_PYSPY;
    record({ project: name, variant: 'diag-pyspy', round: 0, kind: 'diag', seconds });
    shell(plainDir, `sudo -n ${process.env.SUPERCOV_PYSPY_BIN} record --rate 500 --format raw -o ${diag}/plain.txt -- ${project.test}`, 'diag-python-pyspy-plain', true);
  }
  if (name.startsWith('rust-')) {
    const { seconds } = shell(dir, `${diagnose.path} -- ${project.test} 2>&1 | ts -s '%.s' || true`, 'diag-rust-ts', true);
    record({ project: name, variant: 'diag-rust-ts', round: 0, kind: 'diag', seconds });
  }
}

// Summary: median warm seconds per variant, ratio against plain, and the
// median of each Supercov phase.
const all = readFileSync(samples, 'utf8').trim().split('\n').map((line) => JSON.parse(line)).filter((sample) => sample.project === name);
const warm = (variant) => all.filter((sample) => sample.kind === 'warm' && sample.variant === variant);
const middle = (variant, kind) => {
  const runs = all.filter((sample) => sample.kind === kind && sample.variant === variant);
  return runs.length ? median(runs.map((sample) => sample.seconds)).toFixed(2) : '';
};
const plain = median(warm('plain').map((sample) => sample.seconds));
const lines = [
  `### ${name} (${project.repo} ${project.ref}: \`${project.test}\`)`,
  ...(native ? ['', `native: \`${project.native}\``] : []),
  '',
  '| Variant | First s (median) | Second s | After an edit s (median) | Warm s (median) | Ratio | Init | Workspace | Adapter | Build | Test command | Publication | First query |',
  '| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |',
];
for (const variant of labels) {
  const runs = warm(variant);
  const seconds = median(runs.map((sample) => sample.seconds));
  const phase = (key) => {
    const values = runs.map((sample) => sample.timings?.[key]).filter((value) => typeof value === 'number');
    return values.length ? (median(values) / 1000).toFixed(2) : '';
  };
  lines.push(`| ${variant} | ${middle(variant, 'cold')} | ${middle(variant, 'second')} | ${middle(variant, 'edited')} | ${seconds.toFixed(3)} | ${(seconds / plain).toFixed(3)} | ${phase('initializationMs')} | ${phase('workspacePreparationMs')} | ${phase('adapterSetupMs')} | ${phase('instrumentedBuildMs')} | ${phase('testCommandMs')} | ${phase('evidencePublicationMs')} | ${runs[0]?.firstQuery === undefined ? '' : median(runs.map((sample) => sample.firstQuery)).toFixed(2)} |`);
}
const statuses = all.map((sample) => `${sample.variant}:${sample.status}`);
lines.push('', `Exit statuses: ${[...new Set(statuses)].join(', ')}`, '');
writeFileSync(join(output, 'summary.md'), `${lines.join('\n')}\n`);
console.log(lines.join('\n'));
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${lines.join('\n')}\n`);

// Only the competitor workflow requests a score. A diagnostic command or
// a pair of arbitrary local binaries need not have the same variants.
if (process.env.SPEED_SCORE) {
  const log = (label) => readFileSync(join(output, 'logs', `${label}.log`), 'utf8');
  const row = score(name, project.edit, all, log, { cold: firstRounds, second: 1, warm: rounds, edited: rounds });
  if (goTestCount) Object.assign(row, { goTestCount, goSavedTestCount });
  if (rustTests) row.rustTestCount = rustTests.length;
  if (dartTestCount) row.dartTestCount = dartTestCount;
  if (dartMismatch && !row.reason) row.reason = dartMismatch;
  if (!row.reason && labels.includes('before')) {
    const single = rounds === 1 || process.env.SPEED_FULL_ANSWERS === '1';
    const comparison = compareSamples(join(output, 'answers'), single);
    row.answers = comparison;
    if (comparison === 'different') row.reason = 'coverage answers differ between builds in both samples';
    if (comparison === 'single difference') row.reason = 'coverage answers differ in the only sample';
  }
  writeFileSync(process.env.SPEED_SCORE, JSON.stringify(row));
  assert.ok(!row.reason, row.reason);
}
