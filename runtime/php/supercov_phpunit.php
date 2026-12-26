<?php

// Tells Supercov of each test that PHPUnit 10.1 or later runs, by the events
// it sends. Pest and ParaTest run tests with PHPUnit.

declare(strict_types=1);

use PHPUnit\Event\Code\Test;
use PHPUnit\Event\Facade;
use PHPUnit\Event\Telemetry\HRTime;
use PHPUnit\Event\Test\Errored;
use PHPUnit\Event\Test\ErroredSubscriber;
use PHPUnit\Event\Test\Failed;
use PHPUnit\Event\Test\FailedSubscriber;
use PHPUnit\Event\Test\Finished;
use PHPUnit\Event\Test\FinishedSubscriber;
use PHPUnit\Event\Test\MarkedIncomplete;
use PHPUnit\Event\Test\MarkedIncompleteSubscriber;
use PHPUnit\Event\Test\PreparationStarted;
use PHPUnit\Event\Test\PreparationStartedSubscriber;
use PHPUnit\Event\Test\Skipped;
use PHPUnit\Event\Test\SkippedSubscriber;
use PHPUnit\Event\TestSuite\Finished as SuiteFinished;
use PHPUnit\Event\TestSuite\FinishedSubscriber as SuiteFinishedSubscriber;
use PHPUnit\Event\TestSuite\Skipped as SuiteSkipped;
use PHPUnit\Event\TestSuite\SkippedSubscriber as SuiteSkippedSubscriber;
use PHPUnit\Event\TestSuite\Started as SuiteStarted;
use PHPUnit\Event\TestSuite\StartedSubscriber as SuiteStartedSubscriber;

/** The test being run, if one is. */
final class PHPUnit_SupercovTest
{
    private ?string $id = null;
    private ?HRTime $began = null;

    public function begin(Test $test, HRTime $at): void
    {
        $this->finish($at);
        $this->id = $test->id();
        $this->began = $at;
        PHPUnit_Supercov::begin(...self::names($test));
    }

    /** One that never began, as when it asks for a PHP this is not, begins here. */
    public function ended(Test $test, HRTime $at, string $status): void
    {
        if ($this->id !== $test->id()) {
            $this->begin($test, $at);
        }
        PHPUnit_Supercov::ended($status);
    }

    public function finish(HRTime $at): void
    {
        if ($this->id !== null) {
            PHPUnit_Supercov::finish($at->duration($this->began)->asFloat());
            $this->id = null;
        }
    }

    /** @return array{0: string, 1: string, 2?: string, 3?: list<string>} */
    private static function names(Test $test): array
    {
        if (!$test->isTestMethod()) {
            // A `.phpt` file, named by where it is.
            return ['', $test->file()];
        }
        $groups = [];
        foreach ($test->metadata()->isGroup() as $group) {
            $groups[] = $group->groupName();
        }
        $class = $test->className();
        if (property_exists($class, '__filename')) {
            // Pest: a class it made up, for a file and a description somebody wrote.
            $file = Closure::bind(static fn (): string => self::$__filename, null, $class)();
            $name = preg_replace('/^P\\\\/', '', $class) . '::' . $test->testDox()->prettifiedMethodName();
            return [$name, $file, 'p', $groups];
        }
        return [$test->nameWithClass(), $test->file(), 't', $groups];
    }
}

(static function (PHPUnit_SupercovTest $current): void {
    Facade::instance()->registerSubscribers(
        new class ($current) implements SuiteStartedSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(SuiteStarted $event): void
            {
                $suite = $event->testSuite();
                if ($suite->isForTestClass()) {
                    // One whose set-up failed, or skipped it, never finished.
                    $this->current->finish($event->telemetryInfo()->time());
                    PHPUnit_Supercov::enterClass($suite->className(), $suite->file());
                }
            }
        },
        new class ($current) implements SuiteFinishedSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(SuiteFinished $event): void
            {
                if ($event->testSuite()->isForTestClass()) {
                    $this->current->finish($event->telemetryInfo()->time());
                    PHPUnit_Supercov::leaveClass();
                }
            }
        },
        new class ($current) implements SuiteSkippedSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(SuiteSkipped $event): void
            {
                foreach ($event->testSuite()->tests() as $test) {
                    $this->current->ended($test, $event->telemetryInfo()->time(), 'skipped');
                }
            }
        },
        new class ($current) implements PreparationStartedSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(PreparationStarted $event): void
            {
                $this->current->begin($event->test(), $event->telemetryInfo()->time());
            }
        },
        new class ($current) implements SkippedSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(Skipped $event): void
            {
                $this->current->ended($event->test(), $event->telemetryInfo()->time(), 'skipped');
            }
        },
        new class ($current) implements MarkedIncompleteSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(MarkedIncomplete $event): void
            {
                $this->current->ended($event->test(), $event->telemetryInfo()->time(), 'skipped');
            }
        },
        new class ($current) implements FailedSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(Failed $event): void
            {
                $this->current->ended($event->test(), $event->telemetryInfo()->time(), 'failed');
            }
        },
        new class ($current) implements ErroredSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(Errored $event): void
            {
                $this->current->ended($event->test(), $event->telemetryInfo()->time(), 'failed');
            }
        },
        new class ($current) implements FinishedSubscriber {
            public function __construct(private PHPUnit_SupercovTest $current)
            {
            }

            public function notify(Finished $event): void
            {
                $this->current->finish($event->telemetryInfo()->time());
            }
        }
    );
})(new PHPUnit_SupercovTest());
