<?php

declare(strict_types=1, ticks=2);

namespace App\Places;

use App\{Http\Request as Asked, function Http\send};

// What stands where a switch may not: what is written to, taken by
// reference, looked at for whether it is there, or read before anything runs.
function &reaches(array &$list, ?object $of, string $name)
{
    static $count = 1 + 1;
    $of::$made[1 + 1]->with(1 + 2)->name = 1;
    $first = $of?->list()[0]->name::NAME;
    $second = reaches($of?->list[0], $of?->a::$b, $of?->c::make(1)->d());
    $third = $of?->c()->d()->e;
    $fourth = $of?->a::NAME->b;
    [$a, ['k' => $c]] = $list;
    list('a' => $a, 1 + 1 => list($b)) = $list;
    [&$a, $b] = $list;
    $other = &$list[count($list) - 1];
    foreach ($list as $key => &$value) {
        $value += 1;
    }
    foreach ($list as ['one' => $one, 'two' => [$two]]) {
        $one++;
    }
    foreach ([1 + 1, 2] as list($one)) {
        --$one;
    }
    unset($list[1 + 1], $of->names[$name . 'a']);
    global $$name;
    if (isset($list[1 + 1]) || empty($list[$count - 1] ?? null)) {
        return $list[1 + 1];
    }
    $all = get_defined_vars();
    $all = array_filter(get_defined_vars(), fn ($each) => $each > 1);
    assert($count > 1 && $first);
    assert((function () { return 1 > 0; })());
    $all = get_defined_vars()['a'] . 'b';
    $object = new ($name . 'a')(1 + 1);
    echo "a{$list[1 + 1]}b $list[1]", $object instanceof $name;

    return $list;
}

// What a function can have only once, and loops however they are written.
function loops(iterable $each, int $most): \Generator
{
    for ($i = 0; $i < $most; $i++) $most -= 1;
    for ($i = 0; $i < $most; $i++):
        $most -= 1;
    endfor;
    foreach ($each as $one) $most += $one;
    foreach ($each as $one):
        yield $one => $most + 1;
    endforeach;
    while ($most > 1) $most--;
    while ($most > 1):
        if ($most === 5) continue;
        $most--;
    endwhile;
    do $most++; while ($most < 9);
    foreach ($each as $one) continue;
    foreach ($each as $one) break;
    while ($most > 1) {--$most; $most -= 1;}
    if ($most > 3) {
        static $seen = [1];
        $seen[] = $most * 2;
    }
    if ($most > 4) {
        again:
        $most = $most - 1;
        if ($most > 9) goto again;
    }
    if ($each) {
        yield from $each;
    }
    function inner($a) { return $a + 1; }
    $made = new class($most + 1) extends \ArrayObject { public $a = 1 + 1; };
    return;
}

function late()
{
    if (yield) {
        yield 1;
    }
    send(yield 1);
    $given = (yield) . 'a';
    throw new \Exception('a' . 'b');
}

function only($a)
{
    yield $a;
}

// Text that cannot go on one line, and text that can.
function text(string $a, int $b): string
{
    $line = $b + __LINE__;
    $one = strtolower('a
b\'\\"$c') . trim("x
y\"\\
{$a}z");
    $two = trim(<<<TEXT
        a {$a}
        b
        TEXT);
    ?>
    <p><?= $b + 1 ?></p>
    <?php
    if ($b > 1) { ?>
        html
    <?php }
    /* one */ $three = trim(/* two
        lines */ $a . "\\" . "a\\\\
b"); // three

    return trim($one) . "\
" . trim("\
") . $line;
}

final class Hooked
{
    public string $name {
        get => trim($this->name);
        set(string $value) => trim($value);
    }

    public array $list {
        &get {
            $list = [1 + 1];
            return $list;
        }
    }

    public array $kept {
        set {
            $this->kept = array_filter($value);
        }
    }

    public function __construct(private readonly int $a = 1 + 1) {}

    public static function make(): static
    {
        return new static(1);
    }

    public function arrow(): \Closure
    {
        return static fn &($a) => $a['b'];
    }
}
