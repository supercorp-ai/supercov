<?php
// What Xdebug says about the same run, taken from the extension itself: the
// report PHPUnit writes is filtered by @covers and by its own static analysis.
//
//   SUPERCOV_XDEBUG=lines     the lines each test executed
//   SUPERCOV_XDEBUG=branches  every branch of the whole run
declare(strict_types=1);

final class SupercovRecorder
{
    /** @var resource */
    private static $file;
    private static string $source;
    private static bool $branches;
    private static int $test = -1;

    public static function open(string $directory): void
    {
        self::$source = getenv('SUPERCOV_SOURCE');
        self::$branches = getenv('SUPERCOV_XDEBUG') === 'branches';
        self::$file = fopen($directory . '/' . getmypid() . '-' . bin2hex(random_bytes(4)) . '.jsonl', 'wb');
        xdebug_set_filter(XDEBUG_FILTER_CODE_COVERAGE, XDEBUG_PATH_INCLUDE, [self::$source . '/']);
        $test = getenv('SUPERCOV_TEST');
        if ($test !== false) {
            self::$test = (int) $test;
        }
        self::start();
        register_shutdown_function(self::close(...));
    }

    private static function start(): void
    {
        xdebug_start_code_coverage(self::$branches ? XDEBUG_CC_UNUSED | XDEBUG_CC_DEAD_CODE | XDEBUG_CC_BRANCH_CHECK : 0);
    }

    public static function begin(int $test): void
    {
        if (self::$branches) {
            return;
        }
        self::settle();
        self::$test = $test;
        putenv("SUPERCOV_TEST={$test}");
        self::start();
    }

    public static function finish(): void
    {
        if (self::$branches) {
            return;
        }
        self::settle();
        self::$test = -1;
        putenv('SUPERCOV_TEST');
        self::start();
    }

    public static function times(): array
    {
        return [];
    }

    private static function settle(): void
    {
        $coverage = xdebug_get_code_coverage();
        xdebug_stop_code_coverage(true);
        $found = [];
        foreach ($coverage as $path => $data) {
            if (!str_starts_with($path, self::$source . '/')) {
                continue;
            }
            $file = substr($path, strlen(self::$source) + 1);
            if (self::$branches) {
                foreach ($data['functions'] as &$function) {
                    unset($function['paths']);
                }
                $found[$file] = $data;
            } else {
                $found[$file] = array_keys($data, 1, true);
            }
        }
        if ($found !== []) {
            fwrite(self::$file, json_encode([self::$test, $found], JSON_THROW_ON_ERROR | JSON_FORCE_OBJECT) . "\n");
        }
    }

    public static function close(): void
    {
        self::settle();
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
