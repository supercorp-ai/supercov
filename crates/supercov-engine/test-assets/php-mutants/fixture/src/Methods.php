<?php

namespace Fixture;

use Countable;
use Lazy\Unlisted;
use Nowhere\Unknown;

class Methods extends Base implements Countable
{
    use Helps {
        helped as protected helpedOtherwise;
        helped as shownToo;
        helpedInside as public;
    }

    public const A = 1 + 2;

    public int $property = 1 + 2;

    public function __construct(private int $a = 5)
    {
        $this->a += 1;
    }

    public function __destruct()
    {
    }

    public function told(int $a = 3): int
    {
        return $a + 1;
    }

    public function shown(): int
    {
        return parent::shown() + 1;
    }

    protected function kept(): int
    {
        return 2;
    }

    protected function asked(): int
    {
        return 3;
    }

    protected function needed(): int
    {
        return 3;
    }

    public function count(): int
    {
        return 0;
    }

    public function helped(): int
    {
        return 1;
    }

    public function mine(): int
    {
        return 1;
    }

    function unsaid(): int
    {
        return 1;
    }

    static function unsaidStatic(): int
    {
        return 1;
    }

    final protected function closed(): int
    {
        return 1;
    }

    final public static function open(): int
    {
        return 1;
    }

    protected static function inside(): int
    {
        return 1;
    }

    private function own(): int
    {
        return 1;
    }

    #[Attribute(1)]
    public function &byReference(array &$a)
    {
        $b = &$a[0];

        return $b;
    }

    public function made(): array
    {
        return [
            new class implements Countable {
                public function count(): int
                {
                    return 1;
                }

                public function mine(): int
                {
                    return 1;
                }
            },
            new class extends Base {
                public function told(int $a = 1): int
                {
                    return 1;
                }

                protected function asked(): int
                {
                    return 1;
                }
            },
            new class {
                protected function mine(): int
                {
                    return 1;
                }
            },
        ];
    }
}
