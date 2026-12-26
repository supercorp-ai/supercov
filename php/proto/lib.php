<?php
// Shared by the instrumenter and the mutant compiler.
declare(strict_types=1);

use PhpParser\Node;
use PhpParser\Token;

spl_autoload_register(static function (string $class): void {
    $library = getenv('PHP_PARSER_LIB');
    if ($library !== false && str_starts_with($class, 'PhpParser\\')) {
        $file = $library . '/' . strtr($class, '\\', '/') . '.php';
        if (is_file($file)) {
            require $file;
        }
    }
});

/** Text put around ranges of a source file, without moving any line. */
final class Edits
{
    /** @var list<array{int, int, string, string}> */
    private array $wraps = [];

    /** Registration order breaks ties: what is registered first is outermost. */
    public function wrap(int $start, int $end, string $before, string $after): void
    {
        $this->wraps[] = [$start, $end, $before, $after];
    }

    public function insert(int $at, string $text): void
    {
        $this->wraps[] = [$at, $at, $text, ''];
    }

    public function apply(string $source): string
    {
        $events = [];
        foreach ($this->wraps as $order => [$start, $end, $before, $after]) {
            if ($start === $end) {
                $events[] = [$start, 1, 0, $order, $before];
                continue;
            }
            if ($before !== '') {
                $events[] = [$start, 2, -$end, $order, $before];
            }
            if ($after !== '') {
                $events[] = [$end, 0, -$start, -$order, $after];
            }
        }
        usort($events, static fn (array $a, array $b): int => [$a[0], $a[1], $a[2], $a[3]] <=> [$b[0], $b[1], $b[2], $b[3]]);
        $out = '';
        $at = 0;
        foreach ($events as [$offset, , , , $text]) {
            $out .= substr($source, $at, $offset - $at) . $text;
            $at = $offset;
        }
        return $out . substr($source, $at);
    }
}

/** The tokens of one file, for the places the syntax tree has no position for. */
final class Tokens
{
    /** @param Token[] $tokens */
    public function __construct(private array $tokens)
    {
    }

    public function after(int $index): int
    {
        do {
            ++$index;
        } while ($this->tokens[$index]->isIgnorable());
        return $index;
    }

    public function before(int $index): int
    {
        do {
            --$index;
        } while ($this->tokens[$index]->isIgnorable());
        return $index;
    }

    public function text(int $index): string
    {
        return $this->tokens[$index]->text;
    }

    public function start(int $index): int
    {
        return $this->tokens[$index]->pos;
    }

    public function end(int $index): int
    {
        return $this->tokens[$index]->pos + strlen($this->tokens[$index]->text);
    }

    /** The token after the `(…)` that follows the token at $index. */
    public function afterParentheses(int $index): int
    {
        while ($this->tokens[$index]->text !== '(') {
            ++$index;
        }
        $depth = 0;
        for (;; ++$index) {
            $text = $this->tokens[$index]->text;
            if ($text === '(') {
                ++$depth;
            } elseif ($text === ')' && --$depth === 0) {
                return $this->after($index);
            }
        }
    }
}

/** The PHP files below a directory, in a fixed order. */
function php_files(string $directory): array
{
    $files = [];
    foreach (new RecursiveIteratorIterator(new RecursiveDirectoryIterator($directory, FilesystemIterator::SKIP_DOTS)) as $file) {
        if ($file->getExtension() === 'php') {
            $files[] = $file->getPathname();
        }
    }
    sort($files);
    return $files;
}

/** Replaces a file of the copy, which shares its contents with the original. */
function write_file(string $path, string $text): void
{
    @unlink($path);
    file_put_contents($path, $text);
}
