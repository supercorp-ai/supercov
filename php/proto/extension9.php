<?php
// PHPUnit 9: test boundaries from a listener on the run's result.
declare(strict_types=1);

use PHPUnit\Framework\AssertionFailedError;
use PHPUnit\Framework\Test;
use PHPUnit\Framework\TestCase;
use PHPUnit\Framework\TestListener;
use PHPUnit\Framework\TestResult;
use PHPUnit\Framework\TestSuite;
use PHPUnit\Framework\Warning;
use PHPUnit\Runner\AfterLastTestHook;
use PHPUnit\Runner\BeforeFirstTestHook;

final class SupercovTests
{
    /** @var array<string, int> */
    public static array $numbers = [];

    public static function id(Test $test): string
    {
        return $test instanceof TestCase ? $test::class . '::' . $test->getName() : $test::class . '#' . spl_object_id($test);
    }

    /** Numbers the tests in the order the suite holds them. */
    public static function number(TestSuite $suite): void
    {
        foreach ($suite->tests() as $test) {
            if ($test instanceof TestSuite) {
                self::number($test);
            } else {
                self::$numbers[self::id($test)] ??= count(self::$numbers);
            }
        }
    }
}

/** Stands in for the suite's tests to be handed the result they run with. */
final class SupercovEntry implements Test
{
    /** @param Test[] $tests */
    public function __construct(private array $tests, private Closure $run)
    {
    }

    public function count(): int
    {
        return array_sum(array_map(count(...), $this->tests));
    }

    public function run(?TestResult $result = null): TestResult
    {
        ($this->run)($result, $this->tests);
        return $result;
    }

    /** Runs tests the way the suite holding them does, with its settings. */
    public static function pass(TestSuite $suite, array $tests, TestResult $result): void
    {
        $setting = static fn (string $name): mixed => (new ReflectionProperty(TestSuite::class, $name))->getValue($suite);
        foreach ($tests as $test) {
            if ($result->shouldStop()) {
                break;
            }
            if ($test instanceof TestCase || $test instanceof TestSuite) {
                $test->setBeStrictAboutChangesToGlobalState($setting('beStrictAboutChangesToGlobalState'));
                $test->setBackupGlobals($setting('backupGlobals'));
                $test->setBackupStaticAttributes($setting('backupStaticAttributes'));
                $test->setRunTestInSeparateProcess($setting('runTestInSeparateProcess'));
            }
            $test->run($result);
        }
    }

    public static function into(TestSuite $suite, Closure $run): void
    {
        $tests = new ReflectionProperty(TestSuite::class, 'tests');
        $tests->setValue($suite, [new self($tests->getValue($suite), $run)]);
    }
}

function supercov_suite(): TestSuite
{
    foreach (debug_backtrace() as $frame) {
        if (($frame['class'] ?? '') === PHPUnit\TextUI\TestRunner::class && $frame['function'] === 'run') {
            return $frame['args'][0];
        }
    }
    throw new RuntimeException('no suite');
}

final class SupercovListener implements TestListener
{
    public function startTest(Test $test): void
    {
        SupercovRecorder::begin(SupercovTests::$numbers[SupercovTests::id($test)] ??= count(SupercovTests::$numbers));
    }

    public function endTest(Test $test, float $time): void
    {
        SupercovRecorder::finish();
    }

    public function addError(Test $test, Throwable $t, float $time): void
    {
    }

    public function addWarning(Test $test, Warning $e, float $time): void
    {
    }

    public function addFailure(Test $test, AssertionFailedError $e, float $time): void
    {
    }

    public function addIncompleteTest(Test $test, Throwable $t, float $time): void
    {
    }

    public function addRiskyTest(Test $test, Throwable $t, float $time): void
    {
    }

    public function addSkippedTest(Test $test, Throwable $t, float $time): void
    {
    }

    public function startTestSuite(TestSuite $suite): void
    {
    }

    public function endTestSuite(TestSuite $suite): void
    {
    }
}

final class SupercovExtension implements BeforeFirstTestHook, AfterLastTestHook
{
    public function executeBeforeFirstTest(): void
    {
        $suite = supercov_suite();
        SupercovTests::number($suite);
        SupercovEntry::into($suite, static function (TestResult $result, array $tests) use ($suite): void {
            $result->addListener(new SupercovListener());
            SupercovEntry::pass($suite, $tests, $result);
        });
    }

    public function executeAfterLastTest(): void
    {
        file_put_contents(getenv('SUPERCOV_EVIDENCE') . '/tests.json', json_encode(
            ['tests' => array_keys(SupercovTests::$numbers), 'times' => SupercovRecorder::times()],
            JSON_INVALID_UTF8_SUBSTITUTE | JSON_THROW_ON_ERROR | JSON_FORCE_OBJECT,
        ));
    }
}
