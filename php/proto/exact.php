<?php
// Checks that the shared copy with mutant N switched on is the program Infection
// writes to disk for it: the text comes from Infection's own printer (which leaves
// out parentheses the source did not have), and both are parsed and compared
// without comments, layout or the way a string is quoted.
//
//   php exact.php <project> <source directory> <part> <parts> [file filter] [every Nth mutant]
declare(strict_types=1);

require __DIR__ . '/mutate.php';

use Infection\Mutant\MutantCodeFactory;
use Infection\Mutant\MutantCodePrinter;
use Infection\PhpParser\InfectionPrettyPrinter;
use PhpParser\Node;
use PhpParser\Node\Expr;
use PhpParser\Node\Stmt;
use PhpParser\NodeTraverser;
use PhpParser\NodeVisitor;
use PhpParser\NodeVisitorAbstract;

/** Decides every switch for one mutant and takes out what the compiler added. */
final class Decide extends NodeVisitorAbstract
{
    public function __construct(private int $n)
    {
    }

    private static function isNumber(Node $node): bool
    {
        return $node instanceof Expr\Variable && $node->name === '__m'
            || $node instanceof Expr\StaticPropertyFetch && $node->class instanceof Node\Name && $node->class->toString() === 'SupercovProbe' && $node->name->toString() === 'm';
    }

    /** null when this is not a switch, else whether the mutant is behind it */
    private function decide(Expr $condition): ?bool
    {
        if ($condition instanceof Expr\BinaryOp\Identical && self::isNumber($condition->left)) {
            return $condition->right->value === $this->n;
        }
        if ($condition instanceof Expr\BinaryOp\BooleanAnd && $condition->left instanceof Expr\BinaryOp\GreaterOrEqual && self::isNumber($condition->left->left)) {
            return $this->n >= $condition->left->right->value && $this->n <= $condition->right->right->value;
        }
        return null;
    }

    public function enterNode(Node $node): null
    {
        if ($node instanceof Stmt\Block && count($node->stmts) === 1 && $node->stmts[0] instanceof Stmt\If_ && $this->decide($node->stmts[0]->cond) !== null) {
            $node->setAttribute('added', true);
        }
        return null;
    }

    public function leaveNode(Node $node): int|Node|array|null
    {
        if ($node instanceof Expr\Ternary && ($chosen = $this->decide($node->cond)) !== null) {
            return $chosen ? $node->if : $node->else;
        }
        if ($node instanceof Expr\Match_ && self::isNumber($node->cond)) {
            foreach ($node->arms as $arm) {
                if ($arm->conds[0]->value === $this->n) {
                    return $arm->body;
                }
            }
        }
        if ($node instanceof Stmt\If_ && ($chosen = $this->decide($node->cond)) !== null) {
            if ($chosen) {
                return $node->stmts;
            }
            foreach ($node->elseifs as $other) {
                if ($this->decide($other->cond)) {
                    return $other->stmts;
                }
            }
            return $node->else->stmts ?? [];
        }
        if ($node instanceof Stmt\Block && $node->getAttribute('added') === true) {
            return $node->stmts;
        }
        if ($node instanceof Stmt\Expression) {
            $is = $node->expr;
            if ($is instanceof Expr\Assign && self::isNumber($is->var)
                || $is instanceof Expr\BinaryOp\BooleanOr && $is->left instanceof Expr\PreDec && $is->left->var instanceof Expr\StaticPropertyFetch
                    && $is->left->var->class instanceof Node\Name && $is->left->var->class->toString() === 'SupercovProbe') {
                return NodeVisitor::REMOVE_NODE;
            }
        }
        return null;
    }
}

/** Forgets comments and spelling, so equal programs print the same. */
final class Plain extends NodeVisitorAbstract
{
    public function leaveNode(Node $node): ?int
    {
        $node->setAttributes([]);
        return $node instanceof Stmt\Nop ? NodeVisitor::REMOVE_NODE : null;
    }
}

function printed(array $tree, NodeVisitor ...$visitors): string
{
    $copy = static fn (array $tree): array => (new NodeTraverser(new PhpParser\NodeVisitor\CloningVisitor()))->traverse($tree);
    $tree = $copy($tree);
    foreach ($visitors as $visitor) {
        $tree = (new NodeTraverser($visitor))->traverse($tree);
    }
    // A mutated node still holds nodes of the original tree.
    $tree = $copy($tree);
    return (new PhpParser\PrettyPrinter\Standard())->prettyPrint((new NodeTraverser(new Plain()))->traverse($tree));
}

[, $project, $directory, $part, $parts] = $argv;
$filter = $argv[5] ?? '';
$every = (int) ($argv[6] ?? 1);
chdir($project);
if (is_file('vendor/autoload.php')) {
    require 'vendor/autoload.php';
}
$parser = (new PhpParser\ParserFactory())->createForHostVersion();
$writer = new MutantCodeFactory(new MutantCodePrinter(new InfectionPrettyPrinter()));
$same = $different = $unmutated = 0;
$kinds = [];
foreach (php_files("{$project}/{$directory}") as $index => $path) {
    if ($index % (int) $parts !== (int) $part || $filter !== '' && preg_match("#{$filter}#", $path) !== 1) {
        continue;
    }
    $compiler = new Compiler();
    [$shared, $files] = $compiler->file($path, substr($path, strlen($project) + 1));
    $original = $parser->parse(file_get_contents($path));
    $tree = $parser->parse($shared);
    if (printed($tree, new Decide(0)) !== printed($original)) {
        echo "{$path}: differs with no mutant on\n";
        ++$unmutated;
    }
    foreach ($compiler->made as $n => $mutation) {
        if ($n % $every !== 0) {
            continue;
        }
        $ours = isset($files[$n]) ? printed($parser->parse($files[$n])) : printed($tree, new Decide($n));
        try {
            $theirs = printed($parser->parse($writer->createCode($mutation)));
        } catch (PhpParser\Error $error) {
            $theirs = "not PHP: {$error->getMessage()}";
        }
        $ours = printed($parser->parse('<?php ' . $ours));
        if ($ours === $theirs) {
            ++$same;
            continue;
        }
        ++$different;
        $kinds[$mutation->getMutatorName()] = ($kinds[$mutation->getMutatorName()] ?? 0) + 1;
        if ($kinds[$mutation->getMutatorName()] < 3) {
            $a = explode("\n", $ours);
            $b = explode("\n", $theirs);
            foreach ($a as $line => $text) {
                if ($text !== ($b[$line] ?? null)) {
                    echo "{$path} {$n} {$mutation->getMutatorName()}\n   ours:   {$text}\n   theirs: ", $b[$line] ?? '-', "\n";
                    break;
                }
            }
        }
    }
}
echo "part {$part}: {$same} the same, {$different} different, {$unmutated} files not the same without a mutant ", json_encode($kinds), "\n";
