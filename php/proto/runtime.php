<?php
// Loaded before the program in every process of a measured run, so isolated
// tests are measured too.
declare(strict_types=1);

final class SupercovProbe
{
    /** @var array<int, 1> The numbers written since the last boundary. */
    public static array $h = [];
}

final class SupercovRecorder
{
    private const NO_TEST = 0xFFFFFFFF;

    /** @var resource */
    private static $file;
    private static string $buffer = '';
    private static int $test = self::NO_TEST;
    /** @var array<int, int> */
    private static array $times = [];
    private static int $started = 0;

    public static function open(string $directory): void
    {
        self::$file = fopen($directory . '/' . getmypid() . '-' . bin2hex(random_bytes(4)) . '.bin', 'wb');
        $test = getenv('SUPERCOV_TEST');
        if ($test !== false) {
            self::$test = (int) $test;
        }
        register_shutdown_function(self::close(...));
    }

    /** Credits what was reached so far, and starts the next test. */
    public static function begin(int $test): void
    {
        self::settle();
        self::$test = $test;
        // An isolated test runs in a process of its own, which inherits this.
        putenv("SUPERCOV_TEST={$test}");
        self::$started = hrtime(true);
    }

    public static function finish(): void
    {
        self::$times[self::$test] = hrtime(true) - self::$started;
        self::settle();
        self::$test = self::NO_TEST;
        putenv('SUPERCOV_TEST');
    }

    public static function times(): array
    {
        return self::$times;
    }

    private static function settle(): void
    {
        if (\SupercovProbe::$h === []) {
            return;
        }
        $keys = array_keys(\SupercovProbe::$h);
        \SupercovProbe::$h = [];
        self::$buffer .= pack('V*', self::$test, count($keys), ...$keys);
        if (strlen(self::$buffer) > 1 << 18) {
            fwrite(self::$file, self::$buffer);
            self::$buffer = '';
        }
    }

    public static function close(): void
    {
        self::settle();
        fwrite(self::$file, self::$buffer);
        self::$buffer = '';
    }
}

spl_autoload_register(static function (string $class): void {
    if ($class === 'SupercovExtension') {
        require __DIR__ . (interface_exists('PHPUnit\Runner\Extension\Extension') ? '/extension10.php' : '/extension9.php');
    }
});

if (($directory = getenv('SUPERCOV_EVIDENCE')) !== false) {
    SupercovRecorder::open($directory);
}
unset($directory);
