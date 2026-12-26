<?php
// Loaded before PHPUnit in the mutation run, and in every process an isolated
// test starts. One PHPUnit process loads the suite; every mutant then runs in a
// fork of it, against only the tests that reach it.
declare(strict_types=1);

final class SupercovProbe
{
    /** The mutant that is switched on. */
    public static int $m = 0;
    /** The turns of loops left before the mutant counts as endless. */
    public static int $n = PHP_INT_MAX;

    public static function hang(): never
    {
        SupercovMutants::hang();
    }
}

final class SupercovMutants
{
    /** A mutant may take three times its tests' own time and this, as in Supercov's other drivers. */
    private const SECONDS = 10;
    /** A loop may turn this much more often than it does unmutated. */
    private const TURNS = 1_000_000;
    private const FACTOR = 20;

    private static string $out;
    /** @var resource */
    private static $records;
    /** What this process is: '' for the first one, else warm, cold, isolated or baseline. */
    private static string $role = '';
    private static ?array $mutant = null;
    private static int $started = 0;
    /** @var array<int, int> */
    private static array $turns = [];
    /** @var array<int, int> */
    private static array $times = [];
    private static int $watched = 0;

    /** In a process that is started with a mutant already on. */
    public static function prepare(): void
    {
        $number = getenv('SUPERCOV_ACTIVE_MUTANT');
        if ($number === false) {
            return;
        }
        self::$role = getenv('SUPERCOV_COLD') === false ? 'isolated' : 'cold';
        putenv('SUPERCOV_COLD');
        SupercovProbe::$m = (int) $number;
        SupercovProbe::$n = (int) getenv('SUPERCOV_TURNS');
        $variant = getenv('SUPERCOV_VARIANT');
        if ($variant !== false) {
            // Composer puts its loader first, so it has to be there already.
            require getcwd() . '/vendor/autoload.php';
            $names = explode('|', $variant);
            self::override(array_shift($names), $names);
        }
    }

    public static function isCold(): bool
    {
        return self::$role === 'cold';
    }

    /** Loads a mutant's own file where the classes in it are first asked for. */
    private static function override(string $file, array $classes): void
    {
        spl_autoload_register(static function (string $class) use ($file, $classes): void {
            if (in_array($class, $classes, true)) {
                require_once $file;
            }
        }, true, true);
    }

    /** At the start of a test. */
    public static function test(int $number): void
    {
        if (self::$role === 'baseline') {
            SupercovProbe::$n = PHP_INT_MAX;
            self::$watched = hrtime(true);
        } elseif (self::$role !== '') {
            SupercovProbe::$n = self::TURNS + self::FACTOR * (self::$turns[$number] ?? 0);
            putenv('SUPERCOV_TURNS=' . SupercovProbe::$n);
        }
    }

    /** At its end. */
    public static function tested(int $number): void
    {
        if (self::$role === 'baseline') {
            self::$times[$number] = hrtime(true) - self::$watched;
            self::$turns[$number] = PHP_INT_MAX - SupercovProbe::$n;
        }
    }

    /**
     * Judges every mutant of the plan and ends the process.
     *
     * @param list<string> $names the suite's tests in order
     * @param list<string> $groups the test class each belongs to
     * @param Closure(list<int>): array{bool, string} $execute runs tests and says whether one failed, and which
     */
    public static function drive(array $names, array $groups, Closure $execute): never
    {
        self::$out = getenv('SUPERCOV_OUT');
        self::$records = fopen(self::$out . '/records.jsonl', 'ab');
        try {
            $plan = json_decode(file_get_contents(self::$out . '/plan.json'), true, flags: JSON_THROW_ON_ERROR);
            if ($names !== $plan['names'] && self::$role !== 'cold') {
                throw new RuntimeException('not the suite the coverage run saw: ' . count($names) . ' tests, not ' . count($plan['names']));
            }
            if (self::$role === 'cold') {
                $state = unserialize(file_get_contents(self::$out . '/baseline.bin'));
                self::$turns = $state['turns'];
                $mutant = $plan['mutants'][array_search(SupercovProbe::$m, array_column($plan['mutants'], 'n'), true)];
                self::$mutant = $mutant;
                self::$started = hrtime(true);
                $tests = self::present(self::order($plan['reach'][$mutant['reach']], $state['times']), $plan['names'], $names);
                self::judge($tests === [] ? [true, 'no test is left'] : $execute($tests));
            }
            self::master($plan, $groups, $execute);
        } catch (Throwable $error) {
            file_put_contents(self::$out . '/crash.txt', self::$role . ' ' . SupercovProbe::$m . "\n" . $error . "\n", FILE_APPEND);
            self::leave();
        }
        pcntl_exec('/bin/true');
        exit(1);
    }

    /**
     * The same tests in a suite built with the mutant on, whose data sets can be
     * others: those that are gone are left out, new ones of the same test added.
     */
    private static function present(array $wanted, array $planned, array $names): array
    {
        $method = static fn (string $name): string => preg_replace('/(#| with data set ).*/s', '', $name);
        $numbers = array_flip($names);
        $methods = $tests = $turns = [];
        foreach ($wanted as $test) {
            $methods[$method($planned[$test])] = true;
            if (isset($numbers[$planned[$test]])) {
                $tests[] = $numbers[$planned[$test]];
                $turns[$numbers[$planned[$test]]] = self::$turns[$test] ?? 0;
            }
        }
        $known = array_flip($planned);
        foreach ($names as $number => $name) {
            if (!isset($known[$name]) && (isset($methods[$method($name)]) || str_starts_with($name, 'PHPUnit\\'))) {
                $tests[] = $number;
            }
        }
        self::$turns = $turns;
        return $tests;
    }

    private static function master(array $plan, array $groups, Closure $execute): void
    {
        $slots = (int) (getenv('SUPERCOV_THREADS') ?: 4);
        $clock = ['suite' => (hrtime(true) - SUPERCOV_STARTED) / 1e6];
        $started = hrtime(true);
        $source = [];
        foreach ($plan['mutants'] as $mutant) {
            foreach ($plan['files'][$mutant['file']] as $class) {
                $source[$class] = true;
            }
        }

        // 1. The tests that reach a mutant, unmutated, a share in each process.
        $needed = array_keys(array_flip(array_merge(...array_map(
            static fn (int $reach): array => $plan['reach'][$reach], array_unique(array_column($plan['mutants'], 'reach')),
        ))));
        sort($needed);
        // A class that takes long by itself is shared out too.
        $most = max(50_000_000, array_sum(array_intersect_key($plan['times'], array_flip($needed))) / (4 * $slots));
        $size = $parts = $spent = [];
        foreach ($needed as $test) {
            $part = $groups[$test] . '#' . (int) (($spent[$groups[$test]] ?? 0) / $most);
            $time = $plan['times'][$test] ?? 0;
            $spent[$groups[$test]] = ($spent[$groups[$test]] ?? 0) + $time;
            $size[$part] = ($size[$part] ?? 0) + $time;
            $parts[$part][] = $test;
        }
        arsort($size);
        $load = array_fill(0, $slots, 0);
        $share = array_fill(0, $slots, []);
        foreach ($size as $group => $time) {
            $least = array_search(min($load), $load, true);
            $load[$least] += $time;
            array_push($share[$least], ...$parts[$group]);
        }
        foreach ($share as $slot => $tests) {
            if (pcntl_fork() === 0) {
                self::$role = 'baseline';
                $known = count(get_declared_classes());
                $failed = $execute($tests);
                file_put_contents(self::$out . "/baseline-{$slot}.bin", serialize([
                    'times' => self::$times, 'turns' => self::$turns, 'failed' => $failed, 'classes' => self::learnt($known),
                    'memory' => memory_get_peak_usage(),
                ]));
                self::leave();
            }
        }
        while (pcntl_wait($status) > 0) {
        }
        $state = ['times' => [], 'turns' => []];
        $later = [];
        $memory = 0;
        foreach (array_keys($share) as $slot) {
            $part = unserialize(file_get_contents(self::$out . "/baseline-{$slot}.bin"));
            $state['times'] += $part['times'];
            $state['turns'] += $part['turns'];
            $memory = max($memory, $part['memory']);
            if ($part['failed'][0]) {
                throw new RuntimeException("part {$slot} fails without a mutant: " . $part['failed'][1]);
            }
            $later += self::learn($part['classes'], $source, false);
        }
        self::$turns = $state['turns'];
        file_put_contents(self::$out . '/baseline.bin', serialize($state));
        $clock['baseline'] = (hrtime(true) - $started) / 1e6;

        // 2. The mutants: files of their own while the classes are not loaded
        // yet, then every switch, then what needs a process of its own.
        $warm = new SplQueue();
        $switch = new SplQueue();
        $cold = new SplQueue();
        // The one with the most to run first, so that none is left alone at the end.
        $length = array_map(static fn (array $tests): int => array_sum(array_intersect_key($state['times'], array_flip($tests))), $plan['reach']);
        usort($plan['mutants'], static fn (array $a, array $b): int => [$length[$b['reach']], $a['n']] <=> [$length[$a['reach']], $b['n']]);
        foreach ($plan['mutants'] as $mutant) {
            if (getenv('SUPERCOV_NO_FORK') !== false) {
                // As it has to be where PHP cannot fork: Windows, and Docker's own PHP images.
                $cold[] = $mutant;
                continue;
            }
            if ($mutant['kind'] === 'switch') {
                $switch[] = $mutant;
                continue;
            }
            $loaded = array_filter($plan['files'][$mutant['file']], self::isLoaded(...));
            $loaded === [] ? $warm[] = $mutant : $cold[] = $mutant;
        }
        $clock['warm'] = count($warm);
        $clock['switch'] = count($switch);
        $clock['cold'] = count($cold);
        $orders = $limits = [];
        $preloaded = false;
        $running = [];
        $reader = fopen(self::$out . '/records.jsonl', 'rb');
        $unread = '';
        $limit = (string) max(256 << 20, 2 * $memory);
        while (true) {
            while (count($running) < $slots) {
                if (!$warm->isEmpty()) {
                    $mutant = $warm->dequeue();
                    if (array_filter($plan['files'][$mutant['file']], self::isLoaded(...)) !== []) {
                        // Something loaded since then brought them in.
                        $cold[] = $mutant;
                        continue;
                    }
                } elseif (!$preloaded) {
                    foreach (array_keys($source) as $class) {
                        class_exists($class);
                    }
                    self::learn($later, $source, true);
                    gc_collect_cycles();
                    $preloaded = true;
                    continue;
                } elseif (!$switch->isEmpty()) {
                    $mutant = $switch->dequeue();
                } elseif (!$cold->isEmpty()) {
                    $mutant = $cold->dequeue() + ['cold' => true];
                } else {
                    break;
                }
                $tests = $orders[$mutant['reach']] ??= self::order($plan['reach'][$mutant['reach']], $state['times']);
                $seconds = $limits[$mutant['reach']] ??= self::SECONDS + (int) ceil(3e-9 * array_sum(array_intersect_key($state['times'], array_flip($tests))));
                if (isset($mutant['cold'])) {
                    $seconds += (int) ceil(3e-3 * $clock['suite']);
                }
                $pid = pcntl_fork();
                if ($pid === 0) {
                    self::child($mutant, $plan['files'][$mutant['file']], $tests, $execute, $limit, $seconds);
                }
                $running[$pid] = [$mutant, hrtime(true)];
            }
            if ($running === []) {
                break;
            }
            $pid = pcntl_wait($status);
            [$mutant, $since] = $running[$pid];
            unset($running[$pid]);
            $record = null;
            // Every child adds one line before it ends, so what is new is all from children.
            $unread .= stream_get_contents($reader);
            while (($end = strpos($unread, "\n")) !== false) {
                $read = json_decode(substr($unread, 0, $end), true, flags: JSON_THROW_ON_ERROR);
                $unread = substr($unread, $end + 1);
                $later += self::learn($read['classes'], $source, $preloaded);
                self::$results[$read['n']] = $read;
            }
            $record = self::$results[$mutant['n']] ?? null;
            if ($record === null) {
                posix_kill(-$pid, SIGKILL);
                $record = [
                    'n' => $mutant['n'], 'v' => pcntl_wifsignaled($status) && pcntl_wtermsig($status) === SIGALRM ? 'timeout' : 'error',
                    't' => pcntl_wifsignaled($status) ? 'signal ' . pcntl_wtermsig($status) : 'exit ' . pcntl_wexitstatus($status),
                    'ms' => (hrtime(true) - $since) / 1e6, 'how' => isset($mutant['cold']) ? 'cold' : 'warm', 'classes' => [],
                ];
                self::$results[$mutant['n']] = $record;
            }
            if ($record['v'] === 'escaped' && $record['how'] === 'warm' && $mutant['built']) {
                // The suite was built without the mutant, which it also runs.
                unset(self::$results[$mutant['n']]);
                $cold[] = $mutant;
                $clock['again'] = ($clock['again'] ?? 0) + 1;
            }
        }
        $clock['mutants'] = (hrtime(true) - $started) / 1e6 - $clock['baseline'];
        file_put_contents(self::$out . '/results.json', json_encode(['clock' => $clock, 'results' => array_values(self::$results)], JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE));
    }

    /** @var array<int, array> */
    private static array $results = [];

    private static function child(array $mutant, array $classes, array $tests, Closure $execute, string $limit, int $seconds): never
    {
        posix_setpgid(0, 0);
        self::$role = 'warm';
        self::$mutant = $mutant;
        self::$started = hrtime(true);
        SupercovProbe::$m = $mutant['n'];
        putenv("SUPERCOV_ACTIVE_MUTANT={$mutant['n']}");
        putenv('SUPERCOV_TURNS=' . self::TURNS);
        $file = getcwd() . '/' . dirname($mutant['file']) . "/.mutant-{$mutant['n']}.php";
        if ($mutant['kind'] === 'file') {
            putenv('SUPERCOV_VARIANT=' . implode('|', [$file, ...$classes]));
        }
        pcntl_alarm($seconds);
        if (isset($mutant['cold'])) {
            putenv('SUPERCOV_COLD=1');
            pcntl_exec(PHP_BINARY, $_SERVER['argv']);
            exit(254);
        }
        ini_set('memory_limit', $limit);
        if ($mutant['kind'] === 'file') {
            self::override($file, $classes);
        }
        $known = count(get_declared_classes());
        self::judge($execute($tests), $known);
    }

    /** @param array{bool, string} $outcome */
    private static function judge(array $outcome, ?int $known = null): never
    {
        self::record($outcome[0] ? 'killed' : 'escaped', $outcome[1], $known === null ? [] : self::learnt($known));
    }

    public static function hang(): never
    {
        if (self::$role === 'isolated') {
            fwrite(STDERR, 'an endless loop');
            exit(255);
        }
        self::record('timeout', 'turns', []);
    }

    private static function record(string $verdict, string $test, array $classes): never
    {
        fwrite(self::$records, json_encode([
            'n' => SupercovProbe::$m, 'v' => $verdict, 't' => $test, 'ms' => (hrtime(true) - self::$started) / 1e6,
            'how' => self::$role, 'classes' => $classes,
        ], JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE) . "\n");
        self::leave();
    }

    /** Ends a fork without running what is due at the end of the process it was copied from. */
    private static function leave(): never
    {
        posix_kill(getmypid(), SIGKILL);
        exit(1);
    }

    /** The quickest tests first. */
    private static function order(array $tests, array $times): array
    {
        usort($tests, static fn (int $a, int $b): int => [$times[$a] ?? 0, $a] <=> [$times[$b] ?? 0, $b]);
        return $tests;
    }

    private static function isLoaded(string $class): bool
    {
        return class_exists($class, false) || interface_exists($class, false) || trait_exists($class, false) || enum_exists($class, false);
    }

    /**
     * The classes loaded from files since then, which the next fork can start
     * with, and whether each is a dependency's.
     *
     * @return array<string, bool>
     */
    private static function learnt(int $known): array
    {
        $classes = [];
        foreach (array_slice(get_declared_classes(), $known) as $class) {
            $file = (new ReflectionClass($class))->getFileName();
            if ($file !== false && !str_contains($class, '@') && !str_contains($file, "eval()'d")) {
                $classes[$class] = str_contains($file, '/vendor/');
            }
        }
        return $classes;
    }

    /**
     * Loads them here, but for the project's own while mutants have files to
     * replace: a test's class must not bring in the original it extends.
     *
     * @return array<string, bool> those left for later
     */
    private static function learn(array $classes, array $source, bool $all): array
    {
        $left = [];
        foreach ($classes as $class => $dependency) {
            if (isset($source[$class])) {
                continue;
            }
            $all || $dependency ? class_exists($class) : $left[$class] = false;
        }
        return $left;
    }
}

spl_autoload_register(static function (string $class): void {
    if ($class === 'SupercovMutantExtension') {
        require __DIR__ . (interface_exists('PHPUnit\Runner\Extension\Extension') ? '/mutants10.php' : '/mutants9.php');
    }
});
define('SUPERCOV_STARTED', hrtime(true));
SupercovMutants::prepare();
