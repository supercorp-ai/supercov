<?php
// compare.php <project> <tool> <out-dir>: the times of run-job.sh's rounds,
// and the verdicts of the first round side by side.
//
// Infection's mutants and Supercov's are matched by file, line and mutator,
// and those left by file and mutator: of an expression on several lines
// Infection names the first. A mutant no test reaches is Supercov's alone,
// since Infection does not list it. Where one place has several of one
// mutator, the numbers of detected ones are compared, so it agrees when both
// tools detect as many. Pest names no mutant it caught, so of Pest only the
// totals are kept.
declare(strict_types=1);

ini_set('memory_limit', '-1');

[, $project, $tool, $out] = $argv;

/** @return list<array<string, mixed>> */
function rows(string $file): array
{
    return array_map(static fn (string $line): array => json_decode($line, true, 512, JSON_THROW_ON_ERROR), file($file));
}

function median(array $values): float
{
    sort($values);
    return round(($values[intdiv(count($values) - 1, 2)] + $values[intdiv(count($values), 2)]) / 2, 1);
}

$rounds = $steps = [];
foreach (rows("{$out}/times.jsonl") as $row) {
    $rounds[$row['tool']][$row['round']] = ($rounds[$row['tool']][$row['round']] ?? 0) + $row['seconds'];
    $steps[$row['tool']][$row['step']][] = $row['seconds'];
}
$seconds = [];
foreach ($rounds as $name => $totals) {
    $seconds[$name] = ['median' => median($totals), 'rounds' => array_map(static fn ($each): float => round($each, 1), array_values($totals))]
        + array_map(median(...), $steps[$name]);
}
foreach ($seconds as $name => $each) {
    if ($name !== 'supercov') {
        $seconds[$name]['timesSupercov'] = round($each['median'] / $seconds['supercov']['median'], 1);
    }
}

$detects = ['killed' => true, 'timeout' => true, 'survived' => false];
$counts = $ours = [];
foreach (rows("{$out}/supercov-0.jsonl") as $mutant) {
    $status = $mutant['strong']['status'] ?? $mutant['status'];
    $counts['supercov'][$status] = ($counts['supercov'][$status] ?? 0) + 1;
    if ($status === 'no-coverage') {
        continue;
    }
    $ours["{$mutant['file']}:{$mutant['span']['start'][0]} {$mutant['mutator']}"][] = $status;
}
$summary = ['project' => $project, 'seconds' => $seconds, 'counts' => &$counts];

if ($tool === 'infection') {
    $theirs = [];
    foreach (json_decode(file_get_contents("{$out}/infection-0.json"), true, 512, JSON_THROW_ON_ERROR) as $status => $mutants) {
        if ($status === 'stats') {
            continue;
        }
        foreach ($mutants as $mutant) {
            $counts['infection'][$status] = ($counts['infection'][$status] ?? 0) + 1;
            $at = $mutant['mutator'];
            $file = explode("/{$project}/", $at['originalFilePath'], 2)[1] ?? $at['originalFilePath'];
            $theirs["{$file}:{$at['originalStartLine']} {$at['mutatorName']}"][] = $status;
        }
    }
    $infection = ['killed' => true, 'timeouted' => true, 'errored' => true, 'syntaxErrors' => true, 'escaped' => false, 'uncovered' => false];
    $joined = $agree = 0;
    $summary['disagreements'] = $summary['onlyOne'] = [];
    $wide = static fn (string $place): string => preg_replace('/:\d+ /', ' ', $place);
    foreach (['by line', 'by file'] as $pass) {
        $left = [[], []];
        foreach ($theirs + $ours as $place => $_) {
            $a = $ours[$place] ?? [];
            $b = $theirs[$place] ?? [];
            if (count($a) !== count($b)) {
                if ($pass === 'by file') {
                    $summary['onlyOne'][$place] = ['supercov' => $a, 'infection' => $b];
                    continue;
                }
                $left[0][$wide($place)] = array_merge($left[0][$wide($place)] ?? [], $a);
                $left[1][$wide($place)] = array_merge($left[1][$wide($place)] ?? [], $b);
                continue;
            }
            $joined += count($a);
            $apart = abs(count(array_filter($a, static fn ($s): bool => $detects[$s] ?? false)) - count(array_filter($b, static fn ($s): bool => $infection[$s] ?? false)));
            $agree += count($a) - $apart;
            if ($apart > 0) {
                $summary['disagreements'][$place] = ['supercov' => $a, 'infection' => $b];
            }
        }
        [$ours, $theirs] = $left;
    }
    $summary['join'] = ['joined' => $joined, 'agree' => $agree];
} else {
    foreach (['pest', 'pest-parallel'] as $name) {
        $said = preg_replace('/\e\[[0-9;]*m/', '', file_get_contents("{$out}/{$name}-0.log"));
        preg_match('/Mutations:\s*(.+)/', $said, $found);
        $counts[$name] = trim($found[1] ?? '');
    }
}
echo json_encode($summary, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_THROW_ON_ERROR), "\n";
