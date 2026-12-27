<?php

// Tells Supercov of each test PHPUnit 9 and before run, by the listener its
// `TestResult` in the copy asks for (`PHPUnit_Supercov::listen`).

declare(strict_types=1);

use PHPUnit\Framework\AssertionFailedError;
use PHPUnit\Framework\Test;
use PHPUnit\Framework\TestCase;
use PHPUnit\Framework\TestListener;
use PHPUnit\Framework\TestSuite;
use PHPUnit\Framework\Warning;

final class PHPUnit_SupercovListener implements TestListener
{
    public function startTestSuite(TestSuite $suite): void
    {
        if (class_exists($suite->getName(), false)) {
            PHPUnit_Supercov::enterClass($suite->getName(), self::file($suite->getName()));
        }
    }

    public function endTestSuite(TestSuite $suite): void
    {
        if (class_exists($suite->getName(), false)) {
            PHPUnit_Supercov::leaveClass();
        }
    }

    public function startTest(Test $test): void
    {
        PHPUnit_Supercov::begin(...self::names($test));
    }

    /** What `PHPUnit_Supercov::begin` is told of a test. */
    public static function names(Test $test): array
    {
        $class = get_class($test);
        if (!$test instanceof TestCase) {
            // A `.phpt` file, named by where it is.
            return ['', (string) $test->getName()];
        }
        if (strncmp($class, 'PHPUnit\\', 8) === 0) {
            // It stands for a test that cannot be made, and says for which.
            return [$test->toString(), ''];
        }
        if (method_exists($class, 'getPrintableTestCaseName')) {
            // Pest: a class it made up, for a file and descriptions somebody wrote.
            $name = $test->getPrintableTestCaseName() . '::' . $test->getName();
            return [$name, self::file($class), 'p', self::groups($test)];
        }
        return [$class . '::' . $test->getName(), self::file($class), 't', self::groups($test)];
    }

    /** The groups somebody named: PHPUnit has some of its own among them. */
    private static function groups(TestCase $test): array
    {
        return array_filter($test->getGroups(), static function (string $group): bool {
            return $group !== 'default' && strncmp($group, '__phpunit_', 10) !== 0;
        });
    }

    public function endTest(Test $test, float $time): void
    {
        PHPUnit_Supercov::finish($time);
    }

    public function addError(Test $test, Throwable $t, float $time): void
    {
        PHPUnit_Supercov::ended('failed');
    }

    public function addFailure(Test $test, AssertionFailedError $e, float $time): void
    {
        PHPUnit_Supercov::ended('failed');
    }

    public function addSkippedTest(Test $test, Throwable $t, float $time): void
    {
        PHPUnit_Supercov::ended('skipped');
    }

    public function addIncompleteTest(Test $test, Throwable $t, float $time): void
    {
        PHPUnit_Supercov::ended('skipped');
    }

    public function addWarning(Test $test, Warning $e, float $time): void
    {
    }

    public function addRiskyTest(Test $test, Throwable $t, float $time): void
    {
    }

    private static function file(string $class): string
    {
        if (property_exists($class, '__filename')) {
            return Closure::bind(static function (): string {
                return self::$__filename;
            }, null, $class)();
        }
        return (string) (new ReflectionClass($class))->getFileName();
    }
}
