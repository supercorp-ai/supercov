<?php
// What a test declares it covers, as PHPUnit reads it: PHPUnit credits a test
// with those lines only, and Infection runs a mutant's tests by that credit.
declare(strict_types=1);

use PHPUnit\Metadata\Api\CodeCoverage;
use PHPUnit\Metadata\Parser\Registry;

final class SupercovCovers
{
    /** @var list<array<string, list<int>>|null> */
    public static array $lines = [];
    /** @var array<int, int> which of them each test has */
    public static array $tests = [];
    /** @var array<string, int> */
    private static array $seen = [];

    public static function add(int $number, string $class, string $method): void
    {
        self::$tests[$number] = self::$seen["{$class}::{$method}"] ??= self::keep(self::of($class, $method));
    }

    private static function keep(?array $lines): int
    {
        $at = array_search($lines, self::$lines, true);
        if ($at === false) {
            self::$lines[] = $lines;
            return count(self::$lines) - 1;
        }
        return $at;
    }

    /** @return array<string, list<int>>|null the lines by file, or null for all the test reaches */
    private static function of(string $class, string $method): ?array
    {
        if (!interface_exists('PHPUnit\Runner\Extension\Extension')) {
            $lines = PHPUnit\Util\Test::getLinesToBeCovered($class, $method);
        } elseif (method_exists(CodeCoverage::class, 'linesToBeCovered')) {
            $lines = (new CodeCoverage())->linesToBeCovered($class, $method);
        } else {
            $lines = self::named($class, $method);
        }
        return $lines === false ? [] : ($lines === [] ? null : $lines);
    }

    /** PHPUnit 12 and later name classes, and leave their lines to php-code-coverage. */
    private static function named(string $class, string $method): array|false
    {
        $lines = [];
        foreach (Registry::parser()->forClassAndMethod($class, $method) as $metadata) {
            if ($metadata->isCoversNothing()) {
                return false;
            }
            if ($metadata->isCoversClass()) {
                $covered = new ReflectionClass($metadata->className());
                if ($covered->getTraits() !== []) {
                    throw new LogicException('traits are not in the trial');
                }
                $lines[$covered->getFileName()] = range($covered->getStartLine(), $covered->getEndLine());
            } elseif (str_contains($metadata::class, '\\Covers')) {
                throw new LogicException($metadata::class . ' is not in the trial');
            }
        }
        return $lines;
    }
}
