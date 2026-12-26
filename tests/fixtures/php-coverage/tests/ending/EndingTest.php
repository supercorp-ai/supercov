<?php

declare(strict_types=1);

use PHPUnit\Framework\TestCase;
use Shop\Shapes;

/** A process that ends while a test of its runs. */
final class EndingTest extends TestCase
{
    public function testBefore(): void
    {
        $this->assertSame('empty', Shapes::size(0));
    }

    public function testEndsTheProcess(): void
    {
        Shapes::size(9);
        exit(3);
    }

    public function testIsNeverStarted(): void
    {
        $this->assertSame('number', Shapes::kind(1));
    }
}
