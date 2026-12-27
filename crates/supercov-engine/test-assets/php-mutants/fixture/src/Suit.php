<?php

namespace Fixture;

enum Suit: string implements Told
{
    case Hearts = 'H' . 'x';
    case Spades = 'S';

    const Wild = self::Spades;

    public function told(int $a = 5): int
    {
        return $this === self::Hearts ? 1 : 2;
    }

    public function color(): string
    {
        return 'Red';
    }

    protected static function hidden(): int
    {
        return 1;
    }
}
