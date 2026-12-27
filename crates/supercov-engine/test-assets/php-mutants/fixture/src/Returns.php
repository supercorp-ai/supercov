<?php

namespace Fixture;

class Returns extends \stdClass
{
    private array $all = [];

    public function nothing(): void
    {
        if ($this->all) {
            return;
        }
        $this->all[] = 1;

        return;
    }

    public function untyped($a)
    {
        if ($a) {
            return;
        }
        if ($a === 1) {
            return null;
        }
        if ($a === 2) {
            return \null;
        }
        if ($a === 3) {
            return $this;
        }
        if ($a === 4) {
            return 5;
        }

        return -5;
    }

    public function typed($a): array
    {
        if ($a) {
            return $this->all;
        }
        if ($a === 1) {
            return $a;
        }
        if ($a === 2) {
            return ($a);
        }

        return array_values($a);
    }

    public function last($a): int
    {
        if ($a) {
            return 0;
        } else {
            return +1;
        }
    }

    public function followed($a): ?int
    {
        return 3;

        return $a;
    }

    public function numbers($a): int|float
    {
        switch ($a) {
            case 1:
                return -(1.5);
            case 2:
                return 0.0;
            case 3:
                return 2.5;
            case 4:
                return 99999999999999999999;
            case 5:
                return -0;
            case 6:
                return - -1;
            case 7:
                return (9);
        }

        return +2;
    }

    public function calls($a)
    {
        if ($a === 1) {
            return strlen($a);
        }
        if ($a === 2) {
            return $a();
        }
        if ($a === 3) {
            return $a->run();
        }
        if ($a === 4) {
            return new Returns();
        }
        if ($a === 5) {
            return new self;
        }
        if ($a === 6) {
            return new static();
        }
        if ($a === 7) {
            return new parent();
        }
        if ($a === 8) {
            return new $a();
        }
        if ($a === 9) {
            return new class ($a) extends Returns {
                public function inner(): int
                {
                    return 1;
                }
            };
        }
        if ($a === 10) {
            return (strlen($a));
        }
        ?>
        <?php return strlen($a) ?>
        <?php
    }

    public function itself($a): static
    {
        return $this;
    }

    public function orNothing($a): ?static
    {
        if ($a) {
            return strlen($a);
        }

        return $this;
    }

    public function either($a): Returns|null
    {
        if ($a) {
            return ($this);
        }

        return $a;
    }

    public function both($a): \Countable&\Traversable
    {
        return strlen($a);
    }

    public function closures($a): array
    {
        $b = function ($c) {
            if ($c) {
                return strlen($c);
            }

            return $c;
        };
        $d = function ($c): array {
            return $c;
        };
        $e = fn ($c) => $c + 1;
        $f = fn ($c): array => array_map(function ($x) {
            return -$x;
        }, $c);
        $g = function () {
            return fn () => 1;
        };

        return [$b, $d, $e, $f, $g];
    }

    public function declares($a)
    {
        if ($a) {
            return 1;
        }

        function declaredInside()
        {
            return 2;
        }
    }

    public function float(): float
    {
        return 1;
    }

    public function bool(): bool
    {
        return true;
    }

    public function text(): string
    {
        return 'x';
    }

    public function object(): object
    {
        return new \stdClass();
    }

    public function mixed(): mixed
    {
        return strlen('x');
    }

    public function named(): Returns
    {
        return new Returns();
    }
}
