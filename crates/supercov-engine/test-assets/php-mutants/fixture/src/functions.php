<?php

namespace Fixture;

use function strlen as length;

// Infection looks at methods alone.
const DOUBLE = 2 * 2;

function doubled(int $a = 1 + 1): int
{
    if ($a > 100) {
        return 100;
    }

    return $a * DOUBLE;
}

$times = function (int $a) {
    return $a + 1;
};

$short = fn (int $a) => $a - 1;

if (length('x') > 5) {
    $times(1);
}
