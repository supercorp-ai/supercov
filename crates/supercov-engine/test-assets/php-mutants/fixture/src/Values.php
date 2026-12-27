<?php

declare(strict_types=1);

namespace Fixture;

abstract class Values
{
    public const FLAG = true;

    public array $counts = [];
    public ?Values $next = null;
    protected int $length = 1;
    protected static bool $started = false;

    abstract public function count(): int;

    public function literals($a, bool $b = true, $c = false): array
    {
        $found = [true, false, \true, \FALSE, null, \NULL, 1, 0, 0.0, 1.0, 2.5, 'x', -1, -0.0];
        $found[] = $a === true || $a == false;
        $found[] = $b ? true : \false;
        $found[] = $b ? [true] : [false];
        $found[] = in_array($a, $found, true) && in_array($a, $found, false);
        $found[] = $this->literals(true, false);
        $found[] = $a < true;
        $found[] = !false;
        switch (true) {
            case $a > 1:
                return [false];
        }

        return match (true) {
            $a => [true],
            default => [static::$started = true],
        };
    }

    public function numbers(int $a, array $b, string $c): array
    {
        $i = 0;
        $j = 1;
        $k = 2;
        $found = [$a[0], $b[1], $b[-1], $a + 1, $a - 0, $a-0, $a - -1, 1.0 < $a, $a > -1.0, -1.0 + $a];
        $found[] = $a === 0;
        $found[] = $a === 1;
        $found[] = $a === 7;
        $found[] = $a == -1;
        $found[] = 3 !== $a;
        $found[] = $a > 1;
        $found[] = $a <= -2;
        $found[] = $a <=> 4;
        $found[] = count($b) === 0;
        $found[] = \count($b) == 0;
        $found[] = 0 === strlen($c);
        $found[] = strpos($c, 'x') !== 0;
        $found[] = preg_match('/x/', $c) === 1;
        $found[] = preg_match('/x/', $c) === 0;
        $found[] = $found === 0;
        $found[] = $a === 0 && array_sum($b) === 0;
        $found[] = $this->length === 0;
        $found[] = $this?->length === 0;
        $found[] = $this->count() === 0;
        $found[] = $this?->count() === 0;
        $found[] = $this->next === 0;
        $found[] = $this->{$c} === 0;
        $count = 5;
        $this->length = 3;
        $numberOfRows = 0;
        $total = 1;
        $total = 9;
        $count += 5;
        $b['count'] = 2;
        $found[] = preg_split('/,/', $c, -1);
        $found[] = preg_split('/,/', $c, 0);
        $found[] = preg_split('/,/', $c, limit: -1);
        $found[] = explode(',', $c, -1) + explode(',', $c, 0);
        $found[] = [9223372036854775807, -9223372036854775807, 9223372036854775808, -9223372036854775808];
        $found[] = [0x10, 017, 0b11, 1_000];

        return $found;
    }

    public function rounded(float $a): array
    {
        return [
            floor($a), ceil($a), round($a, 2), \floor($a), array_map(floor(...), [$a]),
            array_map(\round(...), [$a]), floor(num: $a), floorX($a), ceil(...),
        ];
    }

    public function askedOfAll(array $a): array
    {
        return [
            array_all($a, fn ($b) => $b > 1),
            array_any($a, fn ($b) => $b > 1),
            array_all(...),
        ];
    }

    /** What is given stands for what would be made of it. */
    public function unwrapped(array $a, array $b, string $c, callable $f): array
    {
        return [
            array_change_key_case($a), array_chunk($a, 2), array_column($a, 'x'), array_combine($a, $b),
            array_combine($a), array_diff($a, $b), array_diff_assoc($a, $b), array_diff_key($a, $b),
            array_diff_uassoc($a, $b, $f), array_diff_ukey($a, $b, $f), array_filter($a), array_flip($a),
            array_intersect($a, $b), array_intersect_assoc($a, $b), array_intersect_key($a, $b),
            array_intersect_uassoc($a, $b, $f), array_intersect_ukey($a, $b, $f), array_keys($a),
            array_map($f, $a), array_map($f, $a, $b), array_map($f, ...$a), array_map(...), array_map(),
            array_merge($a, $b), array_merge($a, ...$b), array_merge(), array_merge_recursive($a, $b),
            array_pad($a, 3, 0), array_reduce($a, $f, 1), array_reduce($a, $f), array_replace($a, $b),
            array_replace_recursive($a, $b), array_reverse($a), array_slice($a, 1), array_splice($a, 1),
            array_udiff($a, $b, $f), array_udiff_assoc($a, $b, $f), array_udiff_uassoc($a, $b, $f, $f),
            array_uintersect($a, $b, $f), array_uintersect_assoc($a, $b, $f),
            array_uintersect_uassoc($a, $b, $f, $f), array_unique($a), array_values($a ?: $b),
            lcfirst($c), ltrim($c), rtrim($c), str_ireplace('a', 'b', $c), str_repeat($c, 2),
            str_replace('a', 'b', $c), str_shuffle($c), strrev($c), strtolower($c), strtoupper($c),
            substr($c, 1), trim($c), ucfirst($c), ucwords($c), \TRIM($c), trim($c . 'x') . 'y', $f($c),
            $this->trim($c), self::trim($c), trim(string: $c), trim(...[$c]),
        ];
    }

    public function characters(string $a, int $b): array
    {
        return [
            mb_chr($b), mb_ord($a, 'UTF-8'), mb_parse_str($a, $c), mb_send_mail($a, $a, $a),
            mb_strcut($a, 1), mb_stripos($a, 'x', 0, 'UTF-8'), mb_stristr($a, 'x'), mb_strlen($a, 'UTF-8'),
            mb_strpos($a, 'x'), mb_strrchr($a, 'x', true), mb_strripos($a, 'x'), mb_strrpos($a, 'x'),
            mb_strstr($a, 'x'), mb_strtolower($a), mb_strtoupper($a), mb_str_split($a, 2, 'UTF-8'),
            mb_substr_count($a, 'x', 'UTF-8'), mb_substr($a, 1, null, 'UTF-8'), mb_strlen(...),
            mb_internal_encoding(), mb_convert_case($a, MB_CASE_UPPER), mb_convert_case($a, \MB_CASE_LOWER),
            mb_convert_case($a, MB_CASE_TITLE, 'UTF-8'), mb_convert_case($a, MB_CASE_FOLD),
            mb_convert_case($a, MB_CASE_UPPER_SIMPLE), mb_convert_case($a, MB_CASE_LOWER_SIMPLE),
            mb_convert_case($a, MB_CASE_TITLE_SIMPLE), mb_convert_case($a, MB_CASE_FOLD_SIMPLE),
            mb_convert_case($a, 0), mb_convert_case($a, 1), mb_convert_case($a, 2), mb_convert_case($a, 9),
            mb_convert_case($a, $b), mb_convert_case($a),
        ];
    }

    public function digits(string $a, string $b): array
    {
        return [
            bcadd($a, $b, 2), bcsub($a, $b), bcmul($a, $b . '1'), bcdiv($a, $b), bcmod($a, $b), bcpow($a, $b),
            bccomp($a, $b), bccomp($a, $b) === 1, bcsqrt($a, 2), bcpowmod($a, $b, '7'), bcpowmod($a, $b),
            bcpowmod($a, $b, $a ?: '3'), bcadd($a), bcsqrt(), bcscale(3), bcadd($a, $b)[0],
        ];
    }

    public function patterns(string $a): array
    {
        $found = [];
        if (preg_match('/^a(b)$/i', $a, $matches)) {
            $found = $matches;
        }
        preg_match('/^[^a]$/', $a, $this->counts);
        preg_match('/a$b$/mu', $a, $found['x']);
        preg_match("/^x\t/", $a, $found[]);
        preg_match('{^a$}i', $a, self::$started);
        preg_match('/a/', $a, flags: PREG_OFFSET_CAPTURE);
        preg_match('/a/', $a, matches: $named, flags: 1);
        preg_match('/^a$/', $a, $this->next->counts[0]);
        preg_match('a^', $a);
        preg_match('', $a);
        preg_match('/', $a);
        preg_match('\\a\\', $a);
        preg_match("/a
            b/xx", $a);
        preg_match($a, $a);
        preg_match($a . '/', $a);
        preg_match(...$found);
        preg_match();
        preg_match(<<<'PATTERN'
            /^a
            \d$/x
            PATTERN, $a);
        preg_match(<<<'PATTERN'
/^b$/s
PATTERN, $a);
        preg_match(<<<PATTERN
            /^{$a}$/
            PATTERN, $a);

        return [preg_quote($a, '/'), preg_quote(...), preg_quote(), \preg_match('~^\'$~D', $a), $found];
    }

    public function arrays(array $a, $b, ?object $c): array
    {
        [$d, $e] = [$a, $b];
        [, $d] = [1, 2, 3];
        ['x' => $d, 'y' => [$e]] = ['x' => 1];
        list($d, list($e)) = $a;
        list('x' => $d) = array('x' => 1);
        foreach ($a as [$d, $e]) {
            $a[] = $d;
        }
        foreach ([1, 2] as $d) {
            $a[] = [];
        }
        [$c->next, $d[$c->count()]] = $a;
        ['x' => $c->next] = $a;
        [[$d->x => $c->next]] = $a;
        $found = [
            $c->count() => 1,
            'a' => $c->count(),
            'b' => $c?->count(),
            'c' => $c?->next,
            $c->next => $b,
            'd' => &$c->next,
            'e' => $b,
            'f' => ($c->next),
            ...$a,
            ...[1, 2],
        ];
        $found[] = [...$a];
        $found[] = [...$a, 1];
        $found[] = [...$a ?: $b];
        $found[] = array(1, 2,);
        $found[] = in_array($b, [1, 2]) || \array_key_exists($b, ['x' => 1]) || array_sum([1, 2]);
        $found[] = [ /* the first */ 1, 2];
        $found[] = [
            // the only one
            1,
        ];

        return array_merge($found, [1, [2, 3]]);
    }

    public function given(array $a): \Generator
    {
        yield 1 => 2;
        yield $a => $a[0] ?? 1;
        $b = yield 'x' => $a and 1;
        yield $a;
        yield;
        yield from $a;
        yield ($a ? 1 : 2) => $a;

        return $b;
    }

    #[Attribute([1, 2]), Other(1)]
    public function trim(string $a): string
    {
        return $a;
    }
}
