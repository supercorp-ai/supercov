<?php

declare(strict_types=1);

use PHPUnit\Framework\Attributes\RunInSeparateProcess;
use PHPUnit\Framework\TestCase;
use Shop\Shapes;

/** Each line these reach is reached in a process that is not the runner's. */
final class ProcessesTest extends TestCase
{
    public function testAProgramOfTheProject(): void
    {
        $words = [PHP_BINARY, __DIR__ . '/../../bin/greet.php', 'ann'];
        $child = proc_open(implode(' ', array_map('escapeshellarg', $words)), [1 => ['pipe', 'w']], $pipes);
        $this->assertSame('hi ann', trim(stream_get_contents($pipes[1])));
        fclose($pipes[1]);
        $this->assertSame(0, proc_close($child));
    }

    /**
     * @runInSeparateProcess
     */
    #[RunInSeparateProcess]
    public function testInAProcessOfItsOwn(): void
    {
        $this->assertSame('negative', Shapes::size(-1));
    }

    public function testAFork(): void
    {
        if (!function_exists('pcntl_fork')) {
            $this->markTestSkipped('this PHP cannot fork');
        }
        $child = pcntl_fork();
        if ($child === 0) {
            Shapes::size(3);
            exit(0);
        }
        pcntl_waitpid($child, $status);
        $this->assertSame(0, $status);
    }
}
