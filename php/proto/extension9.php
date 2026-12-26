<?php
// PHPUnit 9: test boundaries from a listener on the run's result.
declare(strict_types=1);

use PHPUnit\Framework\Test;
use PHPUnit\Framework\TestResult;
use PHPUnit\Runner\AfterLastTestHook;
use PHPUnit\Runner\BeforeFirstTestHook;

require_once __DIR__ . '/listener9.php';

final class SupercovExtension implements BeforeFirstTestHook, AfterLastTestHook
{
    public function executeBeforeFirstTest(): void
    {
        $suite = supercov_suite();
        SupercovTests::number($suite);
        SupercovEntry::into($suite, static function (TestResult $result, array $tests) use ($suite): void {
            $result->addListener(new SupercovListener(
                static fn (Test $test) => SupercovRecorder::begin(SupercovTests::$numbers[SupercovTests::id($test)] ??= count(SupercovTests::$numbers)),
                static fn (Test $test) => SupercovRecorder::finish(),
            ));
            SupercovEntry::pass($suite, $tests, $result);
        });
    }

    public function executeAfterLastTest(): void
    {
        file_put_contents(getenv('SUPERCOV_EVIDENCE') . '/tests.json', json_encode(
            ['tests' => array_keys(SupercovTests::$numbers), 'times' => SupercovRecorder::times()]
                + (class_exists('SupercovCovers', false) ? ['covers' => SupercovCovers::$tests, 'declared' => SupercovCovers::$lines, 'root' => getcwd()] : []),
            JSON_INVALID_UTF8_SUBSTITUTE | JSON_THROW_ON_ERROR | JSON_FORCE_OBJECT,
        ));
    }
}
