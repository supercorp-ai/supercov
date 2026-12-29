<?php

// The part of Supercov that runs inside PHP while mutants are tested. In the
// copies of the project they are tested in, it has the place of
// `supercov_runtime.php`.
//
// The project's own command is started with the address of the driver
// (`crates/supercov-engine/src/php_strong`) in its environment. Where that
// command has PHPUnit begin its tests, this takes over: it says which tests
// the suite holds, and then does what the driver asks, one job after another:
// some of the tests, in an order, with one mutant on or none. Each job is a
// fork of the process with the suite loaded, or, where that will not do, the
// process started again.
//
// A project's own PHP runs this file, so it stays valid back to PHP 7.2.

declare(strict_types=1);

require_once __DIR__ . '/supercov_shared.php';

final class PHPUnit_Supercov
{
    use PHPUnit_SupercovShared;

    /** @var int The number of the mutant that is on. */
    public static $m = 0;

    /** @var int How many turns of loops the test has left. */
    public static $n = PHP_INT_MAX;

    private const DRIVER = 'SUPERCOV_PHP_DRIVER';
    private const MUTANT = 'SUPERCOV_PHP_MUTANT';
    private const TURNS = 'SUPERCOV_PHP_TURNS';
    private const JOB = 'SUPERCOV_PHP_JOB';

    /** @var string What tells this process's files from others'. */
    private static $name = '';

    /** @var string[] The command line, before PHPUnit changes it. */
    private static $arguments = [];

    /** @var string */
    private static $directory = '';

    /** @var string The driver's address and what to say to it. */
    private static $driver = '';

    /** @var string Where the job is, in a process started for one. */
    private static $cold = '';

    /** @var PHPUnit_SupercovRunner|null What runs tests, once PHPUnit is there. */
    private static $runner;

    /** @var resource The connection to the driver. */
    private static $connection;

    /** @var array<int, array> The lists of tests that jobs name by a number, the turns each takes and the seconds each may. */
    private static $lists = [];

    /** @var int How many turns of loops it takes to build the suite, with what makes data sets. */
    private static $loading = 0;

    /** @var int How many seconds more a job may take that has to build it. */
    private static $building = 0;

    /** @var array|null The job this process does. */
    private static $job;

    /** @var int The process that does it: a fork of the test's own is another. */
    private static $process = 0;

    /** @var resource Where the job says how far it is. */
    private static $log;

    /** @var int The number of the test that runs, or ran last. */
    private static $test = -1;

    /** @var float When it began, and when the one before it ended. */
    private static $began = 0.0;

    /** @var float */
    private static $since = 0.0;

    public static function boot(): void
    {
        self::$name = getmypid() . '-' . bin2hex(random_bytes(6));
        self::$arguments = $_SERVER['argv'] ?? [];
        self::$directory = (string) getcwd();
        self::$m = (int) getenv(self::MUTANT);
        self::$n = (int) getenv(self::TURNS) ?: PHP_INT_MAX;
        self::$cold = (string) getenv(self::JOB);
        self::$driver = (string) getenv(self::DRIVER);
        if (self::$driver !== '' && !function_exists('__phpunit_run_isolated_test')) {
            $alone = self::alone(self::$arguments);
            if ($alone !== null) {
                self::become($alone);
            }
            self::lookOut();
        }
    }

    /**
     * The command line that runs in one process the tests that this one,
     * ParaTest's or Pest's with `--parallel`, would share out over several.
     *
     * @return string[]|null
     */
    private static function alone(array $arguments): ?array
    {
        $script = (string) array_shift($arguments);
        $program = basename($script);
        $valued = ['--processes', '--max-processes', '--max-batch-size', '--passthru-php', '--passthru', '--runner', '--tmp-dir', '--shard-test-distribution', '--shard-test-distribution-seed', '-m'];
        $others = ['--functional', '--no-test-tokens', '--verbose', '-v', '-f'];
        if (strncmp($program, 'paratest', 8) === 0) {
            $beside = dirname($script) . '/phpunit';
            $script = is_file($beside) ? $beside : dirname((string) realpath($script), 4) . '/phpunit/phpunit/phpunit';
            $valued[] = '-p';
            $valued[] = '--shard';
        } elseif ($program === 'pest' && array_intersect(['--parallel', '-p'], $arguments) !== []) {
            array_push($others, '--parallel', '-p');
        } else {
            return null;
        }
        $kept = [$script];
        while ($arguments !== []) {
            $argument = array_shift($arguments);
            $name = explode('=', $argument)[0];
            if (in_array($argument, $valued, true)) {
                array_shift($arguments);
            } elseif (!in_array($name, $valued, true) && !in_array($argument, $others, true) && !preg_match('/^-[pm]\\d+$/', $argument)) {
                $kept[] = $argument;
            }
        }
        return $kept;
    }

    /** Has that command line run in the place of this one. */
    private static function become(array $arguments): void
    {
        $command = self::command($arguments);
        if (self::forks()) {
            pcntl_exec($command[0], array_slice($command, 1));
        }
        exit(proc_close(self::open($command, STDIN)));
    }

    /**
     * Starts a command that writes where this process does.
     *
     * @param resource|string[] $input
     * @return resource|false
     */
    private static function open(array $command, $input)
    {
        if (PHP_VERSION_ID < 70400) {
            $command = 'exec ' . implode(' ', array_map('escapeshellarg', $command));
        }
        return proc_open($command, [$input, STDOUT, STDERR], $pipes, self::$directory, getenv());
    }

    /** What a loop calls that has no turns left. */
    public static function hang(): void
    {
        if (getmypid() === self::$process) {
            self::finished('timeout', 'a loop did not end');
        }
        // A process a test started: what the test makes of its end is not
        // what is wrong with the mutant.
        touch(self::hung(self::$m));
        self::vanish();
    }

    private static function hung(int $mutant): string
    {
        return __DIR__ . "/hung-{$mutant}";
    }

    // PHPUnit.

    private static function subscribe(): void
    {
        self::hear();
        require_once __DIR__ . '/supercov_strong_phpunit.php';
        PHPUnit_SupercovEvents::watch();
    }

    /**
     * @param PHPUnit\Framework\TestResult $result
     * @param PHPUnit\Framework\TestSuite $suite
     */
    public static function listen($result, array $listeners, $suite): void
    {
        if (self::$runner === null && self::$driver !== '') {
            require_once __DIR__ . '/supercov_strong_phpunit9.php';
            self::takeOver(new PHPUnit_SupercovResults($suite, $result));
        }
    }

    /** What the listeners to PHPUnit say of each test. */
    public static function begin(string $name, string $file, string $kind = 't', array $groups = []): void
    {
        $job = self::$job;
        if ($job['until'] !== null && self::$test === $job['until']) {
            self::finished('passed');
        }
        self::$test = self::$runner->suite->numbered($name, $file);
        fwrite(self::$log, 'B' . self::$test . "\n");
        self::$began = microtime(true);
        self::$n = $job['mutant'] === 0 ? PHP_INT_MAX : self::turns(self::$test);
        if ($job['mutant'] !== 0) {
            self::ring($job['most'][self::$test] ?? PHP_INT_MAX);
        }
    }

    /** Has this process end in so many seconds, or when the job's are over. */
    private static function ring(int $seconds): void
    {
        if (isset(self::$job['ends'])) {
            self::alarm(max(1, min($seconds, self::$job['ends'] - time())));
        }
    }

    /**
     * Has the system end this process in so many seconds. On an Apple Silicon Mac PHP's own time limit has a handler for that
     * signal, which would exit instead, as any program that fails does. One that the project set is left there.
     */
    private static function alarm(int $seconds): void
    {
        if (pcntl_signal_get_handler(SIGALRM) === SIG_DFL) {
            pcntl_signal(SIGALRM, SIG_DFL);
        }
        pcntl_alarm($seconds);
    }

    public static function ended(string $status): void
    {
        if ($status !== 'failed') {
            return;
        }
        if (!self::$job['baseline']) {
            self::finished('failed');
        }
        fwrite(self::$log, 'F' . self::$test . "\n");
    }

    public static function finish(float $seconds): void
    {
        // What comes between two tests is no test's.
        self::ring(PHP_INT_MAX);
        if (self::$job['baseline']) {
            $turns = PHP_INT_MAX - self::$n;
            $now = microtime(true);
            $time = (int) round(($now - self::$began) * 1e6);
            $before = (int) round((self::$began - self::$since) * 1e6);
            self::$since = $now;
            fwrite(self::$log, "E{$time} {$turns} {$before}\n");
        } elseif (self::$job['strict'] && self::$runner->isStrict() && self::$runner->fails()) {
            self::finished('failed');
        }
    }

    public static function enterClass(string $class, string $file): void
    {
    }

    public static function leaveClass(): void
    {
    }

    private static function turns(int $test): int
    {
        return self::$job['limit'] + 20 * (self::$job['turns'][$test] ?? 0);
    }

    // The driver.

    /** Does what the driver asks, in the place of the tests. */
    public static function takeOver(PHPUnit_SupercovRunner $runner): void
    {
        self::$runner = $runner;
        // PHPUnit that a test starts is the test's own.
        foreach ([self::DRIVER, self::JOB] as $variable) {
            putenv($variable);
            unset($_SERVER[$variable], $_ENV[$variable]);
        }
        if (self::$cold !== '') {
            self::doTheJob(self::present(json_decode((string) file_get_contents(self::$cold), true)));
        }
        self::$loading = PHP_INT_MAX - self::$n;
        // The driver waits for a job a minute longer than it may take.
        self::$building = min(50, (int) (3 * (microtime(true) - $_SERVER['REQUEST_TIME_FLOAT'])));
        [$port, $token] = explode(':', self::$driver);
        $connection = stream_socket_client("tcp://127.0.0.1:{$port}", $_, $_, 60);
        if ($connection === false) {
            exit(1);
        }
        // As long as can be: PHP counts it in milliseconds, in 32 bits.
        stream_set_timeout($connection, 2000000);
        self::$connection = $connection;
        self::say([
            'token' => $token,
            'root' => (string) realpath(dirname(__DIR__, 2)),
            'tests' => $runner->suite->tests,
            'forks' => self::forks(),
        ]);
        while (is_string($line = fgets($connection))) {
            $asked = json_decode($line, true);
            if (isset($asked['list'])) {
                self::$lists[$asked['list']] = $asked;
            } elseif (isset($asked['load'])) {
                self::say(['loaded' => self::loaded($asked['load'], $asked['files'])]);
            } elseif (isset($asked['job'])) {
                self::say(self::done($asked));
            } else {
                break;
            }
        }
        // The command goes on to what comes after its tests.
        foreach (['/bin/true', '/usr/bin/true'] as $program) {
            if (self::forks() && is_executable($program)) {
                pcntl_exec($program);
            }
        }
        exit(0);
    }

    private static function say(array $message): void
    {
        $flags = JSON_INVALID_UTF8_SUBSTITUTE | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES;
        $line = json_encode($message, $flags) . "\n";
        while ($line !== '') {
            $written = fwrite(self::$connection, $line);
            if (!$written) {
                exit(1);
            }
            $line = substr($line, $written);
        }
    }

    private static function forks(): bool
    {
        return function_exists('pcntl_fork') && function_exists('pcntl_exec') && function_exists('posix_kill');
    }

    /**
     * Loads classes, so that each fork has them, and says which of `$files`
     * are loaded by now.
     *
     * @return string[]
     */
    private static function loaded(array $classes, array $files): array
    {
        foreach ($classes as $class) {
            class_exists($class);
        }
        gc_collect_cycles();
        $root = dirname(__DIR__, 2) . '/';
        $loaded = array_flip(array_map('realpath', get_included_files()));
        return array_values(array_filter($files, static function (string $file) use ($root, $loaded): bool {
            return isset($loaded[realpath($root . $file)]);
        }));
    }

    /** Has a process do a job, and says how it went. */
    private static function done(array $job): array
    {
        $list = self::$lists[$job['tests']];
        $job['tests'] = $list['tests'];
        foreach (['turns', 'most'] as $needs) {
            $job[$needs] = $list['tests'] === [] ? [] : array_combine($list['tests'], $list[$needs]);
        }
        $job['loading'] = self::$loading;
        $job['seconds'] += $job['cold'] || !self::forks() ? self::$building : 0;
        $job['log'] = __DIR__ . '/' . self::$name . '.log';
        file_put_contents($job['log'], '');
        self::forget($job['files']);
        $began = microtime(true);
        $ended = self::forks() ? self::forked($job) : self::started($job);
        $result = self::read($job['log']);
        self::forget($job['files']);
        if (!isset($result['outcome'])) {
            $result['outcome'] = $ended === 'time' ? 'timeout' : 'died';
            $result['why'] = $ended === 'time' ? 'it took too long' : $ended;
        }
        if (is_file(self::hung($job['mutant']))) {
            unlink(self::hung($job['mutant']));
            $result['outcome'] = 'timeout';
            $result['why'] = 'a loop did not end';
        }
        return $result + ['ms' => (int) round((microtime(true) - $began) * 1000)];
    }

    /** Has the next process read files again that were changed. */
    private static function forget(array $files): void
    {
        foreach ($files as $file) {
            clearstatcache();
            if (function_exists('opcache_invalidate')) {
                @opcache_invalidate(dirname(__DIR__, 2) . '/' . $file, true);
            }
        }
    }

    private static function forked(array $job): string
    {
        $job['ends'] = time() + $job['seconds'];
        $process = pcntl_fork();
        if ($process === 0) {
            posix_setpgid(0, 0);
            self::alarm($job['seconds']);
            if ($job['cold']) {
                self::startAgain($job);
            }
            self::doTheJob($job);
        }
        @posix_setpgid($process, $process);
        // What stops this process stops that one, which is in no group of its.
        pcntl_async_signals(true);
        pcntl_signal(SIGTERM, static function () use ($process): void {
            posix_kill(-$process, SIGKILL);
            self::vanish();
        });
        do {
            $ended = pcntl_waitpid($process, $status);
        } while ($ended === -1 && pcntl_get_last_error() === PCNTL_EINTR);
        // What its tests started ends with it.
        @posix_kill(-$process, SIGKILL);
        if (pcntl_wifsignaled($status)) {
            $signal = pcntl_wtermsig($status);
            return $signal === SIGALRM ? 'time' : "it was ended by signal {$signal}";
        }
        return 'it ended with exit code ' . pcntl_wexitstatus($status);
    }

    /** Starts the command again in this process's place, for a job. */
    private static function startAgain(array $job): void
    {
        chdir(self::$directory);
        self::write($job);
        $command = self::command(self::$arguments);
        pcntl_exec(array_shift($command), $command);
        self::vanish();
    }

    /** The same where PHP cannot fork: beside this one. */
    private static function started(array $job): string
    {
        self::write($job);
        $null = ['file', DIRECTORY_SEPARATOR === '\\' ? 'NUL' : '/dev/null', 'r'];
        $process = self::open(self::command(self::$arguments), $null);
        self::write(null);
        if ($process === false) {
            return 'it did not start';
        }
        $until = microtime(true) + $job['seconds'];
        $wait = 500;
        while (($status = proc_get_status($process))['running']) {
            if (microtime(true) > $until) {
                proc_terminate($process, 9);
                proc_close($process);
                return 'time';
            }
            usleep($wait);
            $wait = min(10000, $wait * 2);
        }
        proc_close($process);
        return "it ended with exit code {$status['exitcode']}";
    }

    /** Leaves a job to the process that is started next. */
    private static function write(?array $job): void
    {
        $file = __DIR__ . '/' . self::$name . '.job';
        if ($job === null) {
            putenv(self::JOB);
            putenv(self::DRIVER);
            putenv(self::MUTANT);
            putenv(self::TURNS);
            return;
        }
        // A suite built with a mutant on can have other tests.
        $job['all'] = $file . 's';
        if (!is_file($job['all'])) {
            file_put_contents($job['all'], serialize(self::$runner->suite->keys));
        }
        file_put_contents($file, json_encode($job));
        putenv(self::JOB . '=' . $file);
        putenv(self::DRIVER . '=' . self::$driver);
        self::turnOn($job);
    }

    /** @return string[] */
    private static function command(array $arguments): array
    {
        $command = [PHP_BINARY];
        // What `php -d` was given is not among the arguments.
        foreach (ini_get_all(null, false) as $name => $_) {
            $value = get_cfg_var($name);
            if (is_string($value)) {
                array_push($command, '-d', "{$name}={$value}");
            }
        }
        return array_merge($command, $arguments);
    }

    /** What a job's own log says of it. */
    private static function read(string $file): array
    {
        $result = ['ran' => [], 'failed' => [], 'times' => []];
        foreach (explode("\n", (string) file_get_contents($file)) as $line) {
            $said = substr($line, 1);
            switch ($line[0] ?? '') {
                case 'B':
                    $result['ran'][] = (int) $said;
                    break;
                case 'F':
                    $result['failed'][] = (int) $said;
                    break;
                case 'E':
                    $result['times'][count($result['ran']) - 1] = array_map('intval', explode(' ', $said));
                    break;
                case 'R':
                    $result += (array) json_decode($said, true);
            }
        }
        $result['times'] = array_map(static function (int $at) use ($result): array {
            return $result['times'][$at] ?? [0, 0, 0];
        }, array_keys($result['ran']));
        return $result;
    }

    // A process that does a job.

    private static function turnOn(array $job): void
    {
        self::pass(self::MUTANT, (string) $job['mutant']);
        // It may start a process that builds the suite with the mutant on.
        $most = max($job['loading'], $job['turns'] === [] ? 0 : max($job['turns']));
        self::pass(self::TURNS, $job['mutant'] === 0 ? '0' : (string) ($job['limit'] + 20 * $most));
    }

    /** Runs a job's tests, and ends. */
    private static function doTheJob(array $job): void
    {
        self::$job = $job;
        self::$process = getmypid();
        self::$log = fopen($job['log'], 'ab');
        self::$m = $job['mutant'];
        self::turnOn($job);
        ini_set('memory_limit', (string) $job['memory']);
        $known = count(get_declared_classes());
        self::$since = microtime(true);
        self::$runner->run($job['tests']);
        $fails = self::$runner->fails();
        if ($job['baseline']) {
            self::finished('passed', '', ['strict' => !$fails, 'classes' => self::learnt($known)]);
        }
        self::finished($fails && $job['strict'] ? 'failed' : 'passed');
    }

    /** Says how it went and ends, without what is due at a process's end. */
    private static function finished(string $outcome, string $why = '', array $more = []): void
    {
        $more += ['outcome' => $outcome, 'why' => $why, 'memory' => memory_get_peak_usage()];
        fwrite(self::$log, 'R' . json_encode($more, JSON_INVALID_UTF8_SUBSTITUTE) . "\n");
        self::vanish();
    }

    private static function vanish(): void
    {
        if (function_exists('posix_kill')) {
            posix_kill(getmypid(), SIGKILL);
        } elseif (DIRECTORY_SEPARATOR === '\\') {
            // Without the functions registered for its end.
            proc_close(proc_open(['taskkill', '/F', '/PID', (string) getmypid()], [], $_));
        }
        exit(255);
    }

    /**
     * The classes loaded from files since then, and whether each is a
     * dependency's.
     *
     * @return array<string, bool>
     */
    private static function learnt(int $known): array
    {
        $classes = [];
        foreach (array_slice(get_declared_classes(), $known) as $class) {
            $file = (string) (new ReflectionClass($class))->getFileName();
            if ($file !== '' && strpos($class, '@') === false && strpos($file, "eval()'d") === false) {
                $classes[$class] = strpos(strtr($file, '\\', '/'), '/vendor/') !== false;
            }
        }
        return $classes;
    }

    /**
     * A job in a suite built with its mutant on, whose data sets can be
     * others: those that are gone are left out, and new ones of the same
     * test are added.
     */
    private static function present(array $job): array
    {
        $method = static function (string $key): string {
            return (string) preg_replace('/(#| with data set ).*/s', '', $key);
        };
        $all = unserialize((string) file_get_contents($job['all']));
        $suite = self::$runner->suite;
        $known = array_flip($all);
        $methods = $tests = $turns = $most = [];
        foreach ($job['tests'] as $test) {
            $methods[$method($all[$test])] = true;
            $now = $suite->numbers[$all[$test]] ?? null;
            if ($now !== null) {
                $tests[] = $now;
                $turns[$now] = $job['turns'][$test] ?? 0;
                $most[$now] = $job['most'][$test] ?? PHP_INT_MAX;
            }
        }
        foreach ($suite->keys as $now => $key) {
            if (!isset($known[$key]) && (isset($methods[$method($key)]) || strncmp($key, 'PHPUnit\\', 8) === 0)) {
                $tests[] = $now;
            }
        }
        $suite->calls($all);
        return ['tests' => $tests, 'turns' => $turns, 'most' => $most] + $job;
    }
}

/** A suite of PHPUnit's, and how to have it run some of its tests. */
interface PHPUnit_SupercovRunner
{
    /** @param int[] $tests in the order to run them */
    public function run(array $tests): void;

    /** Whether PHPUnit's exit code would say that what ran so far failed. */
    public function fails(): bool;

    /** Whether a test can have passed and that be so. */
    public function isStrict(): bool;
}

require_once __DIR__ . '/supercov_suite.php';

PHPUnit_Supercov::boot();
