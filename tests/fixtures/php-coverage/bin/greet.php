<?php

require __DIR__ . '/../vendor/autoload.php';

echo Shop\greet($argv[1] ?? null), "\n";
if (($argv[1] ?? '') === 'and die') {
    posix_kill(getmypid(), 9);
}
