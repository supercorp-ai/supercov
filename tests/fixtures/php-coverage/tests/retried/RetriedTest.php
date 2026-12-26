<?php

declare(strict_types=1);

use PHPUnit\Framework\Attributes\Retry;
use PHPUnit\Framework\TestCase;
use Shop\Shapes;

/** Tests that PHPUnit 13.3 and later try again where they fail. */
final class RetriedTest extends TestCase
{
    #[Retry(3)]
    public function testPassesInTheEnd(): void
    {
        if ($this->attempt() === 1) {
            $this->assertSame('large', Shapes::size(-1));
        }
        $this->assertSame('small', Shapes::size(5));
    }

    #[Retry(2)]
    public function testNeverPasses(): void
    {
        $this->assertSame('small', Shapes::size(0));
    }

    public function testIsTriedOnce(): void
    {
        $this->assertSame('other', Shapes::kind(null));
    }
}
