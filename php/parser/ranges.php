<?php
// The same byte ranges, as nikic/php-parser finds them.
//
//   php ranges.php <vendor directory with nikic/php-parser> <list of files> > ranges.txt
declare(strict_types=1);

require $argv[1] . '/autoload.php';

use PhpParser\Node;
use PhpParser\Node\Expr;
use PhpParser\Node\Stmt;

final class Ranges extends PhpParser\NodeVisitorAbstract
{
    /** @var list<string> */
    public array $found = [];

    private function add(string $kind, ?Node $node): void
    {
        if ($node !== null) {
            $this->found[] = $kind . ' ' . $node->getStartFilePos() . ' ' . ($node->getEndFilePos() + 1);
        }
    }

    public function enterNode(Node $node): null
    {
        match (true) {
            $node instanceof Stmt\If_, $node instanceof Stmt\ElseIf_, $node instanceof Stmt\While_, $node instanceof Stmt\Do_ => $this->add('condition', $node->cond),
            $node instanceof Stmt\For_ => $this->add('condition', $node->cond === [] ? null : $node->cond[count($node->cond) - 1]),
            $node instanceof Expr\BinaryOp\BooleanAnd, $node instanceof Expr\BinaryOp\BooleanOr,
            $node instanceof Expr\BinaryOp\LogicalAnd, $node instanceof Expr\BinaryOp\LogicalOr => [$this->add('operand', $node->left), $this->add('operand', $node->right)],
            $node instanceof Expr\Ternary => [$this->add('condition', $node->cond), $this->add('way', $node->if), $this->add('way', $node->else)],
            $node instanceof Node\MatchArm => [array_map(fn (Expr $case) => $this->add('case', $case), $node->conds ?? []), $this->add('way', $node->body)],
            $node instanceof Stmt\Case_ => $this->add('case', $node->cond),
            $node instanceof Expr\ArrowFunction => $this->add('way', $node->expr),
            default => null,
        };
        $kind = match (true) {
            $node instanceof Stmt\Expression => 'expression;',
            $node instanceof Stmt\Return_ => 'return;',
            $node instanceof Stmt\Echo_ => 'echo;',
            $node instanceof Stmt\Break_, $node instanceof Stmt\Continue_ => 'break;',
            $node instanceof Stmt\If_ => 'if;',
            $node instanceof Stmt\Foreach_, $node instanceof Stmt\For_, $node instanceof Stmt\While_, $node instanceof Stmt\Do_ => 'loop;',
            $node instanceof Stmt\Switch_ => 'switch;',
            $node instanceof Stmt\TryCatch => 'try;',
            $node instanceof Stmt\Unset_, $node instanceof Stmt\Global_, $node instanceof Stmt\Static_ => 'other;',
            default => null,
        };
        if ($kind !== null) {
            $this->add($kind, $node);
        }
        return null;
    }
}

$parser = (new PhpParser\ParserFactory())->createForNewestSupportedVersion();
$spent = 0;
foreach (file($argv[2], FILE_IGNORE_NEW_LINES) as $path) {
    $text = file_get_contents($path);
    $started = hrtime(true);
    try {
        $tree = $parser->parse($text);
    } catch (PhpParser\Error $error) {
        echo "F 1 {$path}\n";
        fwrite(STDERR, "{$path}: {$error->getMessage()}\n");
        continue;
    }
    $spent += hrtime(true) - $started;
    echo "F 0 {$path}\n";
    $ranges = new Ranges();
    (new PhpParser\NodeTraverser($ranges))->traverse($tree);
    echo implode("\n", $ranges->found), $ranges->found === [] ? '' : "\n";
}
fprintf(STDERR, "parsed in %.1f s\n", $spent / 1e9);
