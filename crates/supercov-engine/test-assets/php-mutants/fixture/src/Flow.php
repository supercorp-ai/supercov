<?php

namespace Fixture;

use DomainException;
use LogicException;
use RuntimeException as Failure;
use Throwable;

class Flow
{
    private $next;

    public function loops(array $a, int $b): array
    {
        while ($b > 0) {
            if ($b === 5) {
                break;
            }
            $b--;
            continue;
        }
        while (count($a)):
            array_pop($a);
        endwhile;
        do {
            $b++;
        } while ($b < 5 && $a);
        for ($i = 0; $i < 5; $i++) {
            continue 1;
        }
        for ($i = 0, $j = 1; $i < 5, $j < 9; $i++, ++$j) {
            foreach ($a as $key => $value) {
                break 2;
            }
        }
        for (;;) {
            break;
        }
        for (; ; $i++) {
            if ($i > 9) {
                break  /* out */  ;
            }
        }
        foreach ([1, 2] as $value) {
            switch ($value) {
                case 1:
                    break;
                case 2:
                    continue 2;
                default:
                    if ($b) {
                        break;
                    }
            }
        }
        foreach ($this->loops([], 1) as $value):
            echo $value;
        endforeach;

        return $a;
    }

    public function choices($a, $b): int
    {
        if ($a) {
            $a = 1;
        } elseif ($b) {
            $a = 2;
        } else if ($a && $b) {
            $a = 3;
        } elseif (isset($a[1])) {
            $a = 4;
        } else {
            $a = 5;
        }
        if ($a):
            $b = 1;
        elseif (strlen($b)):
            $b = 2;
        elseif ($a === $b):
            $b = 2;
        else:
            $b = 3;
        endif;
        if (!$b) {
            $b = 1;
        }
        if ($b instanceof Flow) {
            $b = 1;
        }
        if ($b = $a) {
            $b = 1;
        }
        if ((($this->next))) {
            $b = 1;
        }
        if ($this->next[0]) {
            $b = 1;
        }
        if (static::class) {
            $b = 1;
        }
        if (empty($a)) {
            $b = 1;
        }
        if (function () {}) {
            $b = 1;
        }
        if ("{$a}") {
            $b = 1;
        }

        return $a <=> $b;
    }

    public function cases($a): string
    {
        switch ($a) {
            case 1:
            case 2:
                return 'few';
            case 3:
                ;
            case 4;
                return 'some';
            case 5:
                echo 'five';
            case 6:
                return 'many';
            case 'x':
            default:
                throw new LogicException('none');
        }
    }

    public function arms($a): string
    {
        $one = match ($a) {
            1 => 'one',
        };
        $all = match (true) {
            default => 'all',
        };
        $some = match ($a) {
            1, 2 => 'few',
            3 => 'three',
            4, 5, 6, => 'many',
            default => throw new DomainException('none'),
        };
        $last = match ($a) {
            default => 'any',
            7 => 'seven',
        };

        return $one . $all . $some . $last;
    }

    public function attempts($a): mixed
    {
        try {
            $a->run();
        } catch (Failure | LogicException $error) {
            $a = 1;
        }
        try {
            $a->run();
        } catch (Failure $error) {
            $a = 1;
        } catch (LogicException | DomainException | \TypeError) {
        } catch (Throwable $error) {
            ;
        }
        try {
            $a->run();
        } catch (Failure) {
            throw $a;
        } catch (LogicException $error) {
            throw new Failure('again', 0, $error);
        } finally {
            $a->close();
        }
        try {
            return $a->run();
        } finally {
            $a->close();
        }
    }

    public function thrown($a): never
    {
        $a = $a ?? throw new Failure('none');
        switch ($a) {
            case 1:
                throw new Failure('one');
            default:
                if ($a) {
                    throw new Failure('some');
                }
                throw new Failure('other');
        }
    }

    public function calls($a): void
    {
        strlen($a);
        \strlen($a);
        assert($a);
        fclose($a);
        closedir($a);
        curl_close($a);
        curl_multi_close($a);
        mysqli_close($a);
        mysqli_free_result($a);
        openssl_free_key($a);
        socket_close($a);
        $a();
        $a->run();
        $a?->run();
        Flow::cases($a);
        self::cases($a)->next->run();
        (strlen($a));
        new Flow();
        $b = strlen($a);
        $a->next;
        exit(1);
    }

    public function safely($a): array
    {
        return [$a?->next, $a?->run(), $a?->next?->run()?->last, $a->next?->{$a}];
    }

    public function copies($a): object
    {
        $b = clone $a;
        $b = clone ($a->next);
        $b = clone($a)->next;

        return clone $this;
    }

    public function jumps($a)
    {
        again:
        if ($a--) {
            goto again;
        }
        global $all;
        static $kept = 1;
        unset($a);
        ?>
        <p><?= $all ?: $kept ?></p>
        <?php strlen($all) ?>
        <?php
        echo $all, $kept . 'x';
        print $all;
    }
}
