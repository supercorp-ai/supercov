<?php

declare(strict_types=1);

use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Depends;
use PHPUnit\Framework\Attributes\Group;
use PHPUnit\Framework\TestCase;
use Shop\Shapes;

final class ShapesTest extends TestCase
{
    /** @var Shapes */
    private $shapes;

    protected function setUp(): void
    {
        $this->shapes = new Shapes();
    }

    /**
     * @dataProvider flags
     */
    #[DataProvider('flags')]
    public function testClassify(string $expected, bool $a, bool $b, bool $c): void
    {
        $this->assertSame($expected, Shapes::classify($a, $b, $c));
    }

    /** @return array<string, array{string, bool, bool, bool}> */
    public static function flags(): array
    {
        return [
            'both' => ['yes', true, true, false],
            'one alone' => ['no', true, false, false],
            'none' => ['no', false, true, true],
        ];
    }

    /**
     * @group slow
     */
    #[Group('slow')]
    public function testSize(): void
    {
        $this->assertSame('empty', Shapes::size(0));
        $this->assertSame('large', Shapes::size(9));
    }

    public function testKind(): void
    {
        $this->assertSame('number', Shapes::kind(1));
        $this->assertSame('text or flag', Shapes::kind('a'));
        $this->assertSame('other', Shapes::kind(null));
    }

    public function testTotal(): int
    {
        $total = Shapes::total([1, 2]);
        $this->assertSame(6, $total);

        return $total;
    }

    /**
     * @depends testTotal
     */
    #[Depends('testTotal')]
    public function testTotalOfNothing(int $total): void
    {
        $this->assertGreaterThan(Shapes::total([]) - 1, $total);
    }

    public function testLength(): void
    {
        $this->assertSame(3, $this->shapes->length('cat'));
        $this->assertSame(3, $this->shapes->length('cat'));
    }

    public function testSafely(): void
    {
        $this->assertSame('fine', Shapes::safely(function () {
            return 'fine';
        }));
        $this->assertSame('invalid', Shapes::safely(function () {
            throw new InvalidArgumentException('no');
        }));
    }

    public function testInitials(): void
    {
        $this->assertSame(['a', 'b'], Shapes::initials(['ann', '', 'bob']));
        $this->assertSame('hi', Shop\greet());
    }
}
