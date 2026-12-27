<?php

declare(strict_types=1);

namespace Fixture;

use ArrayAccess;
use ArrayObject;
use Countable;
use SplObjectStorage as Storage;

final class Operators
{
    private const LIMIT = 5;

    private int $kept = 0;

    public function arithmetic(int $a, int $b, float $c): array
    {
        $sum = $a + $b;
        $difference = $a - $b;
        $product = $a * $b;
        $quotient = $a / $b;
        $rest = $a % $b;
        $power = $a ** 2 * $b;
        $either = [1] + $rest;
        $or = $rest + array(1);
        $same = $a * 1 + $a / 1.0 + 1 * $b + -1 / $b + $a * (-1) + $a / +1;
        $large = $a * 99999999999999999999 + 99999999999999999999;
        $kept = $a - -$b;

        return [$sum, $difference, $product, $quotient, $power, $either, $or, $same, $large, $kept, $c ** $a ** $b, ($a + $b) * $a];
    }

    public function bits(int $a, int $b): int
    {
        $a = $a & $b | $a ^ $b;
        $b = ~$a << 2 >> $b;
        $b = ~ ~$b;

        return $a | $b & 4 ^ 1;
    }

    public function steps(int $a, array $counts): int
    {
        ++$a;
        $a++;
        --$a;
        $a--;
        $counts['a']++;
        --$counts['b'];
        $a += 2;
        $a -= $a;
        $a *= 2;
        $a *= 1;
        $a /= 2;
        $a /= -1;
        $a %= 3;
        $a **= 2;
        $a .= 'x';
        $a &= 1;
        $a |= 2;
        $a ^= 3;
        $a <<= 1;
        $a >>= 1;
        $counts['c'] ??= $a;
        for ($i = 0, $j = 9; $i < $j; $i++, --$j) {
            $a += $i++;
        }

        return $a;
    }

    public function wholeProduct(int $a, int $b): int
    {
        $times = function (int $by) use ($a): int {
            return $a * $by;
        };
        if ($times($b) > 3) {
            return $a * $b;
        }

        return ($a * $b);
    }

    public function product(int $a, int $b): float
    {
        return $a * $b;
    }

    public function compared(int $a, int $b, ?string $c): array
    {
        $found = [];
        if ($a < $b) {
            $found[] = $a <= $b;
        } elseif ($a > $b) {
            $found[] = $a >= $b;
        } elseif ($a == $b && $c) {
            $found[] = 1;
        } elseif ($this->kept == $a) {
            $found[] = $a != $b;
        }
        $found[] = $a <> $b;
        $found[] = $a === $b;
        $found[] = $a !== $b;
        $found[] = $a === $b ? 1 : 2;
        $found[] = $a !== $b ? 1 : 2;
        $found[] = $a == $b ? 1 : 2;
        $found[] = $a != $b ? 1 : 2;
        $found[] = $a < $b ? 1 : 2;
        $found[] = $a <= $b ? 1 : 2;
        $found[] = $a > $b ? 1 : 2;
        $found[] = $a >= $b ? 1 : 2;
        $found[] = ($a < $b) === ($b < $a);
        $found[] = $c ?: $a;
        $found[] = $a ? $b : ($b ? $a : 3);
        $found[] = ($a ?: $b) ? $b = 1 : $a;

        return $found;
    }

    public function ordered($a, $b): array
    {
        usort($a, fn ($one, $other) => $one <=> $other);

        return [
            ($a <=> $b) === 0,
            0 === ($a <=> $b),
            ($a <=> $b) == 0,
            ($a <=> $b) == 0.0,
            '0' == ($a <=> $b),
            ($a <=> $b) == '0.0',
            ($a <=> $b) == '1',
            ($a <=> $b) == 1.5,
            ($a <=> $b) == $a,
            ($a <=> $b) === $b,
            ($a <=> $b) === 1,
            ($a <=> $b) < 0,
            $a . 'x' <=> ($b ?: 1),
        ];
    }

    public function anded(bool $a, ?bool $b, $c, array $d): bool
    {
        if ($a && $b && $c) {
            return $a and $b;
        }
        if (!($a && $b)) {
            return $a xor $b;
        }
        if ($a && $b || $c) {
            return ($a or $b);
        }
        if ($a === true && $b !== \false) {
            return true;
        }
        if ($a === true && $c === $d || $a !== FALSE && !$c) {
            return (bool) ($a && $c);
        }
        if (true === $a && isset($d['x']) && $c > 3 && -$c) {
            return !$a && empty($d) && \true === $b;
        }
        if ($a === LIMIT && $c === \PHP_INT_MAX) {
            return $a && ($b = $c) && $d['x'];
        }

        return $this->kept && $this->anded($a, $b, $c, $d) && Operators::LIMIT;
    }

    public function ored(int $a, int $b, $c): bool
    {
        if ($a || $b || $c) {
            return !($a || $c);
        }
        if ($a === 1 || $a === 2) {
            return $a === 1 || $b === 2;
        }
        if (1 === 2 || $a === 2) {
            return $a === 1 || $a !== 2;
        }
        if ($a < 5 || $a == 3) {
            return $a == 3 || $a < 5;
        }
        if ($a < $b || $b < $c) {
            return $a < 5 || $b < $c;
        }
        if ($a < 5 || $b > 3) {
            return $a > 5 || $a > 7;
        }
        if ($a > 1 || $a < 5) {
            return $a > 5 || $a < 1;
        }
        if ($a >= 5 || $a <= 5) {
            return $a > 5 || $a <= 5;
        }
        if ($a >= 5 || $a < 5) {
            return $a < 5 || $a > 1;
        }
        if ($a <= 5 || $a >= 5.0) {
            return 5 > $a || 7 < $a;
        }
        if ($this->kept < 5 || $a < 5) {
            return 5 < 6 || 5 < $this->kept;
        }
        if (!$a || !$b) {
            return $a === true || $b;
        }

        return $a !== true || $b === false;
    }

    public function kinds($a, $b, string $class): bool
    {
        if ($a instanceof ArrayObject || $a instanceof Storage) {
            return $a instanceof Countable || $a instanceof ArrayObject;
        }
        if ($a instanceof ArrayObject || $b instanceof Storage) {
            return $a instanceof ArrayObject || $a instanceof Countable;
        }
        if ($a instanceof $class || $b) {
            return $a instanceof Operators || $a instanceof $class;
        }
        if (!$a instanceof ArrayObject && !$a instanceof Storage) {
            return !$a instanceof ArrayObject && !$b instanceof Storage;
        }
        if (!$a instanceof Countable && !$a instanceof ArrayAccess) {
            return !$a instanceof ArrayObject && $b && !$b;
        }
        if (!$this->kept instanceof ArrayObject && !($a instanceof ArrayObject)) {
            return is_a($a instanceof Countable, name: $b instanceof Countable);
        }
        assert($a instanceof Countable);
        \assert($b instanceof Countable, 'it counts');

        return @$a instanceof Countable;
    }

    public function fallbacks(?int $a, ?int $b, $c)
    {
        $d = $a ?? $b;
        $d = $a ?? $b ?? $c;
        $d = $a ?? null;
        $d = $a ?? \NULL;
        $d = null ?? $a;
        $d = true ?? $a;
        $d = false ?? $a;
        $d = LIMIT ?? $a;
        $d = self::LIMIT ?? $a;
        $d = ($a ? 1 : 2) ?? ($b + 1);
        $d = $a ?? ($b ?? 4) + 1;

        return $d;
    }

    public function joined(string $a, string $b): string
    {
        $c = $a . $b;
        $c = $a . $a;
        $c = $a . ', ' . $b;
        $c = $a . $b . $b;
        $c = ($a ?: $b) . ($b ?? $a);
        $c = $a . ($b . 'x');
        $c = 'a' . $a . "b{$b}" . 'c' . PHP_EOL;
        $c = 1 . 2;

        return -($a . $b) . strlen($a . $b);
    }

    public function casts($a, string $b): array
    {
        $found = [
            (array) $a,
            (bool) $a,
            (boolean) $a,
            (float) $a,
            (double) $a,
            (int) $a,
            (integer) $a,
            (object) $a,
            (string) $a,
            (binary) $a,
        ];
        $found[] = strlen((string) $a);
        $found[] = (string) ($a + 1);
        $found[] = (int) $b + (int) $a ** 2;
        $found[] = function () use ($a): string {
            return (string) $a;
        };

        return (array) $found;
    }

    public function negated($a, $b): bool
    {
        if (!$a) {
            return !!$b;
        }
        if (!match ($a) {
            default => true,
        }) {
            return !($a || $b);
        }
        if (! ! ($a)) {
            return !$a instanceof Countable;
        }

        return !($a == $b);
    }
}
