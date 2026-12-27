<?php

// Has PHPUnit 10.1 or later run the tests a mutant needs.

declare(strict_types=1);

use PHPUnit\Event\Facade;
use PHPUnit\Event\TestRunner\ExecutionStarted;
use PHPUnit\Event\TestRunner\ExecutionStartedSubscriber;
use PHPUnit\Framework\TestSuite;
use PHPUnit\Runner\CodeCoverage;
use PHPUnit\TestRunner\TestResult\Facade as Results;
use PHPUnit\TextUI\Configuration\Configuration;
use PHPUnit\TextUI\Configuration\Registry;
use PHPUnit\TextUI\ShellExitCodeCalculator;
use PHPUnit\TextUI\TestRunner;

final class PHPUnit_SupercovEvents implements PHPUnit_SupercovRunner
{
    /** @var PHPUnit_SupercovSuite */
    public $suite;

    private TestSuite $all;

    private ?bool $strict = null;

    /** Takes over where PHPUnit is about to begin with its first test. */
    public static function watch(): void
    {
        Facade::instance()->registerSubscriber(new class () implements ExecutionStartedSubscriber {
            private bool $begun = false;

            public function notify(ExecutionStarted $event): void
            {
                foreach ($this->begun ? [] : debug_backtrace() as $frame) {
                    if (($frame['class'] ?? '') === TestRunner::class && $frame['function'] === 'run') {
                        foreach ($frame['args'] as $argument) {
                            if ($argument instanceof TestSuite) {
                                $this->begun = true;
                                PHPUnit_Supercov::takeOver(new PHPUnit_SupercovEvents($argument));
                            }
                        }
                    }
                }
            }
        });
    }

    public function __construct(TestSuite $all)
    {
        $this->all = $all;
        $this->suite = new PHPUnit_SupercovSuite($all, static function (object $test): array {
            return method_exists($test, 'valueObjectForEvents')
                ? PHPUnit_SupercovTest::names($test->valueObjectForEvents())
                : [spl_object_hash($test), ''];
        });
        // What the command measures of the tests is not wanted here.
        if (method_exists(CodeCoverage::class, 'instance') && CodeCoverage::instance()->isActive()) {
            CodeCoverage::instance()->deactivate();
        }
    }

    public function run(array $tests): void
    {
        if ($tests !== []) {
            $this->suite->keep($tests);
            $this->all->run();
        }
    }

    public function fails(): bool
    {
        $configuration = Registry::get();
        $given = [];
        $parameters = (new ReflectionMethod(ShellExitCodeCalculator::class, 'calculate'))->getParameters();
        foreach ($parameters as $parameter) {
            $name = $parameter->getName();
            $given[] = match ((string) $parameter->getType()) {
                Configuration::class => $configuration,
                'bool' => method_exists($configuration, $name) && $configuration->{$name}(),
                default => Results::result(),
            };
        }
        return (new ShellExitCodeCalculator())->calculate(...$given) !== 0;
    }

    public function isStrict(): bool
    {
        if ($this->strict === null) {
            $configuration = Registry::get();
            $this->strict = false;
            foreach (get_class_methods($configuration) as $method) {
                if (str_starts_with($method, 'failOn') && $method !== 'failOnEmptyTestSuite') {
                    $this->strict = $this->strict || $configuration->{$method}() === true;
                }
            }
        }
        return $this->strict;
    }
}
