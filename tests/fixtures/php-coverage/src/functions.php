<?php

declare(strict_types=1);

namespace Shop;

/** Composer loads this file before a test runner has started. */
function greet(?string $name = null): string
{
    return $name === null ? 'hi' : "hi $name";
}
