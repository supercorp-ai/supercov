// Every construct the PHP instrumenter rewrites, measured end to end.
//
//   node scripts/php-syntax-zoo.mjs
//
// A small library whose tests drive each construct both ways: branches and
// loops without braces and with colons, `goto`, cases that run into each
// other, every way out of a `try`, `and`, `or` and `xor`, values with a
// fallback, chains with `?->`, `match`, generators, references, enums,
// property hooks, pipes, closures in attributes and constants, and a page of
// HTML. Its tests print what each call gives, which has to be the same with
// Supercov as without it, and each file is read back for what they showed: a
// construct measured wrongly reads as uncovered here.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, resolve } from 'node:path';

const repository = resolve(import.meta.dirname, '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`);
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-php-syntax-zoo-'));
const root = resolve(temporary, 'zoo');

const php = process.env.SUPERCOV_PHP ?? 'php';
const asked = spawnSync(php, ['-r', 'echo PHP_VERSION_ID;'], { encoding: 'utf8' });
assert.ok(Number(asked.stdout) >= 80500, `php-syntax-zoo needs PHP 8.5 or newer (or SUPERCOV_PHP): ${asked.error ?? asked.stdout + asked.stderr}`);

const files = {
  'composer.json': '{ "autoload": { "psr-4": { "Zoo\\\\": "src/" } } }\n',
  'src/flow.php': String.raw`<?php

namespace Zoo;

function braceless($a, $b)
{
    if ($a) return 1; else if ($b) return 2; else return 3;
}

function dangling($rows, $only = null)
{
    $n = 0;
    foreach ($rows as $row) foreach ($row as $cell) if ($cell !== $only) $n += $cell; elseif ($only) $n--;
    return $n;
}

function empties($a)
{
    $log = [];
    if ($a); else $log[] = 'else of an empty body';
    if ($a) { } elseif ($a === 0) { } else { $log[] = 'neither'; }
    return $log;
}

function colons($a)
{
    $log = [];
    if ($a > 2): $log[] = 'many'; elseif ($a): $log[] = 'some'; endif;
    if (!$a): elseif ($a === 1): $log[] = 'one'; else: $log[] = 'more'; endif;
    for ($i = 0; $i < $a; $i++): $log[] = $i; endfor;
    while ($i-- > 1): $log[] = -$i; endwhile;
    foreach ($log as $entry): $last = $entry; endforeach;
    switch ($a): case 1: $log[] = 'case'; break; default: $log[] = 'default'; endswitch;
    return [$log, $last ?? null];
}

function jumps($n, $inner)
{
    $log = [];
    for ($i = 0; $i < $n; $i++) {
        if ($i === 0) continue;
        foreach ($inner as $j) { if ($j === 2) continue 2; $log[] = "$i.$j"; if ($i === 3) break 2; }
        $log[] = "end $i";
    }
    return $log;
}

function labels($n)
{
    $k = 0;
    again:
    $k++;
    if ($k < $n) goto again;
    if ($n > 5) goto done;
    $k += 100;
    done:
    return $k;
}

function switched($x)
{
    $s = '';
    switch ($x) {
        case 1:
            $s .= 'a';
        default:
            $s .= 'd';
        case 2:
        case 3:
            $s .= 'b';
            break;
        case 4: { $s .= 'c'; return $s; }
        case 5: $s .= 'e';
    }
    switch (true) { case $x > 1 && $x < 4: $s .= '!'; break; case $x === 5: }
    return $s;
}

function skipping($n)
{
    $s = '';
    for ($i = 0; $i < $n; $i++) { switch ($i) { case 0: continue 2; case 1: break; } $s .= $i; }
    switch ($n) { }
    return $s;
}

function ticking($x)
{
    declare(ticks=1) { $x++; }
    declare(ticks=1): $x++; enddeclare;
    return $x;
}
`,
  'src/loops.php': String.raw`<?php

namespace Zoo;

function drained($list) { while (array_pop($list)); return $list; }

function counted($n)
{
    for ($i = 0; $i < $n; $i++);
    do $i--; while ($i > 3 && $i % 5);
    do { if ($i < 0) break; $i--; } while (true);
    while (true) { if (++$i > 2) break; }
    for (;;) { if (--$i < 1) break; }
    for ($j = 0, $k = 5; $j < 1, $k > $n; $k--) $i += $k;
    return $i;
}

function pairs($rows)
{
    $sum = 0;
    foreach ($rows as $key => [$a, $b]) $sum += $a * $b + $key;
    foreach ($rows as list(, $b)) $sum += $b;
    foreach ($rows as &$row) $row[0] *= 2;
    unset($row);
    return [$sum, $rows];
}

function looked_for($rows, $wanted)
{
    foreach ($rows as $row) {
        while ($row) { if (array_pop($row) === $wanted) break 2; }
        if ($wanted === null) return 'nothing to look for';
    }
    return isset($row) ? count($row) : -1;
}
`,
  'src/values.php': String.raw`<?php

namespace Zoo;

function fallbacks($given, $options)
{
    return [
        $given ?? 'none',
        $options['a']['b'] ?? $given ?? 'last',
        $given ?: 0 ?: 'c',
        $options['x'] ?? ($given ? 'set' : 'unset'),
        isset($options['a']) ? 'has' : 'lacks',
        empty($given) ? 'empty' : 'full',
    ];
}

function assigned($cache, $key)
{
    $cache[$key] ??= strtoupper($key);
    $cache['deep'][$key] ??= $cache[$key] === 'A' ? 1 : 2;
    return $cache;
}

function decided($a, $b, $c)
{
    $said = [];
    if (($a || $b) && $c) $said[] = 'if';
    $said[] = !($a && !($b || !$c)) ? 'no' : 'yes';
    $said[] = $a and $said[] = 'and';
    $a or $said[] = 'or';
    $said[] = ($a xor $b) ? 'differ' : 'same';
    $said[] = $a && $b || $c;
    while ($a && ($b || $c)) { $said[] = 'while'; $a = false; }
    return $said;
}

function written($o, $x)
{
    return "in {$o['k']} $o[k] {$o[$x ?? 'k']}" . <<<T
      heredoc {$o['k']}
        and {$o[$x ? 'z' : 'k']}
      T . <<<'N'
      as {$it} is
      N;
}

function checked($x)
{
    try { assert($x > 3 && $x < 5); return 'held'; } catch (\AssertionError $e) { return $e->getMessage(); }
}

function locals($a)
{
    if ($a) $b = func_get_args();
    return get_defined_vars();
}

function counting() { static $calls = 0, $step = 1 + 1; $calls += $step; return $calls; }

function named(int $a, int $b = 2, int ...$c): array { return $a > $b ? [$a] : [$b, ...$c]; }

function assigning($p)
{
    if (($m = $p->next) && $m->x === 2 || $p->x > 5) return 'found';
    [$q, [, $w]] = [$p->x ?: 'zero', [2, 3]];
    return [$q, $w];
}

final class Counted implements \ArrayAccess
{
    public $log = '';
    private $in = ['a' => 1];
    public function offsetExists(mixed $k): bool { $this->log .= "e$k "; return isset($this->in[$k]); }
    public function offsetGet(mixed $k): mixed { $this->log .= "g$k "; return $this->in[$k]; }
    public function offsetSet(mixed $k, mixed $v): void { $this->log .= "s$k "; $this->in[$k] = $v; }
    public function offsetUnset(mixed $k): void { unset($this->in[$k]); }
    public function __get($name) { $this->log .= "get:$name "; return 3; }
    public function __isset($name) { $this->log .= "isset:$name "; return $name === 'yes'; }
}

/** What a fallback asks of an object, and in what order. */
function asked($c, $key, $name)
{
    $found = [$c[$key] ?? 0, $c->$name ?? 'no', isset($c[$key]), empty($c[$key])];
    $c[$key] ??= 5;
    unset($c[$key]);
    return [$found, $c->log];
}
`,
  'src/failures.php': String.raw`<?php

namespace Zoo;

function attempted($how)
{
    $log = [];
    try {
        if ($how === 'logic') throw new \LogicException('logic');
        if ($how === 'type') throw new \TypeError('type');
        if ($how === 'return') return ['returned'];
        $log[] = 'through';
    } catch (\LogicException | \RangeException $e) {
        $log[] = $e->getMessage();
    } catch (\TypeError) {
        $log[] = 'typed';
    } finally {
        $log[] = 'finally';
    }
    return $log;
}

function leaving($rows)
{
    $log = [];
    foreach ($rows as $row) {
        try {
            if ($row === 'skip') continue;
            if ($row === 'stop') break;
            if ($row === 'jump') goto out;
            if ($row === 'fail') throw new \LogicException($row);
            $log[] = $row;
        } catch (\LogicException $e) { $log[] = 'caught'; }
    }
    $log[] = 'end';
    out:
    return $log;
}

function rethrown($deep)
{
    try {
        try { if ($deep) throw new \Exception('inner'); return 'quiet'; } catch (\Exception $e) { if ($deep > 1) throw $e; return 'handled'; }
    } catch (\Exception $e) {
        return $e->getMessage();
    }
}

function bottomless(int $n): int
{
    try { return $n > 0 ? bottomless($n - 1) + 1 : throw new \Exception('bottom'); } catch (\Exception) { return 0; } finally { if ($n === 2) echo "two\n"; }
}

function nothing($x) { try { if ($x === 1) { return; } if ($x) throw new \Exception('refused'); echo "through\n"; } catch (\Exception $e) { echo $e->getMessage(), "\n"; } }

function numbers($n)
{
    try {
        for ($i = 0; $i < $n; $i++) { $got = yield $i => $i * 2; if ($got) $n = $got; }
        return $i ?: 'nothing';
    } finally { echo "over\n"; }
}

function delegated($n) { $r = yield from numbers($n); return (yield 5) ?? "sent nothing after $r"; }

function &slot(array &$all, $key)
{
    if (!isset($all[$key])) $all[$key] = null;
    return $all[$key];
}

function &doubled(array &$a) { foreach ($a as $k => &$v) { yield $k => $v; } }
`,
  'src/Point.php': String.raw`<?php
declare(strict_types=1);

namespace Zoo;

use function strlen;

enum Suit: string
{
    case Hearts = 'H';
    case Spades = 'S';
    const Wild = self::Spades;

    public function color(): string { return match ($this) { self::Hearts => 'Red', self::Spades => 'Black' }; }

    public static function pick(?string $x): self { return self::tryFrom($x ?? 'S') ?? self::Wild; }
}

final readonly class Point
{
    public function __construct(public int $x = 0, public ?Point $next = null, public array $tags = [null]) {}
    public function with(int $x): static { return clone($this, ['x' => $x]); }
    public function far(): ?int { return $this->next?->next?->with(9)->x; }
    public function asks(): array { return [isset($this->next?->next?->x), empty($this->next?->next->x), $this->next?->tags[0]?->x]; }
}

function sized(int|string $v): string
{
    return match (true) { is_int($v) && $v > 3, $v === 'big' => 'big', is_int($v) => 'int', default => throw new \InvalidArgumentException("no $v") };
}

function matched($x)
{
    try { return match ($x) { 1, 2 => 'low', 5 => match (true) { default => 'five' } }; } catch (\UnhandledMatchError) { return 'unhandled'; }
}

abstract class Shape
{
    const SIDES = 1 ?: 2;
    public static $made = PHP_INT_SIZE > 4 ? 'big' : 'small';
    abstract protected function area(): int;
    public static function make(): static { return new static; }
    public function __call(string $n, array $a): mixed { return $n === 'magic' ? $a : $this->area(); }
}

final class Box extends Shape
{
    use Named;
    private ?array $cache = null;
    protected function area(): int { static $calls = 0; return ++$calls; }
    public function get(string $k): string { return $this->cache[$k] ??= (function () use ($k) { return strtoupper($k); })(); }
}

final class Pile extends Shape implements \Countable { use Named; protected function area(): int { return 0; } public function count(): int { return 0; } }

final class Heap { use Named; }

trait Named { public function name(): string { return static::class . ($this instanceof Shape && !$this instanceof \Countable ? '' : '?'); } }

function comparing() { return fn(int $n) => fn(int $m) => $n > $m ? 'n' : ($m > $n ? 'm' : 'same'); }

function built($given)
{
    $of = strlen(...);
    return new class($given ?? $of('abc')) { public function __construct(public int $v) {} public function twice(): int { return $this->v > 2 ? $this->v * 2 : 0; } };
}
`,
  'src/Temperature.php': String.raw`<?php

namespace Zoo;

#[\Attribute(\Attribute::TARGET_ALL)]
class Check { public function __construct(public ?\Closure $c = null) {} }

const FORMATS = [static function (int $n) { return $n > 9 ? 'wide' : 'narrow'; }];

final class Temperature
{
    public function __construct(private float $c = 0.0, public string $unit = 'C' { set(string $u) { $this->unit = $u === 'x' ? '' : $u; } get => $this->unit ?: '?'; }) { if ($c > 5) { $this->c = 5; } }
    #[Check(static function (int $x): bool { return $x > 1 || $x < -1; })]
    public float $f { get => $this->c > 0 ? $this->c * 1.8 + 32 : 32.0; set(float $v) => $this->c = ($v - 32) / 1.8; }
    public private(set) array $log = [] { &get { $r = &$this->log; return $r; } }
    public string $virtual { get { return $this->unit . ($this->c > 1 ? '+' : '-'); } }
    public function add(string $x): static { $this->log[] = $x; return $this; }
}

interface HasName { public string $name { get; } }
abstract class Base implements HasName { abstract public string $name { get; } }
final class Named2 extends Base { public function __construct(private int $n) {} public string $name { get => 'b' . ($this->n > 4 ? '64' : '32'); } }

function piped($s) { return $s |> trim(...) |> (fn($s) => $s !== '' ? strtoupper($s) : 'empty') |> strlen(...); }

function first($list) { (void) count($list); return array_find($list, fn($x) => $x > 1 && $x < 3) ?? 'none'; }
`,
  'src/blocks.php': String.raw`<?php declare(ticks=5);
namespace Zoo\One { const A = 1; function f($x) { return $x ?: A; } }
namespace Zoo\Two { use function Zoo\One\f; class K { function m($x) { return f($x) > 2 && $x !== 5 ? __NAMESPACE__ : __METHOD__; } } }
namespace { function outermost($x) { return \Zoo\One\f($x) . __LINE__; } }
`,
  'src/page.php': String.raw`<!doctype html>
<h1><?= $title ?? 'untitled' // named ?></h1>
<?php if ($rows !== null): ?>
<ul>
<?php foreach ($rows as $row): ?>
  <li><?= $row ? $row : '-', '.' ?></li>
<?php endforeach ?>
</ul>
<?php elseif ($title): ?>
<p>empty</p>
<?php else: ?>
<p>nothing</p>
<?php endif; ?>
<?php while ($left-- > 0) // the body is the tag ?>
-
<?php if ($title) echo 'named' # another ?>

<?php if ($left < -1) { ?>
<hr>
<?php } else { ?>
<br>
<?php }
`,
  'src/tool.php': String.raw`#!/usr/bin/env php
<?php
if ($argc > 1 and $argv[1]) echo $argv[1], ' ';
$rest = fopen(__FILE__, 'r');
fseek($rest, __COMPILER_HALT_OFFSET__);
echo trim(stream_get_contents($rest)), "\n";
$argc > 2 or exit(3);
echo "over\n";
__halt_compiler();
the data && more <?php ?>
`,
  // What no probe can stand in, and is said to be so.
  'src/limits.php': String.raw`<?php

namespace Zoo;

function &tried(array &$all) { try { return $all[0]; } catch (\Exception $e) { return $all[1]; } }

function limited(array $a, $p) { $of = fn&(array &$b) => $b; return [$of($a), "to $p?->x"]; }
`,
  'tests/zoo.php': String.raw`<?php

use function Zoo\{asked, assigned, assigning, attempted, bottomless, braceless, built, checked, colons, comparing, counted, counting, dangling, decided, delegated, doubled, drained, empties, fallbacks, first, jumps, labels, leaving, limited, locals, looked_for, matched, named, nothing, numbers, pairs, piped, rethrown, sized, skipping, slot, switched, ticking, tried, written};
use Zoo\{Box, Check, Counted, Heap, Named2, Pile, Point, Suit, Temperature};

foreach (glob(__DIR__ . '/../src/*.php') as $file) if (!in_array(basename($file), ['page.php', 'tool.php'])) require_once $file;

function say(string $what, ...$results) { echo $what, ' ', json_encode($results), "\n"; }

say('braceless', braceless(1, 0), braceless(0, 1), braceless(0, 0));
say('dangling', dangling([[1, 2], [], [3]]), dangling([[1, 2]], 2), dangling([[null]]), dangling([]));
say('empties', empties(1), empties(0), empties(null));
say('colons', colons(0), colons(1), colons(3));
say('jumps', jumps(0, []), jumps(2, []), jumps(5, [1, 2]), jumps(3, [1]));
say('labels', labels(3), labels(6));
say('switched', switched(1), switched(2), switched(3), switched(4), switched(5), switched(9));
say('skipping', skipping(0), skipping(3));
say('ticking', ticking(1));

say('drained', drained([0, 1, 1]));
say('counted', counted(0), counted(8));
say('pairs', pairs([]), pairs([[1, 2], [3, 4]]));
say('looked for', looked_for([], 1), looked_for([[1, 2], [3]], 1), looked_for([[1], [2, 3]], 3), looked_for([[1]], null), looked_for([[1]], 5));

say('fallbacks', fallbacks(null, []), fallbacks(1, []), fallbacks(1, ['a' => ['b' => 2], 'x' => 3]));
say('assigned', assigned([], 'a'), assigned([], 'b'), assigned(['a' => 1, 'deep' => ['a' => 2]], 'a'));
foreach ([true, false] as $a) foreach ([true, false] as $b) foreach ([true, false] as $c) say('decided', decided($a, $b, $c));
say('written', written(['k' => 'v', 'z' => 'w'], null), written(['k' => 'v', 'z' => 'w'], 'z'));
say('checked', checked(4), checked(1), checked(9));
say('locals', locals(1), locals(0));
say('counting', counting(), counting());
say('named', named(b: 1, a: 3), named(1, 2, ...[3, 4]));
say('assigning', assigning(new Point(1, new Point(2))), assigning(new Point(6, new Point(3))), assigning(new Point(0)), assigning(new Point(1, new Point(3))));
say('asked', asked(new Counted, 'a', 'yes'), asked(new Counted, 'b', 'no'));

say('attempted', attempted('logic'), attempted('type'), attempted('return'), attempted('fine'));
say('leaving', leaving([]), leaving(['skip', 'a', 'fail', 'stop', 'b']), leaving(['jump']));
say('rethrown', rethrown(0), rethrown(1), rethrown(2));
say('bottomless', bottomless(3));
nothing(1); nothing(0); nothing(2);
foreach ([numbers(2), numbers(0), delegated(1)] as $generator) { foreach ($generator as $k => $v) say('yielded', $k, $v); say('returned', $generator->getReturn()); }
$g = numbers(5); $g->current(); $g->send(2); say('sent', $g->valid());
$g = delegated(0); $g->current(); $g->send('hello'); say('sent', $g->getReturn());
$all = []; $slot = &slot($all, 'x'); $slot = 5; $again = &slot($all, 'x'); $again++; say('slot', $all);
$list = [1, 2]; foreach (doubled($list) as &$v) $v *= 2; unset($v); $none = []; foreach (doubled($none) as $v) say('never'); say('doubled', $list);

say('suits', Suit::pick('H')->color(), Suit::pick(null)->color(), Suit::pick('?')->name);
$points = [new Point(1), new Point(1, new Point(2)), new Point(1, new Point(2, new Point(3), [new Point(7)]))];
foreach ($points as $point) say('point', $point->far(), $point->asks());
say('sized', sized(5), sized('big'), sized(1)); try { sized('q'); } catch (InvalidArgumentException $e) { say('refused', $e->getMessage()); }
say('matched', matched(1), matched(2), matched(5), matched(7));
$box = Box::make(); say('box', $box->other(), $box->other(), $box->magic(1), $box->get('a'), $box->get('a'), $box->name(), new Pile()->name(), new Pile()->area(), new Heap()->name(), Box::$made, Box::SIDES);
say('comparing', comparing()(1)(2), comparing()(2)(1), comparing()(1)(1));
say('built', built(null)->twice(), built(1)->twice());

$t = new Temperature(3); $t->unit = 'x'; say('temperature', $t->f, $t->unit, $t->virtual, $t->add('a')->add('b')->log);
$t = new Temperature(9); say('temperature', $t->f, $t->unit); $t->f = 32; say('temperature', $t->f, $t->virtual, new Temperature()->virtual);
say('named', new Named2(3)->name, new Named2(5)->name);
$check = new ReflectionProperty(Temperature::class, 'f')->getAttributes(Check::class)[0]->newInstance()->c; say('check', $check(2), $check(0), $check(-2));
say('formats', (\Zoo\FORMATS[0])(5), (\Zoo\FORMATS[0])(10));
say('piped', piped(' Hello '), piped(' ')); say('first', first([1, 2, 3]), first([1, 4]));
say('blocks', new Zoo\Two\K()->m(0), new Zoo\Two\K()->m(3), new Zoo\Two\K()->m(5), outermost(0));

function page(?string $title, ?array $rows, int $left) { include __DIR__ . '/../src/page.php'; }
page(null, null, 0); page('T', null, 2); page('T', [], 0); page(null, ['a', 0], 0); page('T', null, -5);
foreach ([[], ['0'], ['a'], ['a', 'b']] as $words) { exec(implode(' ', array_map('escapeshellarg', [PHP_BINARY, __DIR__ . '/../src/tool.php', ...$words])), $said, $code); say('tool', $said, $code); }

$all = [1, 2]; $first = &tried($all); $first = 3; say('limits', $all, limited([1], $points[0]), limited([1], null));
exit(0);
`,
};

const run = (command, args) => spawnSync(command, args, { cwd: root, encoding: 'utf8', env: { ...process.env, NO_COLOR: '1', CI: '1' } });

try {
  for (const [file, text] of Object.entries(files)) {
    mkdirSync(dirname(resolve(root, file)), { recursive: true });
    writeFileSync(resolve(root, file), text);
  }
  run('git', ['init', '-q']);
  const command = [php, '-d', 'zend.assertions=1', '-d', 'error_reporting=-1', '-d', 'display_errors=1', 'tests/zoo.php'];
  const plain = run(command[0], command.slice(1));
  assert.equal(plain.status, 0, `${plain.stdout}${plain.stderr}`);
  assert.doesNotMatch(plain.stdout, /^(?:PHP )?(?:Fatal error|Warning|Notice|Deprecated)/mu, plain.stdout);
  const measured = run(binary, ['--', ...command]);
  assert.equal(measured.status, 0, `${measured.stdout}${measured.stderr}`);
  assert.equal(measured.stdout.slice(0, measured.stdout.indexOf('[coverage]')).trimEnd(), plain.stdout.trimEnd());
  const listed = JSON.parse(run(binary, ['runs', 'latest', 'files', '--json', '--limit', '100']).stdout).data.files;
  const byFile = Object.fromEntries(listed.map((entry) => [entry.file, entry]));
  const report = listed.map((entry) => `${entry.file}: lines ${entry.covered.lines}/${entry.totals.lines} branches ${entry.covered.branches}/${entry.totals.branches} MC/DC ${entry.covered.mcdcConditions}/${entry.totals.mcdcConditions} limits ${entry.measurementLimitations}`).join('\n');
  if (process.env.ZOO_REPORT) console.log(report);
  // Each construct was driven both ways, so nothing is left uncovered.
  for (const file of Object.keys(files).filter((file) => file.startsWith('src/'))) {
    const entry = byFile[file];
    assert.ok(entry, `${file} was not measured\n${report}`);
    if (file === 'src/limits.php') {
      assert.equal(entry.measurementLimitations, 3, `${file}: limitations\n${report}`);
      continue;
    }
    const gaps = () => run(binary, ['runs', 'latest', 'file', file]).stdout;
    for (const metric of ['lines', 'branches', 'mcdcConditions']) {
      assert.equal(entry.covered[metric], entry.totals[metric], `${file}: ${metric}\n${report}\n${gaps()}`);
    }
    assert.ok(entry.totals.lines > 0, `${file} has no lines\n${report}`);
    assert.equal(entry.measurementLimitations, 0, `${file}: limitations\n${report}`);
  }
  console.log('[php-syntax-zoo] every construct the PHP instrumenter rewrites does what it did, and reads as its tests drove it');
} finally {
  if (process.env.KEEP) console.log(root);
  else rmSync(temporary, { recursive: true, force: true });
}
