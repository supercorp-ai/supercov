<?php
// What the coverage run and the mutation run share in PHPUnit 9, whose hooks do
// not hand out the suite or the result.
declare(strict_types=1);

use PHPUnit\Framework\AssertionFailedError;
use PHPUnit\Framework\Test;
use PHPUnit\Framework\TestCase;
use PHPUnit\Framework\TestListener;
use PHPUnit\Framework\TestResult;
use PHPUnit\Framework\TestSuite;
use PHPUnit\Framework\Warning;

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
                $number = self::$numbers[self::id($test)] ??= count(self::$numbers);
                if (getenv('SUPERCOV_COVERS') !== false && $test instanceof TestCase) {
                    require_once __DIR__ . '/covers.php';
                    SupercovCovers::add($number, $test::class, $test->getName(false));
                }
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

/** Tells when a test starts and ends. */
final class SupercovListener implements TestListener
{
    public function __construct(private Closure $start, private Closure $end)
    {
    }

    public function startTest(Test $test): void
    {
        ($this->start)($test);
    }

    public function endTest(Test $test, float $time): void
    {
        ($this->end)($test);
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
