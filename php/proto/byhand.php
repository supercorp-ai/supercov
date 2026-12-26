<?php
// Writes the files Infection itself would test for some mutants, one for each.
//
//   php byhand.php <project> <source directory> <ids, one a line> <out directory>
declare(strict_types=1);

require __DIR__ . '/mutate.php';

[, $project, $directory, $list, $out] = $argv;
$wanted = array_flip(array_filter(explode("\n", file_get_contents($list))));
chdir($project);
if (is_file('vendor/autoload.php')) {
    require 'vendor/autoload.php';
}
$writer = new Infection\Mutant\MutantCodeFactory(new Infection\Mutant\MutantCodePrinter(new Infection\PhpParser\InfectionPrettyPrinter()));
$written = 0;
foreach (php_files("{$project}/{$directory}") as $path) {
    $compiler = new Compiler();
    $compiler->file($path, substr($path, strlen($project) + 1));
    foreach ($compiler->made as $mutation) {
        if (isset($wanted[$mutation->getHash()])) {
            file_put_contents("{$out}/{$mutation->getHash()}.php", $writer->createCode($mutation));
            ++$written;
        }
    }
}
echo "{$written} of ", count($wanted), " written\n";
