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
    private static ?string $id = null;
    private static ?HRTime $began = null;

    /** The last attempt at a test that was told of while it was being made. */
    private static ?string $attempt = null;

    /**
     * A test can be tried again where it fails. PHPUnit tells of an attempt
     * once it is over, and of one that another follows not even that, but to
     * who asks for it of each while it is being made: `$early`.
     */
    public function __construct(private bool $early)
    {
    }

    public function begin(Test $test, HRTime $at): void
    {
        if ($this->isKnown($test)) {
            return;
        }
        self::finish($at);
        self::$id = $test->id();
        self::$began = $at;
        if ($this->early) {
            self::$attempt = self::$id;
        }
        PHPUnit_Supercov::begin(...self::names($test));
    }

    public function ended(Test $test, HRTime $at, string $status): void
    {
        if ($this->isKnown($test)) {
            return;
        }
        if (self::$id !== $test->id()) {
            // It never began, as when it asks for a PHP this is not.
            $this->begin($test, $at);
        }
        $again = $this->early && $status === 'failed' && $test->attempt() < $test->maxAttempts();
        PHPUnit_Supercov::ended($again ? 'retried' : $status);
    }

    public static function finish(HRTime $at): void
    {
        if (self::$id !== null) {
            PHPUnit_Supercov::finish($at->duration(self::$began)->asFloat());
            self::$id = null;
        }
    }

    /** Whether it is an attempt that was told of already. */
    private function isKnown(Test $test): bool
    {
        return !$this->early && self::$attempt === $test->id();
    }

    /**
     * What `PHPUnit_Supercov::begin` is told of a test.
     *
     * @return array{0: string, 1: string, 2?: string, 3?: list<string>}
     */
    public static function names(Test $test): array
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
        // Each attempt is at the same test.
        $name = preg_replace('/ \(attempt \d+ of \d+\)$/', '', $test->nameWithClass());
        return [$name, $test->file(), 't', $groups];
    }
}

/** What each of PHPUnit's listeners to a test's events has. */
trait PHPUnit_SupercovSubscriber
{
    private PHPUnit_SupercovTest $tests;

    public function __construct(bool $early)
    {
        $this->tests = new PHPUnit_SupercovTest($early);
    }
}

(static function (): void {
    $tests = static fn (bool $early): array => [
        new class ($early) implements PreparationStartedSubscriber {
            use PHPUnit_SupercovSubscriber;

            public function notify(PreparationStarted $event): void
            {
                $this->tests->begin($event->test(), $event->telemetryInfo()->time());
            }
        },
        new class ($early) implements SkippedSubscriber {
            use PHPUnit_SupercovSubscriber;

            public function notify(Skipped $event): void
            {
                $this->tests->ended($event->test(), $event->telemetryInfo()->time(), 'skipped');
            }
        },
        new class ($early) implements MarkedIncompleteSubscriber {
            use PHPUnit_SupercovSubscriber;

            public function notify(MarkedIncomplete $event): void
            {
                $this->tests->ended($event->test(), $event->telemetryInfo()->time(), 'skipped');
            }
        },
        new class ($early) implements FailedSubscriber {
            use PHPUnit_SupercovSubscriber;

            public function notify(Failed $event): void
            {
                $this->tests->ended($event->test(), $event->telemetryInfo()->time(), 'failed');
            }
        },
        new class ($early) implements ErroredSubscriber {
            use PHPUnit_SupercovSubscriber;

            public function notify(Errored $event): void
            {
                $this->tests->ended($event->test(), $event->telemetryInfo()->time(), 'failed');
            }
        },
        new class ($early) implements FinishedSubscriber {
            use PHPUnit_SupercovSubscriber;

            public function notify(Finished $event): void
            {
                $this->tests->finish($event->telemetryInfo()->time());
            }
        },
    ];
    Facade::instance()->registerSubscribers(
        new class () implements SuiteStartedSubscriber {
            public function notify(SuiteStarted $event): void
            {
                $suite = $event->testSuite();
                if ($suite->isForTestClass()) {
                    // One whose set-up failed, or skipped it, never finished.
                    PHPUnit_SupercovTest::finish($event->telemetryInfo()->time());
                    PHPUnit_Supercov::enterClass($suite->className(), $suite->file());
                }
            }
        },
        new class () implements SuiteFinishedSubscriber {
            public function notify(SuiteFinished $event): void
            {
                if ($event->testSuite()->isForTestClass()) {
                    PHPUnit_SupercovTest::finish($event->telemetryInfo()->time());
                    PHPUnit_Supercov::leaveClass();
                }
            }
        },
        new class (false) implements SuiteSkippedSubscriber {
            use PHPUnit_SupercovSubscriber;

            public function notify(SuiteSkipped $event): void
            {
                foreach ($event->testSuite()->tests() as $test) {
                    $this->tests->ended($test, $event->telemetryInfo()->time(), 'skipped');
                }
            }
        },
        ...$tests(false)
    );
    if (method_exists(Facade::class, 'registerSubscribersForCollectedEvents')) {
        // PHPUnit 13.4.2 and later.
        Facade::instance()->registerSubscribersForCollectedEvents(...$tests(true));
    }
})();
