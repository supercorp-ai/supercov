<?php
// What one probe costs, by how it is written and where it writes to.
declare(strict_types=1);

final class SupercovProbe
{
    public static array $h = [];
}

$GLOBALS['__s'] = [];
function none(int $x): int { $y = $x + 1; $y = $y + 2; $y = $y * 3; return $y; }
function by_static(int $x): int { \SupercovProbe::$h[1001] = 1; $y = $x + 1; \SupercovProbe::$h[1002] = 1; $y = $y + 2; \SupercovProbe::$h[1003] = 1; $y = $y * 3; \SupercovProbe::$h[1004] = 1; return $y; }
function by_alias(int $x): int { $__s = &\SupercovProbe::$h; $__s[1001] = 1; $y = $x + 1; $__s[1002] = 1; $y = $y + 2; $__s[1003] = 1; $y = $y * 3; $__s[1004] = 1; return $y; }
function by_global(int $x): int { global $__s; $__s[1001] = 1; $y = $x + 1; $__s[1002] = 1; $y = $y + 2; $__s[1003] = 1; $y = $y * 3; $__s[1004] = 1; return $y; }
function by_call(int $x): int { probe(1001); $y = $x + 1; probe(1002); $y = $y + 2; probe(1003); $y = $y * 3; probe(1004); return $y; }
function probe(int $n): void { \SupercovProbe::$h[$n] = 1; }
function one_static(int $x): int { \SupercovProbe::$h[1001] = 1; return $x + 1; }
function one_alias(int $x): int { $__s = &\SupercovProbe::$h; $__s[1001] = 1; return $x + 1; }
function one_none(int $x): int { return $x + 1; }

$rounds = 2_000_000;
$measure = static function (string $name) use ($rounds): float {
    $best = INF;
    for ($round = 0; $round < 5; ++$round) {
        $started = hrtime(true);
        for ($i = 0; $i < $rounds; ++$i) {
            $name($i);
        }
        $best = min($best, (hrtime(true) - $started) / $rounds);
    }
    return $best;
};
foreach (['sparse', 'filled'] as $store) {
    $h = $store === 'filled' ? array_fill(0, 20000, 0) : [];
    \SupercovProbe::$h = $h;
    $GLOBALS['__s'] = $h;
    $base = $measure('none');
    foreach (['by_static', 'by_alias', 'by_global', 'by_call'] as $name) {
        printf("%s %-10s %6.1f ns a call, %5.1f ns a probe\n", $store, $name, $time = $measure($name), ($time - $base) / 4);
    }
    $base = $measure('one_none');
    foreach (['one_static', 'one_alias'] as $name) {
        printf("%s %-10s %6.1f ns a call, %5.1f ns a probe\n", $store, $name, $time = $measure($name), $time - $base);
    }
}
// What a test boundary costs with 500 or 3000 numbers written since the last.
foreach ([500, 3000] as $touched) {
    foreach (['sparse', 'filled'] as $store) {
        $keys = [];
        mt_srand(1);
        while (count($keys) < $touched) {
            $keys[mt_rand(0, 19999)] = true;
        }
        $keys = array_keys($keys);
        $zeros = array_fill(0, 20000, 0);
        \SupercovProbe::$h = $store === 'filled' ? $zeros : [];
        $bytes = 0;
        $started = hrtime(true);
        for ($i = 0; $i < 300; ++$i) {
            foreach ($keys as $key) {
                \SupercovProbe::$h[$key] = 1;
            }
            $hit = $store === 'filled' ? array_keys(\SupercovProbe::$h, 1, true) : array_keys(\SupercovProbe::$h);
            $bytes += strlen(pack('V*', ...$hit));
            \SupercovProbe::$h = $store === 'filled' ? $zeros : [];
        }
        printf("%s %d numbers: %.1f us from writing them to the packed record\n", $store, $touched, (hrtime(true) - $started) / 300 / 1e3);
    }
}
