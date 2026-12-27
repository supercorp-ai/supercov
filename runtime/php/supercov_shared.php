<?php

// What both of Supercov's runtimes have, the one that measures coverage and
// the one that runs mutants: how they come to be told of PHPUnit's tests, and
// what the code they are written into asks of either.

declare(strict_types=1);

trait PHPUnit_SupercovShared
{
    /**
     * The class to load once another is asked for. PHPUnit tells of its tests
     * by the first, and version 12.5 loads that along with all its others
     * before it begins, with nobody asked for it: only for the application.
     */
    private static $telling = [
        'PHPUnit\Event\Facade' => 'PHPUnit\Event\Facade',
        'PHPUnit\TextUI\Application' => 'PHPUnit\Event\Facade',
        'PHPUnit\Framework\TestResult' => 'PHPUnit\Framework\TestResult',
    ];

    /** @var bool Whether PHPUnit is to be told of, once its classes are loaded. */
    private static $watching = false;

    /** @var bool Whether one of them is being looked for. */
    private static $finding = false;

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

    /** Leaves a variable to the processes this one starts. */
    private static function pass(string $variable, string $value): void
    {
        putenv("{$variable}={$value}");
        // Symfony's Process takes the environment from these too, and leaves
        // out what `$_SERVER` does not have.
        $_SERVER[$variable] = $value;
        if ($_ENV !== []) {
            $_ENV[$variable] = $value;
        }
    }

    /** Waits for PHPUnit, if it is not there yet. */
    private static function lookOut(): void
    {
        if (class_exists('PHPUnit\Event\Facade', false)) {
            self::subscribe();
        } else {
            self::$watching = true;
            self::watch();
        }
    }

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
        if (self::$finding || !isset(self::$telling[$asked])) {
            return;
        }
        $class = self::$telling[$asked];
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

    /** Has PHPUnit 10.1 or later tell of its tests. */
    private static function hear(): void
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
            '$0\PHPUnit_Supercov::listen($this, $this->listeners, $suite);',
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
    private static function hearFrom($result, array $listeners): void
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
