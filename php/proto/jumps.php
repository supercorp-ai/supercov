<?php
// The conditional jumps of every function in the order PHP compiles them, each
// tied to what the manifest says it decides. Only for comparing with Xdebug.
//
//   php jumps.php <directory> <out.json>
declare(strict_types=1);

require __DIR__ . '/lib.php';

use PhpParser\Node;
use PhpParser\Node\Expr;
use PhpParser\Node\Stmt;

final class Jumps
{
    /** @var list<array> */
    public array $functions = [];
    /** @var list<array> */
    private array $sites = [];

    public function function(string $name, Node $node, ?array $statements, ?Expr $expression = null): void
    {
        $outer = $this->sites;
        $this->sites = [];
        if ($expression !== null) {
            $this->walk($expression);
        }
        foreach ($statements ?? [] as $statement) {
            $this->walk($statement);
        }
        $this->functions[] = ['name' => $name, 'line' => $node->getStartLine(), 'end' => $node->getEndLine(), 'sites' => $this->sites];
        $this->sites = $outer;
    }

    private function site(string $op, string $kind, Node $node, array $more = []): void
    {
        $this->sites[] = ['op' => $op, 'kind' => $kind, 'line' => $node->getStartLine(), 'offset' => $node->getStartFilePos()] + $more;
    }

    private static function connective(Node $node): ?string
    {
        return match (true) {
            $node instanceof Expr\BinaryOp\BooleanAnd, $node instanceof Expr\BinaryOp\LogicalAnd => 'and',
            $node instanceof Expr\BinaryOp\BooleanOr, $node instanceof Expr\BinaryOp\LogicalOr => 'or',
            default => null,
        };
    }

    private function count(Expr $node): int
    {
        return match (true) {
            self::connective($node) !== null => $this->count($node->left) + $this->count($node->right),
            $node instanceof Expr\BooleanNot => $this->count($node->expr),
            default => 1,
        };
    }

    /** The jumps of a decision's own connectives, then those inside its conditions. */
    private function decision(Expr $node, Expr $whole, int &$index): void
    {
        $connective = self::connective($node);
        if ($connective !== null) {
            $first = $index;
            $this->decision($node->left, $whole, $index);
            $this->site($connective === 'and' ? 'JMPZ_EX' : 'JMPNZ_EX', 'logic', $whole, ['left' => range($first, $index - 1), 'right' => $index]);
            $this->decision($node->right, $whole, $index);
        } elseif ($node instanceof Expr\BooleanNot) {
            $this->decision($node->expr, $whole, $index);
        } else {
            $this->walk($node);
            ++$index;
        }
    }

    private function condition(Expr $node, string $op): void
    {
        $index = 0;
        $this->decision($node, $node, $index);
        $this->site($op, 'outcome', $node);
    }

    private function all(array $nodes): void
    {
        foreach ($nodes as $node) {
            if ($node instanceof Node) {
                $this->walk($node);
            }
        }
    }

    private function walk(Node $node): void
    {
        switch (true) {
            case $node instanceof Stmt\ClassLike:
                foreach ($node->stmts as $member) {
                    if ($member instanceof Stmt\ClassMethod && $member->stmts !== null) {
                        $this->function((string) $member->name, $member, $member->stmts);
                    }
                }
                return;
            case $node instanceof Expr\New_ && $node->class instanceof Stmt\Class_:
                $this->walk($node->class);
                $this->all($node->args);
                return;
            case $node instanceof Stmt\Function_:
                $this->function((string) $node->name, $node, $node->stmts);
                return;
            case $node instanceof Expr\Closure:
                $this->function('{closure}', $node, $node->stmts);
                return;
            case $node instanceof Expr\ArrowFunction:
                $this->function('{closure}', $node, null, $node->expr);
                return;
            case $node instanceof Stmt\Property:
            case $node instanceof Stmt\ClassConst:
            case $node instanceof Node\Param:
            case $node instanceof Node\AttributeGroup:
                return;
            case $node instanceof Stmt\If_:
                $this->condition($node->cond, 'JMPZ');
                $this->all($node->stmts);
                foreach ($node->elseifs as $other) {
                    $this->condition($other->cond, 'JMPZ');
                    $this->all($other->stmts);
                }
                $this->all($node->else->stmts ?? []);
                return;
            case $node instanceof Stmt\While_:
                $this->all($node->stmts);
                $this->condition($node->cond, 'JMPNZ');
                return;
            case $node instanceof Stmt\Do_:
                $this->all($node->stmts);
                $this->condition($node->cond, 'JMPNZ');
                return;
            case $node instanceof Stmt\For_:
                $this->all($node->init);
                $this->all($node->stmts);
                $this->all($node->loop);
                $conditions = $node->cond;
                $last = array_pop($conditions);
                $this->all($conditions);
                if ($last !== null) {
                    $this->condition($last, 'JMPNZ');
                }
                return;
            case $node instanceof Stmt\Foreach_:
                $this->walk($node->expr);
                $this->site('FE_RESET', 'reset', $node);
                $this->site('FE_FETCH', 'foreach', $node);
                $this->all($node->stmts);
                return;
            case $node instanceof Stmt\Switch_:
                $this->walk($node->cond);
                foreach ($node->cases as $index => $case) {
                    if ($case->cond !== null) {
                        $this->walk($case->cond);
                        $this->site('JMPNZ', 'case', $node, ['case' => "case {$case->getStartLine()}#{$index}"]);
                    }
                }
                foreach ($node->cases as $case) {
                    $this->all($case->stmts);
                }
                return;
            case $node instanceof Expr\Match_:
                $this->walk($node->cond);
                foreach ($node->arms as $index => $arm) {
                    foreach ($arm->conds ?? [] as $condition) {
                        $this->walk($condition);
                        $this->site('JMPNZ', 'arm', $node, ['case' => "arm {$arm->getStartLine()}#{$index}", 'several' => count($arm->conds)]);
                    }
                }
                foreach ($node->arms as $arm) {
                    $this->walk($arm->body);
                }
                return;
            case $node instanceof Expr\Isset_ && count($node->vars) > 1:
                // Compiled like `isset($a) && isset($b)`.
                foreach ($node->vars as $index => $variable) {
                    $this->walk($variable);
                    if ($index + 1 < count($node->vars)) {
                        $this->site('JMPZ_EX', 'isset', $node);
                    }
                }
                return;
            case $node instanceof Expr\Ternary && $node->if !== null:
                $this->condition($node->cond, 'JMPZ');
                $this->walk($node->if);
                $this->walk($node->else);
                return;
            case $node instanceof Expr && (self::connective($node) !== null || $node instanceof Expr\BooleanNot && $this->count($node) > 1):
                $index = 0;
                $this->decision($node, $node, $index);
                return;
            default:
                foreach ($node->getSubNodeNames() as $name) {
                    $child = $node->{$name};
                    $this->all(is_array($child) ? $child : [$child]);
                }
        }
    }

    public function file(array $tree): void
    {
        $this->sites = [];
        $this->all($tree);
        $this->functions[] = ['name' => '{main}', 'line' => 1, 'end' => 0, 'sites' => $this->sites];
    }
}

[, $directory, $out] = $argv;
$files = [];
foreach (php_files($directory) as $path) {
    $jumps = new Jumps();
    $jumps->file((new PhpParser\ParserFactory())->createForHostVersion()->parse(file_get_contents($path)));
    $files[substr($path, strlen($directory) + 1)] = $jumps->functions;
}
file_put_contents($out, json_encode($files, JSON_THROW_ON_ERROR));
