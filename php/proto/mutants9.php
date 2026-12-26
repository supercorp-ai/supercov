<?php
// The mutation run in PHPUnit 9.
declare(strict_types=1);

use PHPUnit\Framework\Test;
use PHPUnit\Framework\TestResult;
use PHPUnit\Framework\TestSuite;
use PHPUnit\Runner\BeforeFirstTestHook;

require_once __DIR__ . '/tree.php';
require_once __DIR__ . '/listener9.php';

final class SupercovMutantExtension implements BeforeFirstTestHook
{
    public function executeBeforeFirstTest(): void
    {
        $suite = supercov_suite();
        $tree = new SupercovTree($suite, SupercovTests::id(...));
        SupercovEntry::into($suite, static function (TestResult $result) use ($suite, $tree): void {
            SupercovMutants::drive($tree->names, $tree->groups, static function (array $selected) use ($suite, $tree, $result): array {
                $listeners = new ReflectionProperty(TestResult::class, 'listeners');
                $own = clone $result;
                $listeners->setValue($own, [new SupercovListener(
                    static fn (Test $test) => SupercovMutants::test($tree->numbers[$name = SupercovTests::id($test)] ?? -1, $name),
                    static fn (Test $test) => SupercovMutants::tested($tree->numbers[$name = SupercovTests::id($test)] ?? -1, $name),
                )]);
                SupercovEntry::pass($suite, $tree->prune($selected), $own);
                foreach ([$own->errors(), $own->failures(), $own->warnings(), $own->risky()] as $defects) {
                    foreach ($defects as $defect) {
                        $test = $defect->failedTest();
                        // The failure's own text would be worked out here, which can take longer than the test.
                        return [true, ($test instanceof Test ? SupercovTests::id($test) : '?') . ': ' . $defect->thrownException()::class];
                    }
                }
                return [!$own->wasSuccessful(), ''];
            });
        });
    }
}
