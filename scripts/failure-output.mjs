// What a failing test prints is what it prints without Supercov: the same
// file, line and column under every failure, and no frame of Supercov's.
//
//   node scripts/failure-output.mjs python ruby go rust php csharp dart cpp swift node ava tap
//
// Each language gets the same small project: a function that refuses a short
// key, a test that meets the refusal, and a test whose comparison fails. Its
// suite runs once alone and once under Supercov, and what the two print is
// compared line for line, with only what a clock or an address writes taken
// out. Before this, on 4.3.0:
//   - Ruby: Minitest named a failure `[.supercov/…/supercov_runtime.rb:818]`;
//     RSpec and test-unit listed the runtime's frames under the test's.
//   - Go: a panic named the copy's file, at `crypto.go:24` for line 23, and
//     `./...` listed Supercov's runtime package.
//   - Rust: a panic was reported at `src/lib.rs:9:84` for `8:9`, each failed
//     test had a report of its own and a test that passed no line at all.
//   - Python: unittest printed its wrapper's frames, and its own, over the
//     test's line.
//   - node:test: a failing test had no frame of its own file, and a rewritten
//     module was named by its path where Node names a module by its URL.
//   - AVA: a frame of the test file named Supercov's copy.
// pytest already read the same. A language whose toolchain is not installed
// is refused, not skipped: a gate that runs nothing proves nothing.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, resolve, sep } from 'node:path';
import { spawnSync } from 'node:child_process';
import { composerInstall } from './composer-install.mjs';
import { babelCore, installFixture } from './install-fixture.mjs';

const repository = resolve(import.meta.dirname, '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`);

// Every temporary directory the gate makes is removed as it exits, passed or
// failed: left behind, a release check's runs filled gigabytes. `KEEP=1`
// leaves them to look at.
const temporaries = [];
process.on('exit', () => {
  if (process.env.KEEP) return;
  for (const directory of temporaries) {
    try {
      rmSync(directory, { recursive: true, force: true });
    } catch {
      // A process still holding a file on Windows; the system's cleaner takes it.
    }
  }
});
function temporary(prefix) {
  const directory = mkdtempSync(resolve(realpathSync.native(tmpdir()), prefix));
  temporaries.push(directory);
  return directory;
}

function project(files) {
  // The directory's own name: on Windows the temporary directory is given by
  // its short name (`RUNNER~1`), which a run would print where Supercov, that
  // resolves the project, prints the long one.
  const root = resolve(temporary('supercov-failure-output-'), 'shop');
  for (const [file, text] of Object.entries(files)) {
    mkdirSync(dirname(resolve(root, file)), { recursive: true });
    writeFileSync(resolve(root, file), text);
  }
  spawnSync('git', ['init', '-q'], { cwd: root });
  return root;
}

// What a run printed, without what differs between any two runs.
function printed(root, command, args, tidy, { passes = false } = {}) {
  const result = spawnSync(command, args, {
    cwd: root,
    encoding: 'utf8',
    env: { ...process.env, NO_COLOR: '1', CI: '1' },
  });
  assert.equal(result.error, undefined, `${command} did not start: ${result.error}`);
  if (passes) assert.equal(result.status, 0, `${command} ${args.join(' ')} failed:\n${result.stdout}${result.stderr}`);
  else assert.notEqual(result.status, 0, `${command} ${args.join(' ')} passed:\n${result.stdout}${result.stderr}`);
  return `${result.stdout}${result.stderr}`
    .split('\n')
    .map((line) => tidy(line.trimEnd()))
    .filter((line) => line !== '' && !/^\[(?:supercov|coverage)\]/u.test(line));
}

function compare(name, root, command, args, { tidy = (line) => line, expects }) {
  const plain = printed(root, command, args, tidy);
  for (const pattern of expects) assert.ok(plain.some((line) => pattern.test(line)), `${name}: ${pattern}\n${plain.join('\n')}`);
  const measured = printed(root, binary, ['--', command, ...args], tidy);
  assert.deepEqual(measured, plain, name);
  console.log(`[failure-output] ${name} reads as it does without Supercov`);
}

// An interpreter that has pytest: `PYTHON` when it names one, or a virtual
// environment made from the interpreter the Python gate measures
// (`SUPERCOV_PYTHON`, or the newest CPython on PATH).
function pythonWithPytest() {
  if (process.env.PYTHON) return process.env.PYTHON;
  const candidates = process.env.SUPERCOV_PYTHON
    ? [process.env.SUPERCOV_PYTHON]
    : ['python3.14', 'python3.13', 'python3.12', 'python3.11', 'python3.10', 'python3.9', 'python3', 'python'];
  const base = candidates.find((candidate) => spawnSync(candidate, ['-c', 'import sys; sys.exit(0 if sys.version_info >= (3, 9) else 1)']).status === 0);
  assert.ok(base, 'failure-output needs CPython 3.9 or newer on PATH (or SUPERCOV_PYTHON)');
  const venv = resolve(temporary('supercov-failure-output-venv-'), 'venv');
  const made = spawnSync(base, ['-m', 'venv', venv], { encoding: 'utf8' });
  assert.equal(made.status, 0, made.stderr);
  const python = resolve(venv, process.platform === 'win32' ? 'Scripts/python.exe' : 'bin/python');
  const installed = spawnSync(python, ['-m', 'pip', 'install', '--quiet', '--disable-pip-version-check', 'pytest'], { encoding: 'utf8' });
  assert.equal(installed.status, 0, `installing pytest: ${installed.stdout}\n${installed.stderr}`);
  return python;
}

const languages = {
  python() {
    const root = project({
      'shop/__init__.py': '',
      'shop/crypto.py': 'def seal(key, body):\n    if len(key) < 4:\n        raise ValueError("key too short")\n    return {"key": key, "body": body.upper()}\n',
      'tests/test_crypto.py': 'from shop.crypto import seal\n\n\ndef test_refuses_a_short_key():\n    sealed = seal("ab", "x")\n    assert sealed["body"] == "X"\n\n\ndef test_compares():\n    assert seal("abcd", "y")["body"] == "Z"\n',
      'pytest.ini': '[pytest]\ntestpaths = tests\n',
    });
    compare('pytest', root, pythonWithPytest(), ['-m', 'pytest', '-q', '-p', 'no:cacheprovider'], {
      tidy: (line) => line.replace(/ in [\d.]+s/u, ''),
      expects: [/^shop[\\/]crypto\.py:3: ValueError$/u, /^tests[\\/]test_crypto\.py:10: AssertionError$/u],
    });
    const unit = project({
      'shop/__init__.py': '',
      'shop/crypto.py': 'def seal(key, body):\n    if len(key) < 4:\n        raise ValueError("key too short")\n    return {"key": key, "body": body.upper()}\n',
      'tests/__init__.py': '',
      'tests/test_unit.py': 'import unittest\n\nfrom shop.crypto import seal\n\n\nclass CryptoTest(unittest.TestCase):\n    def test_refuses_a_short_key(self):\n        sealed = seal("ab", "x")\n        self.assertEqual(sealed["body"], "X")\n\n    def test_compares(self):\n        self.assertEqual(seal("abcd", "y")["body"], "Z")\n\n\nclass AsyncTest(unittest.IsolatedAsyncioTestCase):\n    async def test_async_compare(self):\n        self.assertEqual(seal("abcd", "y")["body"], "Z")\n',
    });
    compare('unittest', unit, pythonWithPytest(), ['-m', 'unittest', 'tests.test_unit'], {
      tidy: (line) => line.replace(/ in [\d.]+s/u, ''),
      expects: [/test_unit\.py", line 12, in test_compares$/u, /test_unit\.py", line 17, in test_async_compare$/u, /crypto\.py", line 3, in seal$/u],
    });
  },
  ruby() {
    const ruby = process.env.RUBY ?? 'ruby';
    const source = 'module Crypto\n  def self.seal(key, body)\n    if key.length < 4\n      raise ArgumentError, "key too short"\n    end\n    { key: key, body: body.upcase }\n  end\nend\n';
    const minitest = project({
      'lib/crypto.rb': source,
      'test/crypto_test.rb': 'require "minitest/autorun"\nrequire_relative "../lib/crypto"\n\nclass CryptoTest < Minitest::Test\n  def test_refuses_a_short_key\n    sealed = Crypto.seal("ab", "x")\n    assert_equal "X", sealed[:body]\n  end\n\n  def test_compares\n    assert_equal "Z", Crypto.seal("abcd", "y")[:body]\n  end\nend\n',
    });
    compare('Minitest', minitest, ruby, ['-Itest', 'test/crypto_test.rb', '--seed', '1'], {
      tidy: (line) => (line.startsWith('Finished in') ? '' : line),
      expects: [/^CryptoTest#test_compares \[test\/crypto_test\.rb:11\]:$/u],
    });
    // Asked of RubyGems and not by requiring it: test-unit runs when loaded.
    const available = (gem) => spawnSync(ruby, ['-e', `exit(Gem::Specification.find_all_by_name("${gem}").empty? ? 1 : 0)`]).status === 0;
    if (available('rspec-core')) {
      const rspec = project({
        'lib/crypto.rb': source,
        'spec/crypto_spec.rb': 'require_relative "../lib/crypto"\n\nRSpec.describe Crypto do\n  it "refuses a short key" do\n    sealed = Crypto.seal("ab", "x")\n    expect(sealed[:body]).to eq("X")\n  end\n\n  it "compares" do\n    expect(Crypto.seal("abcd", "y")[:body]).to eq("Z")\n  end\nend\n',
      });
      compare('RSpec', rspec, ruby, ['-e', 'load Gem.bin_path("rspec-core", "rspec")', '--', 'spec', '--seed', '1', '--no-color'], {
        tidy: (line) => (line.startsWith('Finished in') ? '' : line),
        expects: [/^\s+# \.\/spec\/crypto_spec\.rb:10:in /u],
      });
    }
    if (available('test-unit')) {
      const unit = project({
        'lib/crypto.rb': source,
        'test/crypto_unit_test.rb': 'require "test/unit"\nrequire_relative "../lib/crypto"\n\nclass CryptoUnit < Test::Unit::TestCase\n  def test_refuses_a_short_key\n    puts "run from #{caller.grep(/test-?suite(?:-runner)?\\.rb/).first.to_s[/[\\w-]+\\.rb:\\d+/]}"\n    sealed = Crypto.seal("ab", "x")\n    assert_equal "X", sealed[:body]\n  end\n\n  def test_compares\n    assert_equal "Z", Crypto.seal("abcd", "y")[:body]\n  end\nend\n',
      });
      compare('test-unit', unit, ruby, ['test/crypto_unit_test.rb', '--no-use-color'], {
        tidy: (line) => (/^Finished in|tests\/s/u.test(line) ? '' : line),
        // test-unit reads the parameters of a test's `run` to tell one a
        // script overrode for an older release, and calls that one another
        // way. Supercov's `run(*args)` read as such an override. The file
        // that calls a test is `testsuite.rb` in older releases.
        expects: [/^test\/crypto_unit_test\.rb:12:in /u, /run from test-?suite(?:-runner)?\.rb:\d+$/u],
      });
    }
  },
  go() {
    const root = project({
      'go.mod': 'module example.com/shop\n\ngo 1.22\n',
      // Switches with no `default` first, one of them on one line and one
      // with no clause: the clause Supercov adds to each took three lines, and
      // everything below was reported three lines late for each.
      'crypto.go': 'package shop\n\nimport (\n\t"errors"\n\t"strings"\n)\n\nfunc Kind(key string) int {\n\tswitch {\n\tcase len(key) == 0:\n\t\treturn 0\n\tcase len(key) < 4:\n\t\treturn 1\n\t}\n\tswitch len(key) { case 4: return 2 }\n\tswitch key {\n\t}\n\treturn 3\n}\n\nfunc Seal(key, body string) (string, error) {\n\tif len(key) < 4 {\n\t\treturn "", errors.New("key too short")\n\t}\n\treturn strings.ToUpper(body), nil\n}\n\nfunc MustSeal(key, body string) string {\n\tsealed, err := Seal(key, body)\n\tif err != nil {\n\t\tpanic(err)\n\t}\n\treturn sealed\n}\n',
      'crypto_test.go': 'package shop\n\nimport "testing"\n\nfunc TestSealsABody(t *testing.T) {\n\tif got := MustSeal("abcd", "x"); got != "X" {\n\t\tt.Fatalf("got %q", got)\n\t}\n}\n\nfunc TestCompares(t *testing.T) {\n\tif got := MustSeal("abcd", "y"); got != "Z" {\n\t\tt.Errorf("got %q, want %q", got, "Z")\n\t}\n}\n\nfunc TestRefusesAShortKey(t *testing.T) {\n\tsealed := MustSeal("ab", "x")\n\tif sealed != "X" {\n\t\tt.Fatalf("got %q", sealed)\n\t}\n}\n',
    });
    compare('go test', root, 'go', ['test', './...'], {
      // Addresses, goroutine numbers and times differ between any two runs.
      // A function Go would have inlined is called under Supercov, so its
      // frame shows its arguments where the inlined one shows `(...)`.
      tidy: (line) =>
        line
          .replace(/0x[0-9a-f]+\??/gu, '0x')
          .replace(/goroutine \d+/u, 'goroutine')
          .replace(/\(\{0x[^)]*\)|\(0x(?:, 0x)*\)|\(\.\.\.\)/u, '()')
          .replace(/\s+\+0x$/u, '')
          .replace(/\s[\d.]+s$/u, '')
          .replace(/\(\d+\.\d+s\)/u, ''),
      expects: [/^\s+crypto_test\.go:13: got "Y", want "Z"$/u, /[\\/]crypto\.go:31$/u, /[\\/]crypto_test\.go:18$/u],
    });
    // And what the command writes is in the project when it ends: the
    // coverage profile stayed in Supercov's copy, and a step after the
    // tests that reads it found none. Go 1.27 starts a function's block at its
    // first statement, an older one at its brace.
    const profiled = spawnSync(binary, ['--', 'go', 'test', '-coverprofile=cover.out', '-run', 'TestSealsABody', './...'], { cwd: root, encoding: 'utf8' });
    assert.equal(profiled.status, 0, `${profiled.stdout}${profiled.stderr}`);
    assert.match(readFileSync(resolve(root, 'cover.out'), 'utf8'), /^mode: set\nexample\.com\/shop\/crypto\.go:[89]\./u);
    console.log('[failure-output] go test leaves its coverage profile in the project');
    // A project that does not compile: Go names the file from where it runs
    // and by line and column. It read `../../../../crypto.go:4:38` for
    // `./crypto.go:4:15`, the copy's directory and a column moved by the probe
    // before it. Packages build at once, so the lines are compared sorted.
    const broken = project({
      'go.mod': 'module example.com/shop\n\ngo 1.22\n',
      'crypto.go': 'package shop\n\nfunc Seal(key string) string {\n\treturn key + undefinedThing\n}\n',
      'crypto_test.go': 'package shop\n\nimport "testing"\n\nfunc TestSeal(t *testing.T) { _ = Seal("a") }\n',
      'pkg/inner/inner.go': 'package inner\n\nfunc Up(s string) int {\n\treturn s\n}\n',
      'pkg/inner/inner_test.go': 'package inner\n\nimport "testing"\n\nfunc TestUp(t *testing.T) { _ = Up("a") }\n',
    });
    const errors = (command, args) => printed(broken, command, args, (line) => line).sort();
    const plain = errors('go', ['test', './...']);
    for (const expected of [`.${sep}crypto.go:4:15: undefined: undefinedThing`, /^pkg[\\/]inner[\\/]inner\.go:4:9: cannot use s /u])
      assert.ok(plain.some((line) => (typeof expected === 'string' ? line === expected : expected.test(line))), `go test: ${expected}\n${plain.join('\n')}`);
    assert.deepEqual(errors(binary, ['--', 'go', 'test', './...']), plain, 'a Go project that does not compile');
    console.log('[failure-output] a Go compile error reads as it does without Supercov');
  },
  rust() {
    const root = project({
      'Cargo.toml': '[package]\nname = "shop"\nversion = "0.1.0"\nedition = "2021"\n',
      // A `match` and a loop first: their probes took lines of their own, and
      // every panic and doctest below them was reported two lines down for
      // each (arrayvec's doctest at line 302 read `(line 304)`).
      'src/lib.rs': 'pub fn kind(key: &str) -> u8 {\n    match key.len() {\n        0 => 0,\n        n if n < 4 => {\n            1\n        }\n        _ => 2,\n    }\n}\n\npub fn scan(key: &str, limit: usize) -> usize {\n    let mut seen = 0;\n    while seen < limit && seen < key.len() {\n        if key.as_bytes()[seen] == b\'-\' || seen > 8 {\n            break;\n        } else {\n            seen += 1;\n        }\n    }\n    seen\n}\n\n/// Seals a body.\n///\n/// ```\n/// assert_eq!(shop::seal("abcd", "x"), "X");\n/// ```\n///\n/// ```\n/// assert_eq!(shop::seal("abcd", "y"), "Z");\n/// ```\npub fn seal(key: &str, body: &str) -> String {\n    if key.len() < 4 {\n        panic!("key too short");\n    }\n    body.to_uppercase()\n}\n\npub fn first(key: &str) -> char {\n    key.chars().next().unwrap()\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn seals_a_body() {\n        assert_eq!(seal("abcd", "x"), "X");\n        assert_eq!(kind("abcd"), 2);\n        assert_eq!(scan("ab-cd", 9), 2);\n    }\n\n    #[test]\n    fn refuses_a_short_key() {\n        let sealed = seal("ab", "x");\n        assert_eq!(sealed, "X");\n    }\n\n    #[test]\n    fn compares() {\n        assert_eq!(seal("abcd", "y"), "Z");\n    }\n\n    #[test]\n    #[ignore = "slow"]\n    fn is_slow() {}\n}\n',
      'tests/outside.rs': '#[test]\nfn seals_from_outside() {\n    assert_eq!(shop::seal("abcd", "q"), "Q");\n}\n',
    });
    // Cargo writes its own lines on one stream and libtest's on the other, and
    // libtest lists tests as they finish, so the two runs are compared as the
    // lines each printed and not in an order neither has. Before this a run
    // under Supercov had a report for each failed test (`running 1 test`,
    // `2 filtered out`), no line for a test that passed and none of what a
    // failed doctest printed.
    const tidy = (line) => line
      .replace(/\(\d+\) panicked/u, 'panicked')
      .replace(/-[0-9a-f]{16}(?:\.exe)?\)$/u, '-HASH)')
      // Cargo's newer build-directory layout puts each unit in a directory
      // of its own hash (`target/debug/build/shop/<hash>/out/`), which the
      // flags of a run under Supercov change as they change the binary's.
      .replace(/([\\/]build[\\/][^\\/]+[\\/])[0-9a-f]{16}(?=[\\/])/gu, '$1HASH')
      .replace(/finished in [\d.]+s$/u, 'finished');
    // Cargo colours its own lines where it is told to (`CARGO_TERM_COLOR`,
    // as CI sets it), and so does Supercov's line for a binary: the colours
    // are compared, and read through only to tell which lines are Cargo's.
    const uncoloured = (line) => line.replace(/\u001b\[[0-9;]*m/gu, '');
    const lines = (command, args, outcome) => printed(root, command, args, tidy, outcome)
      .filter((line) => !/^\s+(?:Compiling|Finished|Blocking|Locking)\b|^error: |^\s+`--/u.test(uncoloured(line)))
      .sort();
    const plain = lines('cargo', ['test', '--no-fail-fast']);
    for (const expected of [
      // rustc names the file with the platform's separator.
      `thread 'tests::refuses_a_short_key' panicked at src${sep}lib.rs:34:9:`,
      `thread 'tests::compares' panicked at src${sep}lib.rs:62:9:`,
      'running 4 tests',
      'test tests::seals_a_body ... ok',
      'test tests::is_slow ... ignored, slow',
      'test result: FAILED. 1 passed; 2 failed; 1 ignored; 0 measured; 0 filtered out; finished',
      '   Doc-tests shop',
    ]) assert.ok(plain.map(uncoloured).includes(expected), `cargo test: ${expected}\n${plain.join('\n')}`);
    assert.deepEqual(lines(binary, ['--', 'cargo', 'test', '--no-fail-fast']), plain, 'cargo test');
    // What a binary reports is on standard output and Cargo's line for it on
    // standard error, so `cargo test > results.txt` holds the reports alone.
    // Supercov wrote both to standard error.
    const reported = spawnSync(binary, ['--', 'cargo', 'test', '--no-fail-fast'], { cwd: root, encoding: 'utf8', env: { ...process.env, NO_COLOR: '1', CI: '1' } });
    assert.match(reported.stdout, /^running 4 tests$/mu, reported.stdout);
    assert.match(reported.stdout, /^test result: FAILED\. 1 passed; 2 failed; 1 ignored;/mu, reported.stdout);
    assert.doesNotMatch(reported.stdout, /Running|Doc-tests/u, reported.stdout);
    assert.match(uncoloured(reported.stderr), /^ {5}Running unittests src[\\/]lib\.rs /mu, reported.stderr);
    assert.doesNotMatch(reported.stderr, /^running \d+ tests?$/mu, reported.stderr);
    // The tests marked `#[ignore]` alone: two binaries and the doctests each
    // report that they ran none of theirs. This failed outright, on "the pass
    // for doctest … ran 0 doctest(s) instead of that one alone".
    const ignored = lines('cargo', ['test', '--', '--ignored'], { passes: true });
    for (const expected of [
      'running 1 test',
      'test tests::is_slow ... ok',
      'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished',
    ]) assert.ok(ignored.map(uncoloured).includes(expected), `cargo test -- --ignored: ${expected}\n${ignored.join('\n')}`);
    assert.deepEqual(lines(binary, ['--', 'cargo', 'test', '--', '--ignored'], { passes: true }), ignored, 'cargo test -- --ignored');
    console.log('[failure-output] cargo test reads as it does without Supercov');
  },
};

languages.dart = () => {
  const root = project({
    'pubspec.yaml': 'name: shop\npublish_to: none\n\nenvironment:\n  sdk: ^3.0.0\n\ndev_dependencies:\n  test: ^1.24.0\n',
    // A `switch` and a loop first, whose probes stand before the lines below.
    'lib/crypto.dart': "int kind(String key) {\n  for (final length in [0, 4]) {\n    if (key.length == length || length > 9) return length;\n  }\n  return switch (key.length) { > 9 => 2, _ => 1 };\n}\n\nString seal(String key, String body) {\n  if (key.length < 4) {\n    throw ArgumentError('key too short');\n  }\n  return kind(key) == 4 ? body.toUpperCase() : body;\n}\n",
    'test/crypto_test.dart': "import 'package:shop/crypto.dart';\nimport 'package:test/test.dart';\n\nvoid main() {\n  test('refuses a short key', () => expect(seal('ab', 'x'), 'X'));\n  test('compares', () {\n    expect(seal('abcd', 'y'), 'Z');\n  });\n}\n",
  });
  // On Windows Flutter's `dart` is a batch file, which node starts by a shell.
  const dart = process.platform === 'win32' ? 'dart.exe' : 'dart';
  const got = spawnSync(dart, ['pub', 'get'], { cwd: root, encoding: 'utf8' });
  assert.equal(got.status, 0, `failure-output needs Dart on PATH: ${got.error ?? got.stderr}`);
  compare('dart test', root, dart, ['test', '--reporter=expanded', '--concurrency=1'], {
    // A probe moves what follows it on its line, never to another line.
    tidy: (line) => line.replace(/^\d\d:\d\d /u, '').replace(/( \d+):\d+ *(?= |$)/u, '$1'),
    expects: [/^ *package:shop\/crypto\.dart 10 +seal$/u, /^ *test[\\/]crypto_test\.dart 7 +main\.<fn>$/u],
  });
};

languages.php = () => {
  const php = process.env.SUPERCOV_PHP ?? 'php';
  const root = project({
    'composer.json': '{ "autoload": { "files": ["src/crypto.php"] } }\n',
    'phpunit.xml': '<phpunit bootstrap="vendor/autoload.php" colors="false" cacheResult="false" displayDetailsOnTestsThatTriggerWarnings="true">\n  <testsuites><testsuite name="all"><directory>tests</directory></testsuite></testsuites>\n</phpunit>\n',
    // A `match` and a loop first, whose probes stand before the lines below.
    'src/crypto.php': "<?php\n\nfunction kind(string $key): int\n{\n    foreach ([0, 4] as $at => $length) {\n        if (strlen($key) === $length || $at > 3) {\n            return $at;\n        }\n    }\n    return 2;\n}\n\nfunction seal(string $key, string $body): string\n{\n    if (strlen($key) < 4) {\n        throw new InvalidArgumentException('key too short');\n    }\n\n    return kind($key) === 1 ? strtoupper($body) : trigger_error('a long key', E_USER_WARNING);\n}\n",
    'tests/CryptoTest.php': "<?php\n\nuse PHPUnit\\Framework\\TestCase;\n\nfinal class CryptoTest extends TestCase\n{\n    public function testRefusesAShortKey(): void\n    {\n        $sealed = seal('ab', 'x');\n        $this->assertSame('X', $sealed);\n    }\n\n    public function testCompares(): void\n    {\n        $this->assertSame('Z', seal('abcd', 'y'));\n    }\n\n    public function testWarns(): void\n    {\n        $this->assertTrue((bool) seal('abcdef', 'y'));\n    }\n}\n",
  });
  composerInstall(root, { 'phpunit/phpunit': '*' });
  compare('PHPUnit', root, php, ['vendor/bin/phpunit'], {
    tidy: (line) => (line.startsWith('Time: ') ? '' : line),
    expects: [/[\\/]src[\\/]crypto\.php:16$/u, /[\\/]tests[\\/]CryptoTest\.php:15$/u, /[\\/]src[\\/]crypto\.php:19$/u],
  });
};

// Each test framework tells Supercov of its tests in a way of its own, and
// writes a failure in one of its own too. These are the newest of each; the
// C# gate has older ones.
languages.csharp = () => {
  const framework = `net${spawnSync('dotnet', ['--version'], { encoding: 'utf8' }).stdout.split('.')[0]}.0`;
  const tests = (packages, more = '') => `<Project Sdk="Microsoft.NET.Sdk">\n  <PropertyGroup><TargetFramework>${framework}</TargetFramework>${more}</PropertyGroup>\n  <ItemGroup>\n${Object.entries({ 'Microsoft.NET.Test.Sdk': '18.13.0', ...packages }).map(([name, version]) => `    <PackageReference Include="${name}" Version="${version}" />\n`).join('')}    <ProjectReference Include="../../src/Shop/Shop.csproj" />\n  </ItemGroup>\n</Project>\n`;
  const suite = (head, mark, equal) => `${head}\n    ${mark}\n    public void RefusesAShortKey()\n    {\n        var sealed_ = Crypto.Seal("ab", "x");\n        ${equal('"X"', 'sealed_')};\n    }\n\n    ${mark}\n    public void Compares()\n    {\n        ${equal('"Z"', 'Crypto.Seal("abcd", "y")')};\n    }\n\n    ${mark}\n    public async System.Threading.Tasks.Task FailsLater()\n    {\n        await System.Threading.Tasks.Task.Yield();\n        ${equal('"B"', 'await Crypto.SealLater(null)')};\n    }\n}\n`;
  const root = project({
    'src/Shop/Shop.csproj': `<Project Sdk="Microsoft.NET.Sdk">\n  <PropertyGroup><TargetFramework>${framework}</TargetFramework></PropertyGroup>\n</Project>\n`,
    // A loop and a condition of two parts first, whose probes stand before the lines below.
    'src/Shop/Crypto.cs': 'using System;\nusing System.Threading.Tasks;\n\nnamespace Shop;\n\npublic static class Crypto\n{\n    static int Kind(string key)\n    {\n        foreach (var length in new[] { 0, 4 })\n        {\n            if (key.Length == length || length > 4 && key != "") return length;\n        }\n        return 2;\n    }\n\n    public static string Seal(string key, string body)\n    {\n        if (key.Length < 4)\n        {\n            throw new ArgumentException("key too short", nameof(key));\n        }\n        return Kind(key) == 4 ? body.ToUpperInvariant() : body;\n    }\n\n    public static async Task<string> SealLater(string key)\n    {\n        await Task.Delay(20);\n        return Seal(key ??\n            throw new InvalidOperationException("no key"), "b");\n    }\n}\n',
    'tests/Xunit2/Xunit2.csproj': tests({ xunit: '2.9.3', 'xunit.runner.visualstudio': '2.8.2' }),
    'tests/Xunit2/CryptoTests.cs': suite('using Shop;\nusing Xunit;\n\npublic class CryptoTests\n{', '[Fact]', (a, b) => `Assert.Equal(${a}, ${b})`),
    'tests/Xunit3/Xunit3.csproj': tests({ 'xunit.v3.mtp-off': '4.0.4', 'xunit.runner.visualstudio': '4.0.2' }, '<OutputType>Exe</OutputType>'),
    'tests/Xunit3/CryptoTests.cs': suite('using Shop;\nusing Xunit;\n\npublic class CryptoTests\n{', '[Fact]', (a, b) => `Assert.Equal(${a}, ${b})`),
    'tests/NUnit5/NUnit5.csproj': tests({ NUnit: '5.0.0', NUnit3TestAdapter: '6.4.0' }),
    'tests/NUnit5/CryptoTests.cs': suite('using NUnit.Framework;\nusing Shop;\n\npublic class CryptoTests\n{', '[Test]', (a, b) => `Assert.That(${b}, Is.EqualTo(${a}))`),
    'tests/MSTest4/MSTest4.csproj': tests({ 'MSTest.TestFramework': '4.5.3', 'MSTest.TestAdapter': '4.5.3' }),
    'tests/MSTest4/CryptoTests.cs': suite('using Microsoft.VisualStudio.TestTools.UnitTesting;\nusing Shop;\n\n[TestClass]\npublic class CryptoTests\n{', '[TestMethod]', (a, b) => `Assert.AreEqual(${a}, ${b})`),
  });
  for (const tested of ['Xunit2', 'Xunit3', 'NUnit5', 'MSTest4']) {
    compare(tested, root, 'dotnet', ['test', `tests/${tested}`], {
      // How long things took, and what NuGet had to do before them.
      tidy: (line) =>
        /^\s+(?:Determining projects to restore|Restored |All projects are up-to-date|\d+ of \d+ projects are)/u.test(line)
          ? ''
          : line.replace(/\[(?:< )?[\d.]+ (?:m?s|sec)\]|\[xUnit\.net [\d:.]+\]|, Duration: (?:< )?[\d.]+ m?s|(?:Total|Test execution) time: .*/gu, ''),
      expects: [/ in .*[\\/]src[\\/]Shop[\\/]Crypto\.cs:line 21$/u, / in .*[\\/]tests[\\/]\w+[\\/]CryptoTests\.cs:line \d+$/u, / in .*[\\/]src[\\/]Shop[\\/]Crypto\.cs:line 29$/u],
    });
    const run = spawnSync(binary, ['runs', 'latest', '--json'], { cwd: root, encoding: 'utf8' });
    assert.equal(JSON.parse(run.stdout).data.testOutcomes.failed, 3, `${tested}: each test is told apart\n${run.stdout}`);
  }
};

// `assert` prints its argument as it is written, with the file and the line:
// one in the measured file, one in the test, and an exception nobody catches.
languages.cpp = () => {
  const root = project({
    'Makefile': 'CXX ?= c++\nall_tests: tests/crypto_test.cpp src/crypto.cpp\n\t@$(CXX) -std=c++11 -o $@ $^\n\ntest: refuses compares throws\nrefuses compares throws: all_tests\n\t@./all_tests $@\n.PHONY: test refuses compares throws\n',
    'src/crypto.cpp': '#include <cassert>\n#include <cstring>\n#include <stdexcept>\n\nint seal(const char *key, int body)\n{\n    assert(std::strlen(key) >= 4 && "key too short" && body != 7);\n    if (body < 0 || body > 9)\n        throw std::out_of_range(__FILE__);\n    return body + 1;\n}\n',
    'tests/crypto_test.cpp': '#include <cassert>\n#include <string>\n\nint seal(const char *key, int body);\n\nint main(int, char **words)\n{\n    const std::string which = words[1];\n    if (which == "refuses")\n        return seal("ab", 1);\n    if (which == "throws")\n        return seal("abcd", 10);\n    assert(seal("abcd", 1) == 3);\n}\n',
  });
  compare('assert', root, 'make', ['-k', 'test'], {
    // On Windows it says the name it was started by, which has its ending.
    tidy: (line) => line.replace(/^make\.EXE: /u, 'make: '),
    expects: [/\bcrypto\.cpp.*\b7\b/u, /\bcrypto_test\.cpp.*\b13\b/u, /src\/crypto\.cpp$/u],
  });
};

// XCTest's failures and Swift Testing's, and an error that a test throws. A
// condition of two parts and a loop stand before the lines the tests name.
languages.swift = () => {
  const root = project({
    'Package.swift': '// swift-tools-version: 6.0\nimport PackageDescription\n\nlet package = Package(\n    name: "Shop",\n    platforms: [.macOS(.v13)],\n    targets: [\n        .target(name: "Shop"),\n        .testTarget(name: "ShopTests", dependencies: ["Shop"]),\n    ]\n)\n',
    'Sources/Shop/Crypto.swift': 'public struct ShortKey: Error {}\n\nfunc kind(_ key: String) -> Int {\n    for length in [0, 4] {\n        if key.count == length || length > 4 && key != "" { return length }\n    }\n    return 2\n}\n\npublic func seal(_ key: String, _ body: String) throws -> String {\n    if key.count < 4 { throw ShortKey() }\n    return kind(key) == 4 ? body.uppercased() : body\n}\n\npublic func sealLater(_ key: String?) async throws -> String {\n    try await Task.sleep(nanoseconds: 1_000_000)\n    return try seal(key ?? "", "b")\n}\n',
    'Tests/ShopTests/CryptoTests.swift': 'import XCTest\n\n@testable import Shop\n\nfinal class CryptoTests: XCTestCase {\n    func testCompares() throws {\n        XCTAssertEqual(try seal("abcd", "y"), "Z")\n    }\n\n    func testFailsLater() async throws {\n        let sealed = try await sealLater(nil)\n        XCTAssertEqual(sealed, "B")\n    }\n\n    func testRefusesAShortKey() throws {\n        XCTAssertEqual(try seal("ab", "x"), "X")\n    }\n}\n',
    'Tests/ShopTests/SealTests.swift': 'import Testing\n\n@testable import Shop\n\n@Suite(.serialized) struct SealTests {\n    @Test func compares() throws {\n        #expect(try seal("abcd", "y") == "Z")\n    }\n\n    @Test func failsLater() async throws {\n        let sealed = try await sealLater(nil)\n        #expect(sealed == "B")\n    }\n}\n',
  });
  compare('XCTest and Swift Testing', root, 'swift', ['test'], {
    // How far the build is and how long things took. Swift Testing starts its
    // lines with a sign that says how it can draw.
    tidy: (line) =>
      /^\[(?:\d+\s?\/\s?\d+\]|[A-Z][\w-]*:?(?: [^\]]*)?\]$)|^(?:Building for|Build complete|Compiling|Fetching|warning: 'shop')/u.test(line)
        ? ''
        : line.replaceAll(/\d{4}-\d\d-\d\d (?:at )?\d\d:\d\d:\d\d\.\d+|\(?\d+[.,]\d+\)? (?:\(\d+[.,]\d+\) )?sec(?:onds|s)?|0x[0-9a-f]+/gu, ''),
    expects: [/Tests[\\/]ShopTests[\\/]CryptoTests\.swift:7: error: /u, /: error: .*testFailsLater.*ShortKey/u, / at SealTests\.swift:7:9: /u],
  });
  const run = spawnSync(binary, ['runs', 'latest', '--json'], { cwd: root, encoding: 'utf8' });
  assert.equal(JSON.parse(run.stdout).data.testOutcomes.failed, 5, `each test is told apart\n${run.stdout}`);
};

const moduleSource = 'export function seal(key, body) {\n  if (key.length < 4) {\n    throw new Error("key too short");\n  }\n  return { key, body: body.toUpperCase() };\n}\n';
languages.node = () => {
  const root = project({
    'package.json': '{ "name": "shop", "private": true, "type": "module" }\n',
    'src/crypto.js': moduleSource,
    'test/crypto.test.js': 'import test from "node:test";\nimport assert from "node:assert/strict";\nimport { seal } from "../src/crypto.js";\n\ntest("refuses a short key", () => {\n  const sealed = seal("ab", "x");\n  assert.equal(sealed.body, "X");\n});\n\ntest("compares", () => {\n  assert.equal(seal("abcd", "y").body, "Z");\n});\n\ntest("fails later", async () => {\n  await new Promise((settle) => setTimeout(settle, 1));\n  assert.deepEqual(seal("abcd", "z"), { key: "abcd", body: "z" });\n});\n',
  });
  compare('node:test', root, process.execPath, ['--test', '--test-reporter=spec', 'test/crypto.test.js'], {
    tidy: (line) => line.replace(/\(\d+(?:\.\d+)?ms\)/u, '').replace(/duration_ms [\d.]+/u, 'duration_ms'),
    expects: [/^\s+at seal \(file:\/\/.*\/src\/crypto\.js:3:11\)$/u, /^\s+at TestContext\.<anonymous> \(file:\/\/.*\/test\/crypto\.test\.js:11:10\)$/u],
  });
  nodeAssertions();
  nodePrograms();
};
// Every way a failed assertion and a thrown error of node:test's own reach
// its report, from a test file and from a measured file, in both module
// systems. Before this, on 5.2.13:
//   - `assert(value)` read `false == true` on Node 24, and as Supercov's own
//     `run(target, thisArgument, argumentsList)` on Node 20 and 22, for the
//     expression as its author wrote it.
//   - A measured file with an assertion of its own had two source maps, and
//     Node read the wrong one: its frames named lines of the copy.
//   - A frame read `Object.exports.boom` for `exports.boom`, and one of a
//     getter `Thing.get deep` for `get deep [as deep]`.
function nodeAssertions() {
  const body = `const strict = assert.strict;
test('member', () => { assert.ok(1 === 2); });
test('call', () => {
  assert(check(3) === 4);
});
test('named', () => { ok(null); });
test('multi line', () => {
  assert.ok(
    [1, 2]
      .includes(3)
  );
});
test('two on a line', () => { assert.ok(true); assert.ok(0 > 1); assert.ok(false); });
test('in a measured file', () => { check(1); });
test('strict in a measured file', () => { checkStrict({ a: 1, b: '' }); });
test('undefined message', () => { checkStrict(0); });
test('in a measured CommonJS file', () => { shelf.check(1); });
test('thrown by a measured CommonJS file', () => { shelf.boom(1); });
test('of the context', (t) => { t.assert.ok(1 === 3); });
test('of the context in a measured file', (t) => { withContext(t, 2); });
test('strict', () => { strict(0); });
test('strict member', () => { assert.strict.ok(0); });
test('awaited', async () => { assert.ok(await Promise.resolve(0)); });
test('awaited call', async () => { assert(await Promise.resolve('')); });
test('optional', () => { assert?.ok(''); });
test('computed', () => { assert['ok'](NaN); });
test('no arguments', () => { assert.ok(); });
test('null message', () => { assert.ok(0, null); });
test('its own error', () => { assert.ok(0, new RangeError('mine')); });
test('percent signs', () => { assert.ok('' + '%s %d' === '%'); });
test('parentheses', () => { assert.ok(/[)(]/.test('a') || ')' === '(' || \`\${1})\` === '2'); });
test('equal', () => { assert.equal(1, 2); });
test('deep', () => { assert.deepStrictEqual({ a: 1 }, { a: 2 }); });
test('throws', () => { assert.throws(() => boom(0)); });
test('rejects', async () => { await assert.rejects(later(0)); });
test('later', async () => { await later(2); });
test('getter', () => { new Thing({}).deep; });
describe('suite', () => { beforeEach(() => {}); it('one', () => { boom(3); }); it('two', () => { assert(false); }); });
test('a', () => {}); test('b', () => { boom('b'); }); test('c', () => { assert.ok(0); });
test('in a callback', () => { [0].forEach((value) => assert(value)); });
test('as a callback', () => { [0].forEach(assert); });
test('after a promise', async () => { await Promise.resolve(0).then(assert); });
test('caught', () => { try { assert.ok(1 > 2); } catch (error) { console.log('message', JSON.stringify(error.message), error.generatedMessage, error.code, error.operator, error.actual, error.expected); } });
`;
  const root = project({
    'package.json': '{ "name": "shop", "private": true, "type": "module" }\n',
    'src/stock.js': `import assert from 'node:assert';
import strict from 'node:assert/strict';
export function check(value) {
  assert(value > 2 && value < 100);
  return value;
}
export function checkStrict(value) { if (!value) strict.ok(value, undefined); strict.ok(value && value.a ? value.b : 0); }
export function boom(x) { if (x) throw new Error('boom ' + x); return 1; }
export const later = async (x) => { await null; if (x > 1 || x < -1) throw new TypeError(\`later \${x}\`); };
export function withContext(t, x) { t.assert.ok(x > 3 && x < 5); }
export class Thing { constructor(v) { this.v = v; } get deep() { return this.v ? this.v.deep.er : 0; } }
`,
    'src/shelf.cjs': `'use strict';
const assert = require('assert');
exports.check = function check(value) {
  assert(value > 2 && value < 100);
  return value;
};
exports.boom = (x) => { if (x) throw new Error('cjs boom ' + x); return 1; };
`,
    'test/module.test.js': `import test, { beforeEach, describe, it } from 'node:test';
import assert, { ok } from 'node:assert';
import { check, checkStrict, boom, later, withContext, Thing } from '../src/stock.js';
import shelf from '../src/shelf.cjs';
${body}`,
    'test/common.test.cjs': `const test = require('node:test'); const { beforeEach, describe, it } = test;
const assert = require('node:assert'); const { ok } = assert;
const { check, checkStrict, boom, later, withContext, Thing } = require( '../src/stock.js');
const shelf = require('../src/shelf.cjs');
${body}`,
  });
  for (const file of ['module.test.js', 'common.test.cjs'])
    compare(`node:test, ${file}`, root, process.execPath, ['--test', '--test-reporter=spec', `test/${file}`], {
      tidy: (line) => line.replace(/\(\d+(?:\.\d+)?ms\)/u, '').replace(/duration_ms [\d.]+/u, 'duration_ms'),
      expects: [/^\s+assert\(check\(3\) === 4\)$/u, /^\s+assert\(value > 2 && value < 100\)$/u, /^\s+at exports\.boom \(.*\/src\/shelf\.cjs:7:\d+\)$/u],
    });
}
// What Node prints of a program that ends in an error, and what a program
// reads of its own stacks. Before this, on 5.2.13, an import of a name that
// is not there was reported on the copy's line, a stack named a file of ES
// modules by its path, and one read after \`Error.prepareStackTrace\` was put
// back named the copy's lines.
function nodePrograms() {
  const root = project({
    'package.json': '{ "name": "shop", "private": true, "type": "module" }\n',
    'src/deep.js': `export function deep(a) {
  if (a && a.b) { return deep(a.b); }
	/* after a tab */ const error = a && a.c ? new TypeError('deep') : new Error('none'); throw error;
}
export const outer = (x) => x ? [1].map(() => deep(x)) : 0;
`,
    'src/shelf.cjs': 'module.exports = Object.assign((x) => { if (x || !x) throw new Error("shelf"); }, { size: 1 });\n',
    'src/throws.js': 'import { outer } from "./deep.js";\nconst a = 1;\nouter(a ? { b: { c: 1 } } : 0);\n',
    'src/rejects.js': 'const later = async (x) => { await null; if (x || a) throw new RangeError("rejected"); };\nconst a = 1;\nlater(a ? 1 : 0);\n',
    'src/no-export.js': 'import { outer } from "./deep.js"; const a = outer ? 1 : 2;\n\timport { gone, outer as again } from "./deep.js";\nconsole.log(a, gone, again);\n',
    'src/no-common-export.js': 'import { shelf } from "./shelf.cjs";\nconsole.log(shelf);\n',
    'src/fails.js': 'const a = 1;\nexport const b = a ? 2 : 3;\nif (a) throw new (class NoneError extends Error { of = b; })("at once");\n',
    'src/requires.cjs': 'const a = 1;\nrequire(a ? "./fails.js" : "./deep.js");\n',
    'src/requires-no-export.cjs': 'const a = 1;\nrequire(a ? "./no-export.js" : "./deep.js");\n',
    'src/reads.js': `import module, { findSourceMap } from 'node:module';
import util, { getCallSites } from 'node:util';
import vm from 'node:vm';
import { outer } from './deep.js';
import shelf from './shelf.cjs';
const own = (stack) => String(stack).split('\\n').filter((line) => !/node:/.test(line)).join('\\n');
const stack = (x) => { try { outer(x ? { b: { c: 1 } } : { b: 1 }); } catch (error) { return own(error.stack); } };
console.log(stack(1), process.sourceMapsEnabled, module.getSourceMapsSupport?.());
console.log(getCallSites().filter((site) => !site.scriptName.startsWith('node:')).map((site) => [site.functionName, site.lineNumber, site.columnNumber ?? site.column]));
(function named(a) { console.log(util.getCallSites(a ? 2 : 1).map((site) => [site.functionName, site.lineNumber, site.columnNumber ?? site.column])); })(1);
console.log((function deep(n) { return n ? deep(n - 1) : util.getCallSites().length; })(20), (function deep(n) { return n ? deep(n - 1) : util.getCallSites(200).length > 20; })(20));
for (const wrong of [[0], [201], ['x'], [1, 2]]) try { util.getCallSites(...wrong); } catch (error) { console.log(error.code, error.message); }
try { shelf(1); } catch (error) { console.log(own(error.stack)); }
try { eval('shelf(2)'); } catch (error) { console.log(own(error.stack)); }
try { new Function('f', 'f({ b: 1 })')(outer); } catch (error) { console.log(own(error.stack)); }
const { prepareStackTrace } = Error;
Error.prepareStackTrace = (error, sites) => sites.length > 3 ? sites[0].getFunctionName() : 'short';
console.log(stack(1));
Error.prepareStackTrace = prepareStackTrace;
console.log(stack(1));
class Mine extends Error {}
Mine.prepareStackTrace = () => 'mine';
console.log(Object.keys(Mine), Error.prepareStackTrace === prepareStackTrace, own(new Mine('mine').stack));
process.setSourceMapsEnabled(false);
console.log(process.sourceMapsEnabled, stack(1));
process.setSourceMapsEnabled(true);
console.log(process.sourceMapsEnabled, stack(1));
process.setSourceMapsEnabled(false);
console.log(process.sourceMapsEnabled, stack(1));
globalThis.outer = outer;
try { new vm.Script('outer({ b: 1 })', { filename: 'made.js' }).runInThisContext(); } catch (error) { console.log(own(error.stack)); }
throw new AggregateError([new Error('one')], stack(0));
`,
  });
  for (const [file, expected] of [
    ['throws.js', /^\s+at deep \(file:\/\/.*\/src\/deep\.js:3:\d+\)$/u],
    ['rejects.js', /^RangeError: rejected$/u],
    ['no-export.js', /^\s*import \{ gone, outer as again \} from "\.\/deep\.js";$/u],
    // Node 22 explains this one, but not to a process with a `load` hook of anyone's.
    ...(process.versions.node.startsWith('22.') ? [] : [['no-common-export.js', /^import \{ shelf \} from "\.\/shelf\.cjs";$/u]]),
    // From Node 22.12 on.
    ...(process.features.require_module ? [
      ['requires.cjs', /^\s+at file:\/\/.*\/src\/fails\.js:3:14$/u],
      ['requires-no-export.cjs', /^\s*import \{ gone, outer as again \} from "\.\/deep\.js";$/u],
    ] : []),
    ['reads.js', /^\s+at eval \(eval at <anonymous> \(file:\/\/.*\/src\/reads\.js:14:7\), <anonymous>:1:1\)$/u],
  ])
    compare(`node src/${file}`, root, process.execPath, [`src/${file}`], {
      tidy: (line) => {
        // How Node comes to load a program is another way with an `--import`.
        // A `require` goes through a function of Supercov's.
        const loading = file.startsWith('requires') ? /^\s+at .*(?:node:|[\\/]\.supercov[\\/]node_modules[\\/])/u : /^\s+at .*node:(?:internal\/(?:main|modules)\/|diagnostics_channel:)/u;
        // Node names the file of a fatal error by its URL, or by its path where a map does.
        return loading.test(line) ? '' : line.replace(/^(?:file:\/\/)?(\/.*:\d+)$/u, '$1');
      },
      expects: [expected],
    });
}
// AVA is the repository's own; a project reaches it as an installed one would.
languages.ava = () => {
  const root = project({
    'package.json': '{ "name": "shop", "private": true, "type": "module" }\n',
    '.gitignore': 'node_modules\n.supercov\n',
    'src/crypto.js': moduleSource,
    'test/crypto.test.js': 'import test from "ava";\nimport { seal } from "../src/crypto.js";\n\ntest("refuses a short key", (t) => {\n  const sealed = seal("ab", "x");\n  t.is(sealed.body, "X");\n});\n\ntest("compares", (t) => {\n  t.is(seal("abcd", "y").body, "Z");\n});\n',
  });
  symlinkSync(resolve(repository, 'node_modules'), resolve(root, 'node_modules'), 'junction');
  compare('AVA', root, process.execPath, [resolve(root, 'node_modules/ava/entrypoints/cli.js'), '--serial'], {
    tidy: (line) => line.replace(/\(\d+(?:\.\d+)?m?s\)/u, ''),
    expects: [/^\s+at seal \(file:\/\/.*\/src\/crypto\.js:3:11\)$/u, /file:\/\/test\/crypto\.test\.js:10:5$/u],
  });
};

// tap is installed from the registry into the project, as the Mocha gate
// installs Mocha: 21, which prints through @tapjs/stack and its own
// reporter, and 16, which prints through libtap and stack-utils.
//
// Before this an application frame under tap 21 read
// `../../../../src/crypto.js:3:11`. Under tap 16 it was the project's whole
// path, with tap's own frames listed after it: Supercov loaded libtap before
// tap had told it which frames are tap's.
languages.tap = () => {
  for (const [version, files, args] of [
    ['21', {
      'package.json': '{ "name": "shop", "private": true, "type": "module" }\n',
      'src/crypto.js': moduleSource,
      'test/crypto.test.js': 'import t from "tap";\nimport { seal } from "../src/crypto.js";\n\nt.test("refuses a short key", async (t) => {\n  const sealed = seal("ab", "x");\n  t.equal(sealed.body, "X");\n});\n\nt.test("compares", async (t) => {\n  t.equal(seal("abcd", "y").body, "Z");\n});\n',
    }, ['run', '--disable-coverage', '--reporter=base', 'test/crypto.test.js']],
    ['16', {
      'package.json': `{ "name": "shop", "private": true, "overrides": { "@babel/core": "${babelCore}" } }\n`,
      'src/crypto.js': 'function seal(key, body) {\n  if (key.length < 4) {\n    throw new Error("key too short");\n  }\n  return { key, body: body.toUpperCase() };\n}\nmodule.exports = { seal };\n',
      'test/crypto.test.js': 'const t = require("tap");\nconst { seal } = require("../src/crypto.js");\n\nt.test("refuses a short key", async (t) => {\n  const sealed = seal("ab", "x");\n  t.equal(sealed.body, "X");\n});\n\nt.test("compares", async (t) => {\n  t.equal(seal("abcd", "y").body, "Z");\n});\n',
    }, ['--no-coverage', '--reporter=base', 'test/crypto.test.js']],
  ]) {
    const root = project({ ...files, '.gitignore': 'node_modules\n.supercov\n.tap\n.nyc_output\n' });
    installFixture(root, [`tap@${version}`]);
    const entry = JSON.parse(readFileSync(resolve(root, 'node_modules/tap/package.json'), 'utf8')).bin;
    compare(`tap ${version}`, root, process.execPath, [resolve(root, 'node_modules/tap', typeof entry === 'string' ? entry : entry.tap), ...args], {
      // How long the file and the run took; tap 16 writes zero-width
      // spaces around a figure.
      tidy: (line) => line.replace(/[\s\u200b]*[\d.]+m?s\u200b*$/u, ''),
      expects: [/^\s*seal \(src[\\/]crypto\.js:3:11\)$/u, /^\s*(?:> )?3\s*\|?\s+throw new Error\("key too short"\);$/u],
    });
  }
};

const asked = process.argv.slice(2);
assert.ok(asked.length > 0 && asked.every((name) => languages[name]), `usage: failure-output.mjs ${Object.keys(languages).join(' ')}`);
for (const name of asked) languages[name]();
