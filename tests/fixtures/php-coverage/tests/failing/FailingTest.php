<?php

declare(strict_types=1);

use PHPUnit\Framework\TestCase;
use Shop\Shapes;

/** One of each way a test can end. */
final class FailingTest extends TestCase
{
    public function testPasses(): void
    {
        $this->assertSame('number', Shapes::kind(1));
    }

    public function testFails(): void
    {
        $this->assertSame('number', Shapes::kind([]));
    }

    public function testThrows(): void
    {
        Shapes::kind(true);
        throw new RuntimeException('unexpected');
    }

    public function testIsSkipped(): void
    {
        $this->markTestSkipped('not today');
    }

    public function testIsIncomplete(): void
    {
        $this->markTestIncomplete('not yet');
    }

    public function testAssertsNothing(): void
    {
        Shapes::size(0);
    }
}
