<?php
// Compares Supercov's list of PHP mutants with the ones Infection makes.
//
//   SUPERCOV_INFECTION_PARITY=<project>:<directory>=<list> \
//     cargo test -p supercov-engine --lib the_mutants_of_named_projects -- --ignored
//   INFECTION=<directory> php scripts/infection-parity.php <project> <list>
//
// <directory> is where `composer require infection/infection:0.35.16` was run.
//
// Each mutant is made as a whole file, ours by replacing the bytes the list
// names, Infection's by its own classes, and both are parsed and printed
// without comments and layout: two mutants are the same when their programs
// are. What differs is counted by its reason, and what has none is shown and
// makes the script fail.
declare(strict_types=1);

namespace Supercov\InfectionParity;

use Infection\Logger\MutationGeneration\PsrMutationGenerationDiagnosticLogger;
use Infection\Mutant\MutantCodeFactory;
use Infection\Mutant\MutantCodePrinter;
use Infection\Mutator\MutatorFactory;
use Infection\Mutator\MutatorResolver;
use Infection\Mutator\NodeMutationGenerator;
use Infection\PhpParser\InfectionPrettyPrinter;
use Infection\PhpParser\NodeTraverserFactory;
use Infection\PhpParser\Visitor\LabelNodesAsEligibleVisitor;
use Infection\Source\MatcherLine\NullSourceLineMatcher;
use Infection\TestFramework\Tracing\Trace\EmptyTrace;
use Infection\TestFramework\Tracing\Trace\LineRangeCalculator;
use PhpParser\Error;
use PhpParser\Node;
use PhpParser\NodeTraverser;
use PhpParser\NodeVisitor;
use PhpParser\NodeVisitorAbstract;
use PhpParser\ParserFactory;
use PhpParser\PrettyPrinter\Standard;
use Psr\Log\NullLogger;
use SplFileInfo;

[, $project, $list] = $argv;
$only = $argv[3] ?? '';
$infection = getenv('INFECTION') ?: exit("INFECTION names no directory\n");
require "{$infection}/vendor/autoload.php";
$version = \Composer\InstalledVersions::getPrettyVersion('infection/infection');
if ($version !== '0.35.16') {
    exit("Infection {$version} is installed; the list is of 0.35.16\n");
}
$project = realpath($project);
if (is_file("{$project}/vendor/autoload.php")) {
    require "{$project}/vendor/autoload.php";
    // Infection's own classes before the project's of the same names.
    $loader = \Composer\Autoload\ClassLoader::getRegisteredLoaders()[realpath("{$infection}/vendor")];
    $loader->unregister();
    $loader->register(true);
}

/** Forgets comments, layout, the way a value is written, and braces that only hold statements together. */
final class Plain extends NodeVisitorAbstract
{
    public function leaveNode(Node $node): int|array|null
    {
        $node->setAttributes([]);

        return match (true) {
            $node instanceof Node\Stmt\Nop => NodeVisitor::REMOVE_NODE,
            $node instanceof Node\Stmt\Block => $node->stmts,
            default => null,
        };
    }
}

$parser = (new ParserFactory())->createForHostVersion();
$plainly = new Standard();
$program = static function (string $code) use ($parser, $plainly): string {
    try {
        $tree = $parser->parse($code);
    } catch (Error $error) {
        return "no PHP: {$error->getMessage()}";
    }

    return $plainly->prettyPrint((new NodeTraverser(new Plain()))->traverse($tree));
};

$mutators = (new MutatorFactory())->create((new MutatorResolver())->resolve(['@default' => true]), false);
$traversers = new NodeTraverserFactory(
    new NullSourceLineMatcher(),
    new LineRangeCalculator(),
    false,
    new PsrMutationGenerationDiagnosticLogger(new NullLogger(), false),
    array_keys($mutators),
    [],
);
$writer = new MutantCodeFactory(new MutantCodePrinter(new InfectionPrettyPrinter()));

// Two of the mutators keep the variable of the first `$x instanceof C` they
// saw in the whole run, and leave out by it what another file has. Ours look
// at one expression at a time, so Infection is asked with that forgotten too.
$forgotten = static function (Node $node, callable $asked) use ($mutators): array {
    if (!$node instanceof Node\Expr\BinaryOp\BooleanOr && !$node instanceof Node\Expr\BinaryOp\BooleanAnd) {
        return $asked();
    }
    $kept = [];
    foreach (['LogicalOr', 'LogicalAndAllSubExprNegation'] as $name) {
        $kept[$name] = (function (): ?string {
            [$seen, $this->seenVariabeName] = [$this->seenVariabeName, null];

            return $seen;
        })->call($mutators[$name]);
    }
    $made = $asked();
    foreach ($kept as $name => $seen) {
        (function () use ($seen): void {
            $this->seenVariabeName = $seen;
        })->call($mutators[$name]);
    }

    return $made;
};

$listed = [];
foreach (file($list, FILE_IGNORE_NEW_LINES) as $line) {
    $mutant = json_decode($line, true, flags: JSON_THROW_ON_ERROR);
    $listed[$mutant['file']][] = $mutant;
}

$counts = $unexplained = [];
$count = static function (string $reason, string $mutator) use (&$counts): void {
    $counts[$reason][$mutator] = ($counts[$reason][$mutator] ?? 0) + 1;
};
$show = static function (string $whose, array $mutant, string $original, string $made) use (&$unexplained): void {
    // The first line of the program that is another, on both sides.
    $before = explode("\n", $original);
    $after = explode("\n", $made);
    $at = 0;
    while (($before[$at] ?? null) === ($after[$at] ?? null) && isset($before[$at])) {
        ++$at;
    }
    $unexplained[$mutant['mutator']][] = sprintf(
        "%s %s:%d %s\n    %s\n    %s",
        $whose,
        $mutant['file'],
        $mutant['line'],
        $mutant['mutator'],
        trim($before[$at] ?? ''),
        trim($after[$at] ?? ''),
    );
};

// Whether an item is of an array that a value is assigned to.
$assignedTo = static function (?Node $node): bool {
    while ($node instanceof Node\ArrayItem || $node instanceof Node\Expr\List_ || $node instanceof Node\Expr\Array_) {
        $inner = $node;
        $node = $node->getAttribute('parent');
        if ($node instanceof Node\Expr\Assign) {
            return $node->var === $inner;
        }
        if ($node instanceof Node\Stmt\Foreach_) {
            return $node->valueVar === $inner;
        }
    }

    return false;
};

// Why a mutant of Infection's is left out on purpose.
$leftOut = static function (Node $node, string $mutator, string $code) use ($assignedTo): ?string {
    $parent = $node->getAttribute('parent');

    return match (true) {
        str_starts_with($code, 'no PHP') => 'theirs, which is no PHP',
        $mutator === 'ArrayItem' && $assignedTo($node) => 'theirs, a value assigned to a comparison, which PHP refuses',
        // The bracket that opens a pattern is not the one that closes it.
        str_starts_with($mutator, 'PregMatchRemove')
            && preg_match('/^[({[<]/', $node->args[0]->value->value) === 1 => 'theirs, a pattern that PHP refuses',
        $mutator === 'PublicVisibility'
            && $parent instanceof Node\Stmt\Class_
            && $parent->name === null
            && $parent->implements !== [] => 'theirs, a method an interface asks an anonymous class for',
        default => null,
    };
};

$same = 0;
$failed = [];
foreach ($listed as $file => $ours) {
    if ($only !== '' && preg_match("#{$only}#", $file) !== 1) {
        continue;
    }
    $path = "{$project}/{$file}";
    $source = file_get_contents($path);
    $tree = $parser->parse($source);
    $tokens = $parser->getTokens();
    $info = new SplFileInfo($path);
    $generator = new NodeMutationGenerator($mutators, $path, $tree, $tokens, $source);
    $collector = new class($generator, $forgotten) extends NodeVisitorAbstract {
        /** @var list<array{Node, \Infection\Mutation\Mutation}> */
        public array $found = [];
        /** @var list<array{Node, \Infection\Mutation\Mutation}> with nothing kept of another expression */
        public array $alone = [];
        /** @var list<array{int, int}> what Infection reads */
        public array $read = [];

        public function __construct(private readonly NodeMutationGenerator $generator, private readonly \Closure $forgotten)
        {
        }

        public function leaveNode(Node $node): null
        {
            if (LabelNodesAsEligibleVisitor::isEligible($node)) {
                $this->read[] = [$node->getStartFilePos(), $node->getEndFilePos() + 1];
            }
            $asked = fn (): array => iterator_to_array($this->generator->generate($node), false);
            foreach (($this->forgotten)($node, $asked) as $mutation) {
                $this->alone[] = [$node, $mutation];
            }
            foreach ($asked() as $mutation) {
                $this->found[] = [$node, $mutation];
            }

            return null;
        }
    };
    // Infection loads the classes a file names, and stops where one is of a
    // library the project does not install.
    try {
        $traversers->createEnrichmentTraverser($info, new EmptyTrace($info))->traverse($tree);
        (new NodeTraverser($collector))->traverse($tree);
    } catch (\Throwable $problem) {
        $failed["{$file}: {$problem->getMessage()}"] = count($ours);
        continue;
    }

    $original = $program($source);
    // program => the mutators that make it
    $made = $alone = $theirs = [];
    foreach ($collector->found as [$node, $mutation]) {
        $code = $program($writer->createCode($mutation));
        $mutator = $mutation->getMutatorName();
        $theirs[] = [['file' => $file, 'line' => $node->getStartLine(), 'mutator' => $mutator], $code, $node];
        $made[$code][] = $mutator;
    }
    foreach ($collector->alone as [, $mutation]) {
        $alone[$program($writer->createCode($mutation))][] = $mutation->getMutatorName();
    }
    // Where Infection means a mutant that it writes no PHP for.
    $broken = [];
    foreach ($theirs as [$mutant, $code]) {
        if (str_starts_with($code, 'no PHP')) {
            $broken["{$mutant['mutator']}:{$mutant['line']}"] = true;
        }
    }
    $listedHere = [];
    foreach ($ours as $mutant) {
        $code = $program(substr($source, 0, $mutant['start']) . $mutant['text'] . substr($source, $mutant['end']));
        $listedHere[$code][] = $mutant['mutator'];
        if (str_starts_with($code, 'no PHP')) {
            $show('OURS IS NO PHP', $mutant, $original, $code);
        } elseif (in_array($mutant['mutator'], $made[$code] ?? [], true)) {
            ++$same;
        } elseif (in_array($mutant['mutator'], $alone[$code] ?? [], true)) {
            $count('ours, left out for what Infection saw before', $mutant['mutator']);
        } elseif (isset($made[$code])) {
            $count('the same program under another name', "{$mutant['mutator']} for " . implode('/', array_unique($made[$code])));
        } elseif (str_starts_with($mutant['mutator'], 'PregMatchRemove') && preg_match('/^.[({[<]/', $mutant['text']) === 1) {
            $count('ours, where Infection makes a pattern that PHP refuses', $mutant['mutator']);
        } elseif (isset($broken["{$mutant['mutator']}:{$mutant['line']}"])) {
            $count('ours, where Infection writes no PHP', $mutant['mutator']);
        } elseif (array_filter($collector->read, static fn (array $range): bool => $range[0] <= $mutant['start'] && $mutant['end'] <= $range[1]) === []) {
            $count('ours, where Infection does not look', $mutant['mutator']);
        } else {
            $show('only ours', $mutant, $original, $code);
        }
    }
    foreach ($theirs as [$mutant, $code, $node]) {
        if (in_array($mutant['mutator'], $listedHere[$code] ?? [], true)) {
            continue;
        }
        if (null !== $reason = $leftOut($node, $mutant['mutator'], $code)) {
            $count($reason, $mutant['mutator']);
        } elseif ($code === $original) {
            $count('theirs, but it changes nothing', $mutant['mutator']);
        } elseif (!in_array($mutant['mutator'], $alone[$code] ?? [], true)) {
            $count('theirs, made for what Infection saw before', $mutant['mutator']);
        } elseif (isset($listedHere[$code])) {
            $count('the same program, listed once', "{$mutant['mutator']} by " . implode('/', array_unique($listedHere[$code])));
        } else {
            $show('only Infection', $mutant, $original, $code);
        }
    }
}

echo count($listed) - count($failed), " files, {$same} mutants the same\n";
if ($failed !== []) {
    echo array_sum($failed), ' ours, in ', count($failed), " files where Infection fails:\n    ", implode("\n    ", array_slice(array_keys($failed), 0, 4)), "\n";
}
foreach ($counts as $reason => $by) {
    arsort($by);
    echo array_sum($by), " {$reason}: ", json_encode($by, JSON_UNESCAPED_SLASHES), "\n";
}
foreach ($unexplained as $mutator => $shown) {
    echo "\n", count($shown), " {$mutator}\n", implode("\n", array_slice($shown, 0, (int) (getenv('SHOW') ?: 4))), "\n";
}
echo "\n", array_sum(array_map(count(...), $unexplained)), " unexplained\n";
exit($unexplained === [] ? 0 : 1);
