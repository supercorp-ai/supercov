<?php

declare(strict_types=1);

use PHPUnit\Framework\TestCase;

/** A process that is killed cannot say what it ran, and the run has to. */
final class KilledTest extends TestCase
{
    public function testAProgramThatIsKilled(): void
    {
        if (!function_exists('posix_kill')) {
            $this->markTestSkipped('this PHP cannot kill a process');
        }
        $words = [PHP_BINARY, __DIR__ . '/../../bin/greet.php', 'and die'];
        $child = proc_open(implode(' ', array_map('escapeshellarg', $words)), [1 => ['pipe', 'w']], $pipes);
        $this->assertSame('hi and die', trim(stream_get_contents($pipes[1])));
        fclose($pipes[1]);
        $this->assertNotSame(0, proc_close($child));
    }
}
