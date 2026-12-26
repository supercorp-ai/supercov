<?php
// PHPUnit 10 and later: test boundaries from its event system.
declare(strict_types=1);

use PHPUnit\Event\Test\Finished;
use PHPUnit\Event\Test\FinishedSubscriber;
use PHPUnit\Event\Test\PreparationStarted;
use PHPUnit\Event\Test\PreparationStartedSubscriber;
use PHPUnit\Event\TestRunner\ExecutionFinished;
use PHPUnit\Event\TestRunner\ExecutionFinishedSubscriber;
use PHPUnit\Event\TestRunner\ExecutionStarted;
use PHPUnit\Event\TestRunner\ExecutionStartedSubscriber;
use PHPUnit\Framework\TestCase;
use PHPUnit\Framework\TestSuite;
use PHPUnit\Runner\Extension\Extension;
use PHPUnit\Runner\Extension\Facade;
use PHPUnit\Runner\Extension\ParameterCollection;
use PHPUnit\TextUI\Configuration\Configuration;

final class SupercovTests
{
    /** @var array<string, int> */
    public static array $numbers = [];

    /** Numbers the tests in the order the suite holds them. */
    public static function number(TestSuite $suite): void
    {
        foreach ($suite->tests() as $test) {
            if ($test instanceof TestSuite) {
                self::number($test);
            } elseif ($test instanceof TestCase) {
                self::$numbers[$test->valueObjectForEvents()->id()] ??= count(self::$numbers);
            } else {
                self::$numbers[spl_object_hash($test)] ??= count(self::$numbers);
            }
        }
    }
}

final class SupercovExtension implements Extension
{
    public function bootstrap(Configuration $configuration, Facade $facade, ParameterCollection $parameters): void
    {
        $facade->registerSubscribers(
            new class implements ExecutionStartedSubscriber {
                public function notify(ExecutionStarted $event): void
                {
                    foreach (debug_backtrace() as $frame) {
                        if (($frame['class'] ?? '') === PHPUnit\TextUI\TestRunner::class && $frame['function'] === 'run') {
                            foreach ($frame['args'] as $argument) {
                                if ($argument instanceof TestSuite) {
                                    SupercovTests::number($argument);
                                    return;
                                }
                            }
                        }
                    }
                    throw new RuntimeException('no suite');
                }
            },
            new class implements PreparationStartedSubscriber {
                public function notify(PreparationStarted $event): void
                {
                    $id = $event->test()->id();
                    SupercovRecorder::begin(SupercovTests::$numbers[$id] ??= count(SupercovTests::$numbers));
                }
            },
            new class implements FinishedSubscriber {
                public function notify(Finished $event): void
                {
                    SupercovRecorder::finish();
                }
            },
            new class implements ExecutionFinishedSubscriber {
                public function notify(ExecutionFinished $event): void
                {
                    file_put_contents(getenv('SUPERCOV_EVIDENCE') . '/tests.json', json_encode(
                        ['tests' => array_keys(SupercovTests::$numbers), 'times' => SupercovRecorder::times()],
                        JSON_INVALID_UTF8_SUBSTITUTE | JSON_THROW_ON_ERROR | JSON_FORCE_OBJECT,
                    ));
                }
            },
        );
    }
}
