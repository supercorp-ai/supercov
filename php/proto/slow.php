<?php
// A second, slow and independent way to record what each compound decision's
// conditions were, to check the prototype's MC/DC data: it rewrites the syntax
// tree instead of the text, and calls a function for every condition.
//
//   php slow.php <copy> <source directory> <table.json>
declare(strict_types=1);

require __DIR__ . '/lib.php';

use PhpParser\Node;
use PhpParser\Node\Expr;
use PhpParser\Node\Stmt;

final class Slow
{
    private int $next = 1;
    /** @var list<array{string, int, int, int}> file, offset, first number, conditions */
    public array $table = [];
    private string $file = '';

    public function file(string $path, string $relative): string
    {
        $this->file = $relative;
        $tree = (new PhpParser\ParserFactory())->createForHostVersion()->parse(file_get_contents($path));
        $this->all($tree);
        return (new PhpParser\PrettyPrinter\Standard())->prettyPrintFile($tree);
    }

    private function all(array &$nodes): void
    {
        foreach ($nodes as &$node) {
            if ($node instanceof Node) {
                $node = $this->rewrite($node);
            } elseif (is_array($node)) {
                $this->all($node);
            }
        }
    }

    private static function isConnective(Node $node): bool
    {
        return $node instanceof Expr\BinaryOp\BooleanAnd || $node instanceof Expr\BinaryOp\BooleanOr
            || $node instanceof Expr\BinaryOp\LogicalAnd || $node instanceof Expr\BinaryOp\LogicalOr;
    }

    private static function count(Node $node): int
    {
        return match (true) {
            self::isConnective($node) => self::count($node->left) + self::count($node->right),
            $node instanceof Expr\BooleanNot => self::count($node->expr),
            default => 1,
        };
    }

    private function rewrite(Node $node): Node
    {
        // Values PHP works out before the program runs cannot hold a call.
        if ($node instanceof Node\Param || $node instanceof Node\PropertyItem || $node instanceof Node\Const_ || $node instanceof Node\AttributeGroup
            || $node instanceof Node\StaticVar || $node instanceof Stmt\EnumCase) {
            return $node;
        }
        if ((self::isConnective($node) || $node instanceof Expr\BooleanNot) && ($count = self::count($node)) > 1) {
            $first = $this->next;
            $this->next += 2 * 3 ** $count;
            $this->table[] = [$this->file, $node->getStartFilePos(), $first, $count];
            $index = 0;
            return self::call('d', self::call('open', self::number($first), self::number($count)), $this->conditions($node, $first, $index));
        }
        foreach ($node->getSubNodeNames() as $name) {
            if ($node->{$name} instanceof Node) {
                $node->{$name} = $this->rewrite($node->{$name});
            } elseif (is_array($node->{$name})) {
                $this->all($node->{$name});
            }
        }
        return $node;
    }

    private function conditions(Expr $node, int $first, int &$index): Expr
    {
        if (self::isConnective($node)) {
            $node->left = $this->conditions($node->left, $first, $index);
            $node->right = $this->conditions($node->right, $first, $index);
            return $node;
        }
        if ($node instanceof Expr\BooleanNot) {
            $node->expr = $this->conditions($node->expr, $first, $index);
            return $node;
        }
        $at = $index++;
        return self::call('c', self::number($first), self::number($at), $this->rewrite($node));
    }

    private static function number(int $value): Expr
    {
        return new Node\Scalar\Int_($value);
    }

    private static function call(string $name, Expr ...$arguments): Expr
    {
        return new Expr\StaticCall(new Node\Name\FullyQualified('SupercovSlow'), $name, array_map(static fn (Expr $value): Node\Arg => new Node\Arg($value), $arguments));
    }
}

[, $copy, $source, $out] = $argv;
$slow = new Slow();
foreach (php_files("{$copy}/{$source}") as $path) {
    write_file($path, $slow->file($path, substr($path, strlen($copy) + 1)));
}
file_put_contents($out, json_encode($slow->table, JSON_THROW_ON_ERROR));
echo count($slow->table), " compound decisions\n";
