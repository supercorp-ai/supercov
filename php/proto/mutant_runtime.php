<?php
// Loaded before PHPUnit in the mutation run, and in every process an isolated
// test starts. Each worker is a PHPUnit process that loads the suite in a copy
// of the project of its own, as tests can write to fixed files; every mutant it
// takes from the common list runs in a fork of it, against only the tests that
// reach it.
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
    /** What this process is: '' for the first one, else warm, cold, isolated, baseline or control. */
    private static string $role = '';
    private static ?array $mutant = null;
    private static int $started = 0;
    /** @var array<int, int> */
    private static array $turns = [];
    /** @var array<int, int> */
    private static array $times = [];
    private static int $watched = 0;
    /** The test that runs, or ran last. */
    private static string $current = '';
    /** Stands for the tests started so far and their order. */
    private static string $trail = '';
    /** @var list<string> a trail for each of them */
    private static array $trails = [];
    /** Where a control run ends: after this test. */
    private static string $until = '';
    private static bool $arrived = false;
    private static int $control = 0;
    private static string $slot = '0';
    /** The worker's own copy of the project, and the one the coverage run saw. */
    private static string $here = '';
    private static string $root = '';
    /** @var resource */
    private static $counter;
    /** @var array<string, int> how many of the plan's sets each test class is in */
    private static array $width = [];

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
    public static function test(int $number, string $name): void
    {
        if (self::$arrived) {
            self::control(null);
        }
        $name = str_replace(self::$here, self::$root, $name);
        self::$current = $name;
        self::$trail = hash('xxh3', self::$trail . "\0" . $name);
        if (self::$role === 'baseline' || self::$role === 'control') {
            self::$trails[] = self::$trail;
            SupercovProbe::$n = PHP_INT_MAX;
            self::$watched = hrtime(true);
        } elseif (self::$role !== '') {
            SupercovProbe::$n = self::TURNS + self::FACTOR * (self::$turns[$number] ?? 0);
            putenv('SUPERCOV_TURNS=' . SupercovProbe::$n);
        }
    }

    /** At its end. */
    public static function tested(int $number, string $name): void
    {
        self::$arrived = self::$role === 'control' && str_replace(self::$here, self::$root, $name) === self::$until;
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
        self::$slot = getenv('SUPERCOV_SLOT');
        // A data set can be named after a file.
        self::$here = getcwd() . '/';
        self::$root = getenv('SUPERCOV_ROOT') . '/';
        $names = str_replace(self::$here, self::$root, $names);
        self::$records = fopen(self::$out . '/records.jsonl', 'ab');
        try {
            $plan = json_decode(file_get_contents(self::$out . '/plan.json'), true, flags: JSON_THROW_ON_ERROR);
            if ($names !== $plan['names'] && self::$role !== 'cold') {
                throw new RuntimeException('not the suite the coverage run saw: ' . count($names) . ' tests, not ' . count($plan['names']));
            }
            if (self::$role === 'cold') {
                $state = unserialize(file_get_contents(self::$out . '/state-' . self::$slot . '.bin'));
                self::$turns = $state['turns'];
                $mutant = $plan['mutants'][array_search(SupercovProbe::$m, array_column($plan['mutants'], 'n'), true)];
                self::$mutant = $mutant;
                self::$started = hrtime(true);
                $tests = self::present(self::selection($plan, $state, $mutant['reach'], getenv('SUPERCOV_PLAIN') !== false), $plan['names'], $names);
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
        $slots = (int) getenv('SUPERCOV_THREADS');
        $clock = ['suite' => (hrtime(true) - SUPERCOV_STARTED) / 1e6];
        $started = hrtime(true);
        $source = [];
        foreach ($plan['mutants'] as $mutant) {
            foreach ($plan['files'][$mutant['file']] as $class) {
                $source[$class] = true;
            }
        }

        // 1. The tests that reach a mutant, unmutated, a share in each worker.
        $needed = array_keys(array_flip(array_merge(...array_map(
            static fn (int $reach): array => $plan['reach'][$reach], array_unique(array_column($plan['mutants'], 'reach')),
        ))));
        sort($needed);
        // A class that takes long by itself is shared out too, unless its tests need one another.
        $most = max(50_000_000, array_sum(array_intersect_key($plan['times'], array_flip($needed))) / (4 * $slots));
        $round = 0;
        shares:
        ++$round;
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
        if (pcntl_fork() === 0) {
            self::$role = 'baseline';
            $known = count(get_declared_classes());
            $failed = $execute($share[(int) self::$slot]);
            self::write("share-{$round}-" . self::$slot, [
                'times' => self::$times, 'turns' => self::$turns, 'failed' => $failed, 'classes' => self::learnt($known),
                'trails' => self::$trails, 'memory' => memory_get_peak_usage(),
            ]);
            self::leave();
        }
        pcntl_wait($status);
        if (!is_file(self::$out . "/share-{$round}-" . self::$slot . '.bin')) {
            self::write("share-{$round}-" . self::$slot, ['times' => [], 'turns' => [], 'failed' => [true, 'it crashed'], 'classes' => [], 'trails' => [], 'memory' => 0]);
        }
        $state = ['times' => [], 'turns' => [], 'groups' => $groups, 'whole' => []];
        $passed = [];
        $later = [];
        $memory = 0;
        foreach (array_keys($share) as $slot) {
            $part = self::read("share-{$round}-{$slot}");
            $state['times'] += $part['times'];
            $state['turns'] += $part['turns'];
            $memory = max($memory, $part['memory']);
            if ($part['failed'][0] && $most !== INF) {
                $most = INF;
                goto shares;
            }
            if ($part['failed'][0]) {
                throw new RuntimeException("part {$slot} fails without a mutant: " . $part['failed'][1]);
            }
            $passed += array_fill_keys($part['trails'], true);
            $later += self::learn($part['classes'], $source, false);
        }
        self::$turns = $state['turns'];
        self::save($state);
        $clock['baseline'] = (hrtime(true) - $started) / 1e6;

        // 2. The mutants, in one list all workers take from: files of their own
        // while the classes are not loaded yet, then every switch, then what
        // needs a process of its own.
        // The one with the most to run first, so that none is left alone at the end.
        $length = array_map(static fn (array $tests): int => array_sum(array_intersect_key($state['times'], array_flip($tests))), $plan['reach']);
        usort($plan['mutants'], static fn (array $a, array $b): int => [$length[$b['reach']], $a['n']] <=> [$length[$a['reach']], $b['n']]);
        $warm = $switch = $cold = [];
        foreach ($plan['mutants'] as $mutant) {
            if (getenv('SUPERCOV_NO_FORK') !== false) {
                // As it has to be where PHP cannot fork: Windows, and Docker's own PHP images.
                $cold[] = $mutant + ['cold' => true];
            } elseif ($mutant['kind'] === 'switch') {
                $switch[] = $mutant;
            } elseif (array_filter($plan['files'][$mutant['file']], self::isLoaded(...)) === []) {
                $warm[] = $mutant;
            } else {
                $cold[] = $mutant + ['cold' => true];
            }
        }
        $list = [...$warm, ...$switch, ...$cold];
        $clock['warm'] = $clock['switch'] = $clock['cold'] = 0;
        self::$counter = fopen(self::$out . '/next', 'c+');
        // What this worker has to run once more.
        $mine = new SplQueue();
        $orders = $limits = [];
        // A kill counts where the same tests, in the same order, pass without the mutant.
        $controls = new SplQueue();
        $waiting = $failing = $answers = [];
        $numbers = array_flip($plan['names']);
        $clock['controls'] = $clock['overturned'] = $clock['reordered'] = 0;
        $again = static function (array $mutant, string $test) use (&$state, &$orders, &$limits, &$clock, $numbers, $mine): void {
            $reach = $mutant['reach'];
            if (count($state['whole'][$reach] ?? []) + (int) isset($state['whole'][$reach]) === $mutant['round']) {
                // First the whole classes in the suite's order, then without each test that fails even so.
                isset($state['whole'][$reach]) ? $state['whole'][$reach][$numbers[$test] ?? -1 - $mutant['round']] = true : $state['whole'][$reach] = [];
                unset($orders[$reach], $limits[$reach], $orders["{$reach} plain"], $limits["{$reach} plain"]);
                self::save($state);
            }
            unset(self::$results[$mutant['n']]);
            ++$clock['overturned'];
            $mine[] = $mutant;
        };
        $preloaded = false;
        $running = [];
        $reader = fopen(self::$out . '/records.jsonl', 'rb');
        $unread = '';
        $limit = (string) max(256 << 20, 2 * $memory);
        while (true) {
            while ($running === []) {
                if (!$controls->isEmpty()) {
                    $control = $controls->dequeue();
                    $pid = pcntl_fork();
                    if ($pid === 0) {
                        posix_setpgid(0, 0);
                        self::$role = 'control';
                        self::$control = $control['id'];
                        self::$until = $control['until'];
                        self::settle();
                        self::$started = hrtime(true);
                        pcntl_alarm($control['seconds']);
                        self::control($execute($control['tests']));
                    }
                    $running[$pid] = [$control, hrtime(true)];
                    continue;
                }
                $mutant = $mine->isEmpty() ? $list[self::next()] ?? null : $mine->dequeue();
                if ($mutant === null) {
                    break;
                }
                if (!isset($mutant['cold']) && $mutant['kind'] === 'switch' && !$preloaded) {
                    foreach (array_keys($source) as $class) {
                        class_exists($class);
                    }
                    self::learn($later, $source, true);
                    gc_collect_cycles();
                    $preloaded = true;
                } elseif (!isset($mutant['cold']) && $mutant['kind'] !== 'switch' && array_filter($plan['files'][$mutant['file']], self::isLoaded(...)) !== []) {
                    // Something loaded since then brought them in.
                    $mutant['cold'] = true;
                }
                ++$clock[isset($mutant['cold']) ? 'cold' : ($mutant['kind'] === 'switch' ? 'switch' : 'warm')];
                $mutant['round'] = count($state['whole'][$mutant['reach']] ?? []) + (int) isset($state['whole'][$mutant['reach']]);
                $key = $mutant['reach'] . (isset($mutant['plain']) ? ' plain' : '');
                $tests = $orders[$key] ??= self::selection($plan, $state, $mutant['reach'], isset($mutant['plain']));
                if ($tests === [] || $mutant['round'] > 20) {
                    self::$results[$mutant['n']] = ['n' => $mutant['n'], 'v' => 'error', 't' => 'its tests fail without it', 'ms' => 0, 'how' => 'warm', 'classes' => []];
                    continue;
                }
                $seconds = $limits[$key] ??= self::SECONDS + (int) ceil(3e-9 * array_sum(array_intersect_key($state['times'], array_flip($tests))));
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
            // Every worker's children add a line each before they end.
            $unread .= stream_get_contents($reader);
            while (($end = strpos($unread, "\n")) !== false) {
                $read = json_decode(substr($unread, 0, $end), true, flags: JSON_THROW_ON_ERROR);
                $unread = substr($unread, $end + 1);
                if (isset($read['control'])) {
                    if ($read['slot'] === self::$slot) {
                        $answers[$read['control']] = $read;
                    } elseif ($read['fails'] === null) {
                        $passed += array_fill_keys($read['trails'], true);
                    }
                    continue;
                }
                $later += self::learn($read['classes'], $source, $preloaded);
                if ($read['slot'] === self::$slot) {
                    self::$results[$read['n']] = $read;
                }
            }
            if (isset($mutant['id'])) {
                $answer = $answers[$mutant['id']] ?? null;
                if ($answer === null) {
                    // It crashed or took too long.
                    posix_kill(-$pid, SIGKILL);
                    $answer = ['fails' => $mutant['until'], 'trails' => []];
                }
                $clock['control'] = ($clock['control'] ?? 0) + (hrtime(true) - $since) / 1e6;
                if ($answer['fails'] === null) {
                    $passed += array_fill_keys([...$answer['trails'], $mutant['trail']], true);
                } else {
                    $failing[$mutant['trail']] = $answer['fails'];
                    foreach ($waiting[$mutant['trail']] as $one) {
                        $again($one, $answer['fails']);
                    }
                }
                unset($waiting[$mutant['trail']]);
                continue;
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
            $key = $mutant['reach'] . (isset($mutant['plain']) ? ' plain' : '');
            $killer = $record['v'] === 'killed' ? $numbers[$record['test']] ?? null : null;
            if ($killer !== null && !isset($mutant['plain'])) {
                $before = array_slice($orders[$key], 0, (int) array_search($killer, $orders[$key], true));
                if ($before !== [] && max($before) > $killer) {
                    // Only what happens in the suite's own order counts: a class that ran before may have left something behind.
                    unset(self::$results[$mutant['n']]);
                    $mine[] = $mutant + ['plain' => true];
                    ++$clock['reordered'];
                    continue;
                }
            }
            if ($killer !== null && !isset($passed[$record['trail']])) {
                if (isset($failing[$record['trail']])) {
                    $again($mutant, $failing[$record['trail']]);
                    continue;
                }
                if (!isset($waiting[$record['trail']])) {
                    $controls[] = [
                        'id' => ++$clock['controls'], 'trail' => $record['trail'], 'tests' => $orders[$key],
                        'until' => str_starts_with($record['t'], $record['test']) ? $record['test'] : '', 'seconds' => $limits[$key],
                    ];
                }
                $waiting[$record['trail']][] = $mutant;
            }
            if ($record['v'] === 'escaped' && $record['how'] === 'warm' && $mutant['built']) {
                // The suite was built without the mutant, which it also runs.
                unset(self::$results[$mutant['n']]);
                $mine[] = $mutant + ['cold' => true];
                $clock['again'] = ($clock['again'] ?? 0) + 1;
            }
        }
        $clock['mutants'] = (hrtime(true) - $started) / 1e6 - $clock['baseline'];
        file_put_contents(self::$out . '/results-' . self::$slot . '.json', json_encode(['clock' => $clock, 'results' => array_values(self::$results)], JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE));
    }

    /** For this worker's processes that start later. */
    private static function save(array $state): void
    {
        self::write('state-' . self::$slot, $state);
    }

    private static function write(string $name, array $data): void
    {
        file_put_contents(self::$out . "/{$name}.new", serialize($data));
        rename(self::$out . "/{$name}.new", self::$out . "/{$name}.bin");
    }

    /** What a worker writes, once it is there. */
    private static function read(string $name): array
    {
        while (!is_file(self::$out . "/{$name}.bin")) {
            if (is_file(self::$out . '/crash.txt')) {
                throw new RuntimeException('another worker crashed');
            }
            usleep(500);
            clearstatcache();
        }
        return unserialize(file_get_contents(self::$out . "/{$name}.bin"));
    }

    /** The place of the next mutant in the list. */
    private static function next(): int
    {
        flock(self::$counter, LOCK_EX);
        rewind(self::$counter);
        $next = (int) stream_get_contents(self::$counter);
        rewind(self::$counter);
        fwrite(self::$counter, (string) ($next + 1));
        fflush(self::$counter);
        flock(self::$counter, LOCK_UN);
        return $next;
    }

    /** @var array<int, array> */
    private static array $results = [];

    private static function child(array $mutant, array $classes, array $tests, Closure $execute, string $limit, int $seconds): never
    {
        posix_setpgid(0, 0);
        self::$role = 'warm';
        self::$mutant = $mutant;
        self::$started = hrtime(true);
        self::settle();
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
            isset($mutant['plain']) && putenv('SUPERCOV_PLAIN=1');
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

    /** @param ?array{bool, string} $outcome null once the test it is about has passed */
    private static function control(?array $outcome): never
    {
        fwrite(self::$records, json_encode([
            'control' => self::$control, 'slot' => self::$slot, 'fails' => $outcome !== null && $outcome[0] ? self::$current : null, 'trails' => count(self::$trails) > 2000 ? [] : self::$trails,
        ], JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE) . "\n");
        self::leave();
    }

    private static function record(string $verdict, string $test, array $classes): never
    {
        fwrite(self::$records, json_encode([
            'n' => SupercovProbe::$m, 'v' => $verdict, 't' => str_replace(self::$here, self::$root, $test), 'ms' => (hrtime(true) - self::$started) / 1e6,
            'test' => self::$current, 'trail' => self::$trail, 'slot' => self::$slot,
            'how' => self::$role, 'classes' => $classes,
        ], JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE) . "\n");
        self::leave();
    }

    /** Collecting cycles writes to every object it visits, each of which the fork then has to copy. */
    private static function settle(): void
    {
        getenv('SUPERCOV_GC') === 'off' && gc_disable();
    }

    /** Ends a fork without running what is due at the end of the process it was copied from. */
    private static function leave(): never
    {
        posix_kill(getmypid(), SIGKILL);
        exit(1);
    }

    /**
     * The tests a mutant runs, in this order: those that reach it, class by
     * class, the quickest class first. A class keeps the suite's order, as its
     * tests leave things behind for one another. Where one of them needs a test
     * that is not among them, whole classes in the suite's order.
     */
    private static function selection(array $plan, array $state, int $reach, bool $plain): array
    {
        $tests = $plan['reach'][$reach];
        if (isset($state['whole'][$reach])) {
            $classes = array_intersect_key($state['groups'], array_flip($tests));
            return array_keys(array_diff_key(array_intersect($state['groups'], $classes), $state['whole'][$reach]));
        }
        sort($tests);
        if ($plain) {
            return $tests;
        }
        $spent = $width = [];
        foreach ($tests as $test) {
            $group = $state['groups'][$test];
            $spent[$group] = ($spent[$group] ?? 0) + ($state['times'][$test] ?? 0);
        }
        // Rough steps, so that two runs put the same tests in the same order.
        $step = array_map(static fn (int $time): int => $time < 20_000_000 ? 0 : 1 + (int) log($time / 20_000_000, 4), $spent);
        if (getenv('SUPERCOV_ORDER') === 'narrow') {
            foreach (array_keys($step) as $group) {
                $width[$group] = self::width($plan, $state)[$group];
            }
        }
        usort($tests, static fn (int $a, int $b): int => [$step[$state['groups'][$a]], $width[$state['groups'][$a]] ?? 0, $a] <=> [$step[$state['groups'][$b]], $width[$state['groups'][$b]] ?? 0, $b]);
        return $tests;
    }

    /** How many of the plan's sets each class has a test in. */
    private static function width(array $plan, array $state): array
    {
        if (self::$width === []) {
            foreach ($plan['reach'] as $tests) {
                foreach (array_intersect_key($state['groups'], array_flip($tests)) as $group) {
                    $in[$group] = true;
                }
                foreach (array_keys($in ?? []) as $group) {
                    self::$width[$group] = (self::$width[$group] ?? 0) + 1;
                }
                $in = [];
            }
        }
        return self::$width;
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
