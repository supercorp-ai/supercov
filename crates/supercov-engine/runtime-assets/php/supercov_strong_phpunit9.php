<?php

// Has PHPUnit 9 or before run the tests a mutant needs.

declare(strict_types=1);

use PHPUnit\Framework\Test;
use PHPUnit\Framework\TestResult;
use PHPUnit\Framework\TestSuite;
use PHPUnit\TextUI\TestRunner;

require_once __DIR__ . '/supercov_phpunit9.php';

final class PHPUnit_SupercovResults implements PHPUnit_SupercovRunner
{
    /** @var PHPUnit_SupercovSuite */
    public $suite;

    /** @var TestSuite */
    private $all;

    /** @var TestResult */
    private $result;

    /** @var array What the command was given and the configuration says. */
    private $arguments = [];

    public function __construct(TestSuite $all, TestResult $result)
    {
        $this->all = $all;
        $this->suite = new PHPUnit_SupercovSuite($all, static function (Test $test): array {
            return PHPUnit_SupercovListener::names($test);
        });
        foreach (debug_backtrace() as $frame) {
            if (is_a($frame['class'] ?? '', TestRunner::class, true) && $frame['function'] === 'run') {
                $this->arguments = $frame['args'][1] ?? [];
            }
        }
        // One of our own, which nothing else hears of, and without what the
        // command measures of the tests.
        $this->result = clone $result;
        $own = ['listeners' => [new PHPUnit_SupercovListener()], 'codeCoverage' => null];
        foreach ($own as $name => $value) {
            $property = new ReflectionProperty(TestResult::class, $name);
            if (PHP_VERSION_ID < 80100) {
                $property->setAccessible(true);
            }
            $property->setValue($this->result, $value);
        }
    }

    public function run(array $tests): void
    {
        if ($tests !== []) {
            $this->suite->keep($tests);
            $this->all->run($this->result);
        }
    }

    public function fails(): bool
    {
        $result = $this->result;
        return !$result->wasSuccessful()
            || ($this->asks('failOnRisky') && !$result->allHarmless())
            || ($this->asks('failOnIncomplete') && $result->notImplementedCount() > 0)
            || ($this->asks('failOnSkipped') && $result->skippedCount() > 0);
    }

    public function isStrict(): bool
    {
        // A warning is enough.
        return true;
    }

    private function asks(string $what): bool
    {
        return ($this->arguments[$what] ?? false) === true;
    }
}
