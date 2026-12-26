<?php
// The mutation run in PHPUnit 10 and later.
declare(strict_types=1);

use PHPUnit\Event\Test\Finished;
use PHPUnit\Event\Test\FinishedSubscriber;
use PHPUnit\Event\Test\PreparationStarted;
use PHPUnit\Event\Test\PreparationStartedSubscriber;
use PHPUnit\Event\TestRunner\ExecutionStarted;
use PHPUnit\Event\TestRunner\ExecutionStartedSubscriber;
use PHPUnit\Framework\TestCase;
use PHPUnit\Framework\TestSuite;
use PHPUnit\Runner\Extension\Extension;
use PHPUnit\Runner\Extension\Facade;
use PHPUnit\Runner\Extension\ParameterCollection;
use PHPUnit\TestRunner\TestResult\Facade as Results;
use PHPUnit\TextUI\Configuration\Configuration;
use PHPUnit\TextUI\Configuration\Registry;
use PHPUnit\TextUI\ShellExitCodeCalculator;

require_once __DIR__ . '/tree.php';

final class SupercovMutantExtension implements Extension
{
    /** @var array<string, int> */
    public static array $numbers = [];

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
                                    SupercovMutantExtension::drive($argument);
                                }
                            }
                        }
                    }
                }
            },
            new class implements PreparationStartedSubscriber {
                public function notify(PreparationStarted $event): void
                {
                    $name = $event->test()->id();
                    SupercovMutants::test(SupercovMutantExtension::$numbers[$name] ?? -1, $name);
                }
            },
            new class implements FinishedSubscriber {
                public function notify(Finished $event): void
                {
                    $name = $event->test()->id();
                    SupercovMutants::tested(SupercovMutantExtension::$numbers[$name] ?? -1, $name);
                }
            },
        );
    }

    public static function drive(TestSuite $suite): never
    {
        $tree = new SupercovTree($suite, static fn (object $test): string => $test instanceof TestCase ? $test->valueObjectForEvents()->id() : spl_object_hash($test));
        self::$numbers = $tree->numbers;
        SupercovMutants::drive($tree->names, $tree->groups, static function (array $selected) use ($suite, $tree): array {
            $tree->prune($selected);
            $suite->run();
            $result = Results::result();
            $failed = (new ShellExitCodeCalculator())->calculate(Registry::get(), $result, false) !== 0;
            foreach ([...$result->testErroredEvents(), ...$result->testFailedEvents()] as $event) {
                $test = method_exists($event, 'test') ? $event->test()->id() : $event->testClassName();
                return [$failed, $test . ': ' . $event->throwable()->className()];
            }
            if (!$failed) {
                return [false, ''];
            }
            $why = array_filter(get_class_methods($result), static fn (string $name): bool => str_starts_with($name, 'has') && $name !== 'hasTests' && $result->{$name}());
            return [true, 'no failure: ' . implode(' ', $why) . ' ' . substr(json_encode($result->testRunnerTriggeredWarningEvents()), 0, 600)];
        });
    }
}
