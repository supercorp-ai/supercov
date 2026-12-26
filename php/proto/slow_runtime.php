<?php
declare(strict_types=1);

require __DIR__ . '/runtime.php';

final class SupercovSlow
{
    /** @var list<array{int, string}> the decisions being worked out, outermost first */
    private static array $open = [];

    public static function open(int $first, int $count): int
    {
        self::$open[] = [$first, str_repeat('-', $count)];
        return count(self::$open) - 1;
    }

    public static function c(int $first, int $index, mixed $value): mixed
    {
        for ($at = count(self::$open) - 1; self::$open[$at][0] !== $first; --$at) {
        }
        self::$open[$at][1][$index] = $value ? 'T' : 'F';
        return $value;
    }

    public static function d(int $token, mixed $value): mixed
    {
        [$first, $vector] = self::$open[$token];
        array_splice(self::$open, $token);
        $code = 0;
        foreach (str_split($vector) as $index => $side) {
            $code += ['-' => 0, 'T' => 1, 'F' => 2][$side] * 3 ** $index;
        }
        SupercovProbe::$h[$first + 2 * $code + ($value ? 1 : 0)] = 1;
        return $value;
    }
}
