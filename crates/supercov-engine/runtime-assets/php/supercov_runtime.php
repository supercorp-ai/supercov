<?php

// The part of Supercov that runs inside PHP: what the probes of a measured
// file write to, and whose work it is that they write.
//
// A project's own PHP runs this file, so it stays valid back to PHP 7.2.

declare(strict_types=1);

/**
 * Its name begins as PHPUnit's own classes do: PHPUnit can put every class's
 * static properties back after each test (`backupStaticProperties`), and
 * leaves out only its own.
 */
final class PHPUnit_Supercov
{
    /**
     * The numbers written since the last boundary. A function that writes
     * several holds a reference to this, so it is emptied and never replaced.
     *
     * @var array<int, 1>
     */
    public static $h = [];

    /** @var array<int, 1> The same of the numbers a decision adds up. */
    public static $w = [];

    /**
     * The class to load once another is asked for. PHPUnit tells of its tests
     * by the first, and version 12.5 loads that along with all its others
     * before it begins, with nobody asked for it: only for the application.
     */
    private const TELLING = [
        'PHPUnit\Event\Facade' => 'PHPUnit\Event\Facade',
        'PHPUnit\TextUI\Application' => 'PHPUnit\Event\Facade',
        'PHPUnit\Framework\TestResult' => 'PHPUnit\Framework\TestResult',
    ];

    /** The owner of work that no test and no test class does. */
    private const NOBODY = 0xFFFFFFFF;

    /** @var string What this process's evidence is called. */
    private static $name = '';

    /** @var int The process that is: a fork is another one. */
    private static $process = 0;

    /** @var resource|false|null Its file, once something is written. */
    private static $file;

    /** @var string Whose work this process does, as another's evidence and a number in it. */
    private static $credit = '';

    /** @var int The number of the test, or of the test class, being run. */
    private static $owner = self::NOBODY;

    /** @var int The number of the test class, whose work runs between its tests. */
    private static $class = self::NOBODY;

    /** @var int How many tests and test classes have a number. */
    private static $count = 0;

    /** @var string How the test ended, as far as is known. */
    private static $status = '';

    /** @var bool Whether PHPUnit is to be told of, once its classes are loaded. */
    private static $watching = false;

    /** @var bool Whether one of them is being looked for. */
    private static $finding = false;

    // What a probe calls where writing a number is not all there is to it.
    // Each returns the value it was given.

    /** The left side of `??`, which is used where it is not null. */
    public static function c($value, int $used)
    {
        if ($value !== null) {
            self::$h[$used] = 1;
        }
        return $value;
    }

    /** The left side of `?:`, which is used where it is true. */
    public static function t($value, int $used)
    {
        if ($value) {
            self::$h[$used] = 1;
        }
        return $value;
    }

    /** What `??=` comes to: `$skipped` says that it assigned nothing. */
    public static function k($value, int $skipped, int $number)
    {
        if ($skipped) {
            self::$h[$number] = 1;
        }
        return $value;
    }

    /** What `?->` asks about. */
    public static function n($value, int $some, int $null)
    {
        self::$h[$value === null ? $null : $some] = 1;
        return $value;
    }

    /** The first `?->` of several: where it finds null, the others are not asked. */
    public static function f($value, int $some, int $null, &$skipped)
    {
        $skipped = $value === null;
        self::$h[$skipped ? $null : $some] = 1;
        return $value;
    }

    /** One that follows. */
    public static function m($value, int $some, int $null, &$skipped)
    {
        return $skipped ? $value : self::f($value, $some, $null, $skipped);
    }

    /** What a `return` in a `try` returns, which completes it. */
    public static function r($value, int $completed)
    {
        self::$h[$completed] = 1;
        return $value;
    }

    /** What `get_defined_vars()` finds, without the variables of probes. */
    public static function v(array $variables): array
    {
        foreach ($variables as $name => $_) {
            if (strncmp((string) $name, '__s', 3) === 0) {
                unset($variables[$name]);
            }
        }
        return $variables;
    }

    /** Where a measured file's text is as its author wrote it, for a test that reads it. */
    public static function authored(string $path): string
    {
        $root = realpath(dirname(__DIR__, 2)) . DIRECTORY_SEPARATOR;
        $file = (string) realpath($path);
        $kept = __DIR__ . '/authored/' . substr($file, strlen($root));
        return strncmp($file, $root, strlen($root)) === 0 && is_file($kept) ? $kept : $path;
    }

    // Whose work it is.

    public static function boot(): void
    {
        self::$process = getmypid();
        self::$name = self::unique();
        register_shutdown_function([self::class, 'end']);
        // A process that a test starts inherits whose work it does, and the
        // number the next test will have: PHPUnit 10 tells of a test it runs
        // in a process of its own only when that is over.
        $inherited = explode(':', (string) getenv('SUPERCOV_PHP_TEST'));
        $isolated = function_exists('__phpunit_run_isolated_test');
        $whose = count($inherited) === 3 ? $inherited[$isolated ? 2 : 1] : '';
        if ($whose !== '') {
            self::$credit = "{$inherited[0]}:{$whose}";
            self::pass(self::$credit . ":{$whose}");
        }
        // The file says from here on that there was a process, whose last
        // word in it is that it ended: one that is killed never gets to that.
        self::open();
        if ($isolated || $whose !== '') {
            // Tests that such a process runs are that test's own work.
            return;
        }
        self::announce();
        if (class_exists('PHPUnit\Event\Facade', false)) {
            self::subscribe();
        } else {
            self::$watching = true;
            self::watch();
        }
    }

    /** What runs from here on is a test class's: before its tests, between them and after. */
    public static function enterClass(string $class, string $file): void
    {
        self::write();
        self::$class = self::$owner = self::number('c', $class, $file);
        self::announce();
    }

    public static function leaveClass(): void
    {
        self::write();
        self::$class = self::$owner = self::NOBODY;
        self::announce();
    }

    /** `$kind` is `t` for a test, and `p` for one that Pest made. */
    public static function begin(string $name, string $file, string $kind = 't', array $groups = []): void
    {
        self::write();
        self::$owner = self::number($kind, $name, $file);
        if ($groups !== []) {
            self::write(self::frame('G', pack('V', self::$owner) . implode("\n", $groups)));
        }
        self::$status = 'passed';
        self::announce();
    }

    /** How the test ended, unless something worse was said of it already. */
    public static function ended(string $status): void
    {
        if (self::$status !== 'failed') {
            self::$status = $status;
        }
    }

    public static function finish(float $seconds): void
    {
        $record = pack('VV', self::$owner, (int) round($seconds * 1000)) . self::$status;
        self::write(self::frame('E', $record));
        self::$owner = self::$class;
        self::announce();
    }

    private static function number(string $kind, string $name, string $file): int
    {
        $number = self::$count++;
        self::write(self::frame('T', pack('VV', $number, strlen($name)) . $name . $kind . $file));
        return $number;
    }

    private static function announce(): void
    {
        $current = self::$owner === self::NOBODY ? '' : self::$owner;
        $next = self::$owner === self::$class ? self::$count : $current;
        self::pass(self::$name . ":{$current}:{$next}");
    }

    /** Leaves `$whose` to the processes this one starts. */
    private static function pass(string $whose): void
    {
        putenv("SUPERCOV_PHP_TEST={$whose}");
        // Symfony's Process takes the environment from these too, and leaves
        // out what `$_SERVER` does not have.
        $_SERVER['SUPERCOV_PHP_TEST'] = $whose;
        if ($_ENV !== []) {
            $_ENV['SUPERCOV_PHP_TEST'] = $whose;
        }
    }

    private static function unique(): string
    {
        return self::$process . '-' . bin2hex(random_bytes(6));
    }

    private static function frame(string $kind, string $content): string
    {
        return $kind . pack('V', strlen($content)) . $content;
    }

    /** Writes what was reached since the last time, and then `$record`. */
    private static function write(string $record = ''): void
    {
        $process = getmypid();
        if ($process !== self::$process) {
            // A fork: it goes on with its parent's work, in a file of its own.
            if (self::$owner !== self::NOBODY) {
                self::$credit = self::$name . ':' . self::$owner;
            }
            self::$process = $process;
            self::$name = self::unique();
            self::$file = null;
            self::$owner = self::$class = self::NOBODY;
            self::$count = 0;
        }
        if (self::$w) {
            $record = self::frame('W', pack('VP*', self::$owner, ...array_keys(self::$w))) . $record;
            self::$w = [];
        }
        if (self::$h) {
            $record = self::frame('H', pack('V*', self::$owner, ...array_keys(self::$h))) . $record;
            self::$h = [];
        }
        if ($record === '') {
            return;
        }
        if (self::$file === null) {
            self::open();
        }
        if (self::$file) {
            fwrite(self::$file, $record);
        }
    }

    private static function open(): void
    {
        self::$file = @fopen(__DIR__ . '/evidence/' . self::$name . '.bin', 'wb');
        if (self::$file) {
            $process = self::$credit . "\n" . realpath(dirname(__DIR__, 2));
            fwrite(self::$file, self::frame('P', $process));
        }
    }

    public static function end(): void
    {
        // A program that ran out of memory has none to write this with.
        ini_set('memory_limit', '-1');
        self::write();
        // And for the last time when the functions the program registered have
        // run, and the destructors of what it still had after them: PHP
        // closes an output buffer after both.
        register_shutdown_function(static function (): void {
            ob_start(static function (string $printed): string {
                self::leave();
                return $printed;
            });
        });
    }

    /** What a process says last, before it ends or becomes another program. */
    public static function leave(): void
    {
        self::write(self::frame('Z', ''));
    }

    // PHPUnit, which Pest and ParaTest run tests with.

    /** Is asked for PHPUnit's classes before any autoloader there is by now. */
    public static function watch(): void
    {
        if (self::$watching) {
            spl_autoload_unregister([self::class, 'find']);
            spl_autoload_register([self::class, 'find'], true, true);
        }
    }

    /** Loads the class PHPUnit tells of its tests by, and asks it to. */
    public static function find(string $asked): void
    {
        if (self::$finding || !isset(self::TELLING[$asked])) {
            return;
        }
        $class = self::TELLING[$asked];
        // PHP asks nobody twice for a class it is looking for.
        self::$finding = true;
        if ($class !== 'PHPUnit\Event\Facade') {
            foreach (spl_autoload_functions() as $load) {
                if (is_array($load) && method_exists($load[0], 'findFile')) {
                    self::ask($load[0]->findFile($class));
                }
            }
        }
        if (self::load($class)) {
            self::$watching = false;
            spl_autoload_unregister([self::class, 'find']);
            if ($class === 'PHPUnit\Event\Facade') {
                self::subscribe();
            }
        }
        // PHP may pass over the autoloader after one that is gone by now.
        if ($asked !== $class) {
            self::load($asked);
        }
        self::$finding = false;
    }

    /** Whether one of the autoloaders has a class. */
    private static function load(string $class): bool
    {
        foreach (spl_autoload_functions() as $load) {
            $load($class);
            if (class_exists($class, false)) {
                return true;
            }
        }
        return false;
    }

    private static function subscribe(): void
    {
        try {
            require_once __DIR__ . '/supercov_phpunit.php';
        } catch (Throwable $_) {
            // The tests are running already, or this is PHPUnit 10.0, which
            // is told in another way. What they reach is no test's then.
        }
    }

    /**
     * PHPUnit 9 and before have no events, and take a listener from nobody
     * but their configuration. The copy's own `TestResult`, in `$file`, is
     * made to ask for one.
     *
     * @param string|false $file
     */
    private static function ask($file): void
    {
        $root = realpath(dirname(__DIR__, 2)) . DIRECTORY_SEPARATOR;
        $file = $file === false ? '' : (string) realpath($file);
        if (strncmp($file, $root, strlen($root)) !== 0) {
            return;
        }
        $source = file_get_contents($file);
        $asking = preg_replace(
            '/function startTestSuite\(TestSuite \$suite\)(: void)?\s*\{/',
            '$0\PHPUnit_Supercov::listen($this, $this->listeners);',
            $source,
            1
        );
        if ($asking !== $source && strpos($source, 'PHPUnit_Supercov') === false) {
            // Written beside it and then put in its place: the file may be
            // the project's own by another name.
            $beside = $file . '.' . self::$name;
            file_put_contents($beside, $asking);
            rename($beside, $file);
        }
    }

    /** @param PHPUnit\Framework\TestResult $result */
    public static function listen($result, array $listeners): void
    {
        require_once __DIR__ . '/supercov_phpunit9.php';
        foreach ($listeners as $listener) {
            if ($listener instanceof PHPUnit_SupercovListener) {
                return;
            }
        }
        $result->addListener(new PHPUnit_SupercovListener());
    }
}

PHPUnit_Supercov::boot();
