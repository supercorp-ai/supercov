<?php

declare(strict_types=1);

namespace Shop;

/**
 * Written for PHP 7.4, so that every PHPUnit has the same code to test. What
 * the tests leave out, and nothing else, is what the script expects to read
 * as uncovered.
 */
final class Shapes
{
    /** @var array<string, int> */
    private $lengths = [];

    public static function classify(bool $a, bool $b, bool $c): string
    {
        if ($a && ($b || $c)) {
            return 'yes';
        }

        return 'no';
    }

    public static function size(int $n): string
    {
        if ($n < 0) {
            return 'negative';
        } elseif ($n === 0) {
            return 'empty';
        } else {
            return $n > 5 ? 'large' : 'small';
        }
    }

    /** @param mixed $value */
    public static function kind($value): string
    {
        switch (gettype($value)) {
            case 'integer':
                return 'number';
            case 'string':
            case 'boolean':
                return 'text or flag';
            case 'array':
                return 'list';
            default:
                return 'other';
        }
    }

    /** @param iterable<int> $amounts */
    public static function total(iterable $amounts): int
    {
        $total = 0;
        foreach ($amounts as $amount) {
            $total += $amount;
        }
        for ($i = 0; $i < 2; $i++) {
            $total++;
        }
        while ($total > 100) {
            $total -= 100;
        }
        do {
            $total++;
        } while ($total < 5);

        return $total;
    }

    public function length(string $word): int
    {
        $this->lengths[$word] ??= strlen($word);

        return $this->lengths[$word] ?? 0;
    }

    public static function safely(callable $work): string
    {
        try {
            $done = $work();
        } catch (\InvalidArgumentException $error) {
            $done = 'invalid';
        } catch (\RuntimeException $error) {
            $done = 'failed';
        } finally {
            $done = $done ?? 'thrown';
        }

        return $done;
    }

    /**
     * @param list<string> $names
     *
     * @return list<string>
     */
    public static function initials(array $names): array
    {
        $letters = array_map(fn (string $name): string => $name === '' ? '-' : $name[0], $names);

        return array_values(array_filter($letters, function (string $letter): bool {
            return $letter !== '-';
        }));
    }
}
