<?php

namespace Fixture;

// No `strict_types`: PHP converts what a function is given.
declare(ticks=1);

class Loose
{
    public function text($a): string
    {
        strlen((string) $a);

        return (string) $a;
    }

    public function number($a): int
    {
        return (int) $a;
    }

    public function flag($a): ?bool
    {
        return (bool) $a;
    }
}
