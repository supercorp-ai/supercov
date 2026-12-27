<?php

declare(strict_types=1);

namespace Supercov;

use RuntimeException;

/**
 * Finds the release of Supercov that was built for this machine, keeps its
 * program in the user's cache, and runs that. The cache is the one that
 * `go run github.com/supercorp-ai/supercov/cmd/supercov` has.
 */
final class Launcher
{
    private const PACKAGE = 'supercorp-ai/supercov';
    /** Answers that say nothing about the release itself. */
    private const PASSING = [0, 408, 429, 500, 502, 503, 504];

    /** Composer's `vendor` directory. */
    private string $vendor;
    /** Where releases are asked for, and where they are downloaded. */
    private string $api;
    private string $downloads;
    /** @var list<float> the seconds between one attempt and the next */
    private array $waits;

    /** @param list<float> $waits */
    public function __construct(
        string $vendor,
        string $api = 'https://api.github.com/repos/supercorp-ai/supercov',
        string $downloads = 'https://github.com/supercorp-ai/supercov/releases/download',
        array $waits = [1, 2, 4]
    ) {
        $this->vendor = $vendor;
        $this->api = $api;
        $this->downloads = $downloads;
        $this->waits = $waits;
    }

    /** @param list<string> $arguments */
    public function run(array $arguments): int
    {
        try {
            $program = $this->program();
        } catch (RuntimeException $problem) {
            fwrite(STDERR, "supercov: {$problem->getMessage()}\n");
            return 1;
        }
        // The commands Supercov prints can be pasted back into this shell.
        putenv('SUPERCOV_LAUNCHER=composer');
        if (function_exists('pcntl_exec')) {
            @pcntl_exec($program, $arguments);
        }
        if (function_exists('sapi_windows_set_ctrl_handler')) {
            // Ctrl-C is Supercov's to answer.
            sapi_windows_set_ctrl_handler(static function (): void {
            });
        }
        $process = proc_open([$program, ...$arguments], [STDIN, STDOUT, STDERR], $pipes);
        if ($process === false) {
            fwrite(STDERR, "supercov: {$program} does not start\n");
            return 1;
        }
        return proc_close($process);
    }

    private function program(): string
    {
        $version = $this->installed() ?? $this->release(false);
        $program = $this->fetched($version);
        if ($program === null) {
            // A release is tagged some minutes before its archives are there.
            $newest = $this->release(true);
            fwrite(STDERR, "supercov: {$version} is tagged but not published yet; using {$newest}\n");
            $program = $this->fetched($newest);
        }
        if ($program === null) {
            throw new RuntimeException("{$version} has no archive for " . self::platform());
        }
        return $program;
    }

    /** The version Composer installed, or null for a branch or a commit. */
    private function installed(): ?string
    {
        $file = $this->vendor . '/composer/installed.php';
        $installed = is_file($file) ? require $file : [];
        $version = $installed['versions'][self::PACKAGE]['pretty_version'] ?? '';
        return preg_match('/^v?(\d+\.\d+\.\d+)$/D', $version, $found) === 1 ? $found[1] : null;
    }

    /** The newest release, or the newest with an archive for this machine. */
    private function release(bool $published): string
    {
        $path = $published ? '/releases?per_page=20' : '/releases/latest';
        [$status, $answer] = $this->ask($this->api . $path);
        $text = $status === 200 ? (string) stream_get_contents($answer) : '';
        $releases = json_decode($text, true);
        if (!is_array($releases)) {
            throw new RuntimeException("GitHub was asked for the latest release and answered {$status}");
        }
        foreach ($published ? $releases : [$releases] as $release) {
            $version = ltrim($release['tag_name'] ?? '', 'v');
            $assets = array_column($release['assets'] ?? [], 'name');
            if ($version !== '' && (!$published || in_array(self::archive($version), $assets, true))) {
                return $version;
            }
        }
        throw new RuntimeException('no release has an archive for ' . self::platform());
    }

    /** Where the program of `$version` is, or null if there is none for this machine. */
    private function fetched(string $version): ?string
    {
        $name = PHP_OS_FAMILY === 'Windows' ? 'supercov.exe' : 'supercov';
        $directory = self::cache() . '/supercov/bin/' . $version;
        $program = $directory . '/' . $name;
        if (is_file($program)) {
            return $program;
        }
        $archive = self::archive($version);
        fwrite(STDERR, "supercov: fetching {$archive}\n");
        [$status, $answer] = $this->ask("{$this->downloads}/v{$version}/{$archive}");
        if ($status === 404) {
            return null;
        }
        if ($status !== 200) {
            throw new RuntimeException("{$archive} was asked for and GitHub answered {$status}");
        }
        if (!is_dir($directory) && !@mkdir($directory, 0755, true) && !is_dir($directory)) {
            throw new RuntimeException("{$directory} cannot be made");
        }
        // Another process sees all of the program or none of it.
        $partial = tempnam($directory, '.supercov-');
        $packed = tempnam($directory, '.supercov-');
        try {
            if (stream_copy_to_stream($answer, $target = fopen($packed, 'wb')) === false || !fclose($target)) {
                throw new RuntimeException("{$archive} cannot be written to {$directory}");
            }
            self::unpack($packed, $name, $partial);
            chmod($partial, 0755);
            // On Windows no file takes the place of one that runs.
            if (!@rename($partial, $program) && !is_file($program)) {
                throw new RuntimeException("{$program} cannot be written");
            }
        } finally {
            @unlink($packed);
            @unlink($partial);
        }
        return $program;
    }

    /** Writes the file `bin/$name` of a `.tgz` to `$to`. */
    private static function unpack(string $archive, string $name, string $to): void
    {
        $from = gzopen($archive, 'rb');
        // Each file is a header of 512 bytes and its content, filled up to
        // a multiple of that.
        while (strlen($header = (string) gzread($from, 512)) === 512 && $header[0] !== "\0") {
            $path = rtrim(substr($header, 0, 100), "\0");
            $size = octdec(trim(substr($header, 124, 12), "\0 "));
            $wanted = substr($path, -strlen("/bin/{$name}")) === "/bin/{$name}";
            $target = $wanted ? fopen($to, 'wb') : null;
            for ($left = $size + (512 - $size % 512) % 512; $left > 0; $left -= strlen($part)) {
                $part = (string) gzread($from, min($left, 1 << 20));
                if ($part === '') {
                    throw new RuntimeException('the archive ends in the middle of a file');
                }
                if ($wanted) {
                    fwrite($target, $size < strlen($part) ? substr($part, 0, $size) : $part);
                    $size -= strlen($part);
                }
            }
            if ($wanted) {
                fclose($target);
                return;
            }
        }
        throw new RuntimeException("the archive has no {$name}");
    }

    /**
     * @return array{int, resource|null} the status, 0 where nothing answered, and the answer
     */
    private function ask(string $url): array
    {
        $options = [
            'timeout' => 60,
            'ignore_errors' => true,
            'user_agent' => 'supercov-composer',
        ];
        $proxy = parse_url((string) (getenv('https_proxy') ?: getenv('HTTPS_PROXY')));
        if (isset($proxy['host'])) {
            $options['proxy'] = "tcp://{$proxy['host']}:" . ($proxy['port'] ?? 80);
            if (isset($proxy['user'])) {
                $user = rawurldecode($proxy['user']) . ':' . rawurldecode($proxy['pass'] ?? '');
                $options['header'] = 'Proxy-Authorization: Basic ' . base64_encode($user);
            }
        }
        foreach ([...$this->waits, null] as $wait) {
            $answer = @fopen($url, 'rb', false, stream_context_create(['http' => $options]));
            $status = 0;
            // After a redirect there are the headers of each answer.
            foreach ($answer ? stream_get_meta_data($answer)['wrapper_data'] : [] as $line) {
                if (preg_match('#^HTTP/\S+ (\d+)#', $line, $found) === 1) {
                    $status = (int) $found[1];
                }
            }
            if ($wait === null || !in_array($status, self::PASSING, true)) {
                break;
            }
            $host = parse_url($url, PHP_URL_HOST);
            $said = $status === 0 ? 'did not answer' : "answered {$status}";
            fwrite(STDERR, "supercov: {$host} {$said}; asking again in {$wait} s\n");
            usleep((int) ($wait * 1_000_000));
        }
        return [$status, $answer ?: null];
    }

    /** This machine, as the releases call it. */
    private static function platform(): string
    {
        $machine = strtolower(php_uname('m'));
        $processor = ['x86_64' => 'x64', 'amd64' => 'x64', 'arm64' => 'arm64', 'aarch64' => 'arm64'][$machine] ?? null;
        $system = ['Darwin' => 'darwin', 'Windows' => 'win32', 'Linux' => 'linux'][PHP_OS_FAMILY] ?? null;
        if ($processor === null || $system === null) {
            throw new RuntimeException('there is no Supercov for ' . PHP_OS_FAMILY . " on {$machine}");
        }
        if ($system !== 'linux') {
            return "{$system}-{$processor}";
        }
        $musl = is_file('/etc/alpine-release') || glob('/lib/ld-musl-*') || glob('/lib/libc.musl-*');
        return "linux-{$processor}-" . ($musl ? 'musl' : 'gnu');
    }

    private static function archive(string $version): string
    {
        return 'supercov-cli-' . self::platform() . "-{$version}.tgz";
    }

    /** The user's directory for what can be fetched again. */
    private static function cache(): string
    {
        $home = (string) getenv('HOME');
        if (PHP_OS_FAMILY === 'Windows') {
            $cache = (string) getenv('LocalAppData');
        } elseif (PHP_OS_FAMILY === 'Darwin') {
            $cache = $home === '' ? '' : "{$home}/Library/Caches";
        } else {
            $cache = (string) getenv('XDG_CACHE_HOME') ?: ($home === '' ? '' : "{$home}/.cache");
        }
        return $cache === '' ? sys_get_temp_dir() : $cache;
    }
}
