<?php
// Rewrites the source files of a project's copy so that running them records
// which statements, branch outcomes and condition vectors were reached.
//
//   php instrument.php <copy> <source directory in it> <manifest.json> [statements]
//
// A probe is one array write under a number. What the numbers mean is in the
// manifest: every obligation lists the numbers any of which proves it.
declare(strict_types=1);

require __DIR__ . '/lib.php';

use PhpParser\Node;
use PhpParser\Node\Expr;
use PhpParser\Node\Stmt;

final class Unsupported extends Exception
{
}

/** One function body: how a hit is written depends on what else is in it. */
final class Scope
{
    public int $hits = 0;
    public int $locals = 0;

    public function __construct(public readonly bool $statements)
    {
    }
}

final class Instrumenter
{
    private static int $next = 1;

    private Edits $edits;
    private Tokens $tokens;
    /** @var list<Scope> */
    private array $scopes = [];
    private SplObjectStorage $probes;
    /** @var array<string, list<array>> */
    private array $found;

    public function __construct(private readonly bool $full)
    {
    }

    /** @return array{string, array} */
    public function file(string $source): array
    {
        $parser = (new PhpParser\ParserFactory())->createForHostVersion();
        $tree = $parser->parse($source);
        $this->tokens = new Tokens($parser->getTokens());
        $this->edits = new Edits();
        $this->scopes = [];
        $this->probes = new SplObjectStorage();
        $this->found = ['statements' => [], 'functions' => [], 'branches' => [], 'decisions' => []];
        $this->statements($tree, $this->scope(false));
        $text = preg_replace_callback(
            "/\x01(\d+):([^\x02]*)\x02/",
            function (array $match): string {
                $scope = $this->scopes[(int) $match[1]];
                return ($scope->statements && $scope->hits > 1 ? '$__s[' : '\SupercovProbe::$h[') . $match[2] . ']=1';
            },
            $this->edits->apply($source),
        );
        // A function whose body has one probe reaches the array directly.
        $text = preg_replace_callback(
            "/\x03(\d+)\x04/",
            fn (array $match): string => $this->scopes[(int) $match[1]]->hits > 1 ? '$__s=&\SupercovProbe::$h;' : '',
            $text,
        );
        return [$text, $this->found];
    }

    private function scope(bool $statements): int
    {
        $this->scopes[] = new Scope($statements);
        return count($this->scopes) - 1;
    }

    private static function key(): int
    {
        return self::$next++;
    }

    /** The code recording a number; its form is settled when the function is done. */
    private function hit(int|string $key, int $scope): string
    {
        ++$this->scopes[$scope]->hits;
        return "\x01{$scope}:{$key}\x02";
    }

    private static function end(Node $node): int
    {
        return $node->getEndFilePos() + 1;
    }

    // Statements.

    private static function executable(Stmt $statement): bool
    {
        return !($statement instanceof Stmt\Nop || $statement instanceof Stmt\Label || $statement instanceof Stmt\Function_
            || $statement instanceof Stmt\ClassLike || $statement instanceof Stmt\Use_ || $statement instanceof Stmt\GroupUse
            || $statement instanceof Stmt\Namespace_ || $statement instanceof Stmt\HaltCompiler
            || $statement instanceof Stmt\InlineHTML || $statement instanceof Stmt\Declare_
            || $statement instanceof Stmt\Block);
    }

    private function probe(Node $node): int
    {
        if (!$this->probes->offsetExists($node)) {
            $this->probes[$node] = self::key();
        }
        return $this->probes[$node];
    }

    /** @param Node[] $statements */
    private function statements(array $statements, int $scope): void
    {
        $count = count($statements);
        foreach (array_values($statements) as $index => $statement) {
            if ($statement instanceof Stmt && self::executable($statement)) {
                $key = $this->probe($statement);
                $this->edits->wrap($statement->getStartFilePos(), self::end($statement), $this->hit($key, $scope) . ';', '');
                $this->found['statements'][] = [
                    'line' => $statement->getStartLine(), 'end' => $statement->getEndLine(),
                    'kind' => (new ReflectionClass($statement))->getShortName(), 'keys' => [$key],
                    'offset' => $statement->getStartFilePos(),
                ];
            }
            $next = $index + 1 < $count ? $statements[$index + 1] : null;
            $this->statement($statement, $scope, $next instanceof Stmt && self::executable($next) ? $next : null);
        }
    }

    private function statement(Node $node, int $scope, ?Stmt $next): void
    {
        switch (true) {
            case $node instanceof Stmt\Namespace_:
            case $node instanceof Stmt\Block:
                $this->statements($node->stmts, $scope);
                return;
            case $node instanceof Stmt\Declare_:
                if ($node->stmts !== null) {
                    throw new Unsupported('declare with a body');
                }
                return;
            case $node instanceof Stmt\Use_:
            case $node instanceof Stmt\GroupUse:
            case $node instanceof Stmt\Const_:
            case $node instanceof Stmt\Static_:
            case $node instanceof Stmt\Global_:
                return;
            case $node instanceof Stmt\Function_:
            case $node instanceof Stmt\ClassLike:
                $this->expression($node, $scope);
                return;
            case $node instanceof Stmt\If_:
                $this->conditional($node, $scope, $next);
                return;
            case $node instanceof Stmt\While_:
                $entered = $this->body($node, $node->stmts, $scope);
                $this->decision($node->cond, 'while', $scope, $entered, null);
                return;
            case $node instanceof Stmt\Do_:
                $this->body($node, $node->stmts, $scope);
                $this->decision($node->cond, 'do', $scope, null, null);
                return;
            case $node instanceof Stmt\For_:
                $entered = $this->body($node, $node->stmts, $scope);
                foreach ([...$node->init, ...$node->loop] as $part) {
                    $this->expression($part, $scope);
                }
                $conditions = $node->cond;
                $last = array_pop($conditions);
                foreach ($conditions as $part) {
                    $this->expression($part, $scope);
                }
                if ($last !== null) {
                    $this->decision($last, 'for', $scope, $entered, null);
                }
                return;
            case $node instanceof Stmt\Foreach_:
                $this->each($node, $scope);
                return;
            case $node instanceof Stmt\Switch_:
                $this->choice($node, $scope);
                return;
            case $node instanceof Stmt\TryCatch:
                $this->statements($node->stmts, $scope);
                foreach ($node->catches as $catch) {
                    $this->statements($catch->stmts, $scope);
                }
                if ($node->finally !== null) {
                    $this->statements($node->finally->stmts, $scope);
                }
                return;
            default:
                $this->children($node, $scope);
        }
    }

    /** Whether control never falls out of the end of these statements. */
    private static function leaves(array $statements): bool
    {
        $last = end($statements);
        while ($last instanceof Stmt\Nop) {
            $last = prev($statements);
        }
        if ($last instanceof Stmt\Return_ || $last instanceof Stmt\Continue_ || $last instanceof Stmt\Break_) {
            return true;
        }
        return $last instanceof Stmt\Expression && ($last->expr instanceof Expr\Throw_ || $last->expr instanceof Expr\Exit_);
    }

    /**
     * The numbers written when a body is entered, giving it braces if it has none.
     *
     * @param Stmt[] $statements
     */
    private function body(Node $node, array $statements, int $scope): int
    {
        $first = $node->getStartTokenPos();
        $open = $node instanceof Stmt\Else_ || $node instanceof Stmt\Do_
            ? $this->tokens->after($first)
            : $this->tokens->afterParentheses($first);
        $text = $this->tokens->text($open);
        if ($text === ':') {
            throw new Unsupported('alternative syntax');
        }
        if ($text === ';') {
            throw new Unsupported('empty statement as a body');
        }
        $real = array_values(array_filter($statements, static fn (Node $statement): bool => !$statement instanceof Stmt\Nop));
        if ($text !== '{') {
            $this->edits->wrap($this->tokens->start($open), self::end($real[0]), '{', '}');
        }
        if ($real !== [] && self::executable($real[0])) {
            $entered = $this->probe($real[0]);
        } else {
            $entered = self::key();
            $this->edits->insert($this->tokens->end($open), $this->hit($entered, $scope) . ';');
        }
        $this->statements($statements, $scope);
        return $entered;
    }

    private function conditional(Stmt\If_ $node, int $scope, ?Stmt $next): void
    {
        /** @var list<Stmt\If_|Stmt\ElseIf_> $parts */
        $parts = [$node, ...$node->elseifs];
        $entered = [];
        foreach ($parts as $part) {
            $entered[] = $this->body($part, $part->stmts, $scope);
        }
        $otherwise = $node->else === null ? null : $this->body($node->else, $node->else->stmts, $scope);
        // When every body leaves, what follows runs only if no condition held.
        $falls = array_filter($parts, static fn (Node $part): bool => !self::leaves($part->stmts)) !== [];
        foreach ($parts as $index => $part) {
            $compound = $this->full && count($this->flat($part->cond)) > 1;
            $refused = null;
            if (!$this->full || $compound) {
                // Its vectors say how it ended.
            } elseif (isset($parts[$index + 1])) {
                $refused = self::key();
                $condition = $parts[$index + 1]->cond;
                $this->edits->wrap($condition->getStartFilePos(), self::end($condition), '((' . $this->hit($refused, $scope) . ')&&(', '))');
            } elseif ($otherwise !== null) {
                $refused = $otherwise;
            } elseif (!$falls && $next !== null) {
                $refused = $this->probe($next);
            } else {
                $refused = self::key();
                $this->edits->wrap($node->getStartFilePos(), self::end($node), '', 'else{' . $this->hit($refused, $scope) . ';}');
            }
            $this->decision($part->cond, $index === 0 ? 'if' : 'elseif', $scope, $entered[$index], $refused);
        }
    }

    private function each(Stmt\Foreach_ $node, int $scope): void
    {
        $entered = $this->body($node, $node->stmts, $scope);
        $this->expression($node->expr, $scope);
        if (!$this->full) {
            return;
        }
        $empty = self::key();
        $flag = '$__z' . $this->scopes[$scope]->locals++;
        $open = $this->tokens->afterParentheses($node->getStartTokenPos());
        $this->edits->wrap($node->getStartFilePos(), self::end($node), "{$flag}=0;", "if(!{$flag})" . $this->hit($empty, $scope) . ';');
        if ($this->tokens->text($open) === '{') {
            $this->edits->insert($this->tokens->end($open), "{$flag}=1;");
        } else {
            $this->edits->wrap($this->tokens->start($open), self::end($node->stmts[0]), "{$flag}=1;", '');
        }
        $this->found['branches'][] = ['line' => $node->getStartLine(), 'kind' => 'foreach', 'outcomes' => ['entered' => [$entered], 'empty' => [$empty]]];
    }

    private function choice(Stmt\Switch_ $node, int $scope): void
    {
        $this->expression($node->cond, $scope);
        $outcomes = [];
        $default = false;
        $falling = false;
        $flag = null;
        foreach ($node->cases as $index => $case) {
            if ($case->cond === null) {
                $default = true;
            } else {
                $this->expression($case->cond, $scope);
            }
            $this->statements($case->stmts, $scope);
            if (!$this->full) {
                continue;
            }
            // Right after the case's colon.
            $token = $case->cond === null ? $case->getStartTokenPos() : $case->cond->getEndTokenPos();
            do {
                $token = $this->tokens->after($token);
            } while ($this->tokens->text($token) !== ':' && $this->tokens->text($token) !== ';');
            $at = $this->tokens->end($token);
            $real = array_values(array_filter($case->stmts, static fn (Node $statement): bool => !$statement instanceof Stmt\Nop));
            if (!$falling && $real !== [] && self::executable($real[0])) {
                $matched = $this->probe($real[0]);
            } else {
                $matched = self::key();
                $this->edits->insert($at, $falling
                    ? "if(!{$flag})" . $this->hit($matched, $scope) . ';'
                    : $this->hit($matched, $scope) . ';');
            }
            if ($falling) {
                $this->edits->insert($at, "{$flag}=0;");
            }
            $outcomes[$case->cond === null ? 'default' : "case {$case->getStartLine()}#{$index}"] = [$matched];
            $falling = !self::leaves($case->stmts) && $index + 1 < count($node->cases);
            if ($falling) {
                $flag ??= '$__w' . $this->scopes[$scope]->locals++;
                $real === []
                    ? $this->edits->insert($at, "{$flag}=1;")
                    : $this->edits->wrap($real[0]->getStartFilePos(), self::end(end($real)), '', "{$flag}=1;");
            }
        }
        if (!$this->full) {
            return;
        }
        if ($flag !== null) {
            $this->edits->wrap($node->getStartFilePos(), self::end($node), "{$flag}=0;", '');
        }
        if (!$default) {
            $last = end($node->cases);
            if ($last !== false && !self::leaves($last->stmts)) {
                $real = array_values(array_filter($last->stmts, static fn (Node $statement): bool => !$statement instanceof Stmt\Nop));
                $real === [] ? throw new Unsupported('switch ending in an empty case')
                    : $this->edits->wrap($real[0]->getStartFilePos(), self::end(end($real)), '', 'break;');
            }
            $none = self::key();
            if ($this->tokens->text($node->getEndTokenPos()) !== '}') {
                throw new Unsupported('alternative syntax');
            }
            $this->edits->insert(self::end($node) - 1, 'default:' . $this->hit($none, $scope) . ';');
            $outcomes['none'] = [$none];
        }
        $this->found['branches'][] = ['line' => $node->getStartLine(), 'kind' => 'switch', 'outcomes' => $outcomes];
    }

    // Functions.

    private function callable(Node\FunctionLike $node, string $name): void
    {
        $statements = $node->getStmts();
        if ($statements === null) {
            return;
        }
        $scope = $this->scope(true);
        $real = array_values(array_filter($statements, static fn (Node $statement): bool => !$statement instanceof Stmt\Nop));
        $open = $real === []
            ? $this->tokens->before($node->getEndTokenPos())
            : $this->tokens->before($real[0]->getStartTokenPos());
        if ($this->tokens->text($open) !== '{') {
            throw new Unsupported('function body without a brace');
        }
        $at = $this->tokens->end($open);
        $this->edits->insert($at, "\x03{$scope}\x04");
        if ($real !== [] && self::executable($real[0])) {
            $entered = $this->probe($real[0]);
        } else {
            $entered = self::key();
            $this->edits->insert($at, $this->hit($entered, $scope) . ';');
        }
        $this->found['functions'][] = ['line' => $node->getStartLine(), 'end' => $node->getEndLine(), 'name' => $name, 'keys' => [$entered], 'offset' => $node->getStartFilePos()];
        $this->statements($statements, $scope);
    }

    private function arrow(Expr\ArrowFunction $node): void
    {
        $scope = $this->scope(false);
        $this->expression($node->expr, $scope);
        if ($node->byRef) {
            throw new Unsupported('arrow function returning a reference');
        }
        $entered = self::key();
        $this->edits->wrap($node->expr->getStartFilePos(), self::end($node->expr), '((' . $this->hit($entered, $scope) . ')?(', '):0)');
        $this->found['functions'][] = ['line' => $node->getStartLine(), 'end' => $node->getEndLine(), 'name' => '{closure}', 'keys' => [$entered], 'offset' => $node->getStartFilePos()];
        $this->found['statements'][] = ['line' => $node->expr->getStartLine(), 'end' => $node->expr->getEndLine(), 'kind' => 'ArrowBody', 'keys' => [$entered], 'offset' => $node->expr->getStartFilePos()];
    }

    // Expressions.

    private function children(Node $node, int $scope): void
    {
        foreach ($node->getSubNodeNames() as $name) {
            $child = $node->{$name};
            foreach (is_array($child) ? $child : [$child] as $part) {
                if ($part instanceof Node) {
                    $this->expression($part, $scope);
                }
            }
        }
    }

    private function expression(Node $node, int $scope): void
    {
        switch (true) {
            case $node instanceof Stmt\ClassMethod:
                $this->callable($node, (string) $node->name);
                return;
            case $node instanceof Stmt\Function_:
                $this->callable($node, (string) $node->name);
                return;
            case $node instanceof Expr\Closure:
                $this->callable($node, '{closure}');
                return;
            case $node instanceof Expr\ArrowFunction:
                $this->arrow($node);
                return;
            // Constant expressions, which cannot record anything.
            case $node instanceof Stmt\Property:
            case $node instanceof Stmt\ClassConst:
            case $node instanceof Stmt\EnumCase:
            case $node instanceof Node\AttributeGroup:
            case $node instanceof Node\Param:
                return;
            case $node instanceof Expr\Ternary:
                $this->ternary($node, $scope);
                return;
            case $node instanceof Expr\BinaryOp\Coalesce:
                $this->expression($node->left, $scope);
                $this->fallback($node->right, 'coalesce', $scope);
                return;
            case $node instanceof Expr\AssignOp\Coalesce:
                $this->expression($node->var, $scope);
                $this->fallback($node->expr, 'coalesce', $scope);
                return;
            case $node instanceof Expr\Match_:
                $this->matching($node, $scope);
                return;
            case $node instanceof Expr\BinaryOp && self::connective($node) !== null:
            case $node instanceof Expr\BooleanNot && count($this->flat($node)) > 1:
                $this->decision($node, 'value', $scope, null, null);
                return;
            default:
                $this->children($node, $scope);
        }
    }

    private function ternary(Expr\Ternary $node, int $scope): void
    {
        if ($node->if === null) {
            $this->expression($node->cond, $scope);
            $this->fallback($node->else, 'elvis', $scope);
            return;
        }
        $this->expression($node->if, $scope);
        $this->expression($node->else, $scope);
        $this->decision($node->cond, 'ternary', $scope, null, null);
    }

    /** The right-hand side of `??`, `??=` and `?:`, which runs only when needed. */
    private function fallback(Expr $node, string $kind, int $scope): void
    {
        $this->expression($node, $scope);
        if (!$this->full) {
            return;
        }
        $key = self::key();
        $this->edits->wrap($node->getStartFilePos(), self::end($node), '((' . $this->hit($key, $scope) . ')?(', '):0)');
        $this->found['branches'][] = ['line' => $node->getStartLine(), 'kind' => $kind, 'outcomes' => ['right' => [$key]]];
    }

    private function matching(Expr\Match_ $node, int $scope): void
    {
        $this->expression($node->cond, $scope);
        $outcomes = [];
        foreach ($node->arms as $index => $arm) {
            foreach ($arm->conds ?? [] as $condition) {
                $this->expression($condition, $scope);
            }
            $this->expression($arm->body, $scope);
            if ($this->full) {
                $key = self::key();
                $this->edits->wrap($arm->body->getStartFilePos(), self::end($arm->body), '((' . $this->hit($key, $scope) . ')?(', '):0)');
                $outcomes[$arm->conds === null ? 'default' : "arm {$arm->getStartLine()}#{$index}"] = [$key];
            }
        }
        if ($this->full) {
            $this->found['branches'][] = ['line' => $node->getStartLine(), 'kind' => 'match', 'outcomes' => $outcomes];
        }
    }

    // Decisions.

    private static function connective(Node $node): ?string
    {
        return match (true) {
            $node instanceof Expr\BinaryOp\BooleanAnd, $node instanceof Expr\BinaryOp\LogicalAnd => 'and',
            $node instanceof Expr\BinaryOp\BooleanOr, $node instanceof Expr\BinaryOp\LogicalOr => 'or',
            default => null,
        };
    }

    /** @return list<Expr> The conditions of a decision, in the order they are evaluated. */
    private function flat(Expr $node): array
    {
        if (self::connective($node) !== null) {
            return [...$this->flat($node->left), ...$this->flat($node->right)];
        }
        return $node instanceof Expr\BooleanNot ? $this->flat($node->expr) : [$node];
    }

    /**
     * What each condition's two values lead to: another condition's index, or
     * the decision's outcome.
     *
     * @param array<int, array{int|bool, int|bool}> $links
     */
    private function link(Expr $node, int|bool $true, int|bool $false, int &$index, array &$links): void
    {
        $connective = self::connective($node);
        if ($connective !== null) {
            $right = $index + count($this->flat($node->left));
            $connective === 'and'
                ? $this->link($node->left, $right, $false, $index, $links)
                : $this->link($node->left, $true, $right, $index, $links);
            $this->link($node->right, $true, $false, $index, $links);
        } elseif ($node instanceof Expr\BooleanNot) {
            $this->link($node->expr, $false, $true, $index, $links);
        } else {
            $links[$index++] = [$true, $false];
        }
    }

    /**
     * @param int|null $entered a number written exactly when the decision held
     * @param int|null $refused a number written exactly when it did not
     */
    private function decision(Expr $node, string $kind, int $scope, ?int $entered, ?int $refused): void
    {
        $conditions = $this->flat($node);
        foreach ($conditions as $condition) {
            $this->expression($condition, $scope);
        }
        if (!$this->full) {
            return;
        }
        $lines = array_map(static fn (Expr $condition): int => $condition->getStartLine(), $conditions);
        if (count($conditions) === 1) {
            $true = $entered === null ? $this->hit($entered = self::key(), $scope) : null;
            $false = $refused === null ? $this->hit($refused = self::key(), $scope) : null;
            $after = self::outcome($true, $false);
            if ($after !== null) {
                $this->edits->wrap($node->getStartFilePos(), self::end($node), '((', $after);
            }
            $links = $this->links($node);
            $this->found['decisions'][] = [
                'line' => $node->getStartLine(), 'kind' => $kind, 'conditions' => $lines, 'offset' => $node->getStartFilePos(),
                'true' => [$entered], 'false' => [$refused],
                'vectors' => [['T', $links[0][0], $links[0][0] ? $entered : $refused], ['F', $links[0][1], $links[0][1] ? $entered : $refused]],
                'links' => $links,
            ];
            return;
        }
        $links = $this->links($node);
        $ways = array_fill(0, count($conditions), 0);
        $ways[0] = 1;
        foreach ($links as $index => $link) {
            foreach ($link as $to) {
                if (is_int($to)) {
                    $ways[$to] += $ways[$index];
                }
            }
        }
        $vectors = [];
        $outcomes = ['true' => [], 'false' => []];
        if (max($ways) === 1) {
            // A condition's value names everything evaluated before it.
            $keys = [];
            $this->paths($links, 0, str_repeat('-', count($conditions)), function (string $vector, bool $outcome, int $index, int $side) use (&$keys, &$vectors, &$outcomes): void {
                $key = self::key();
                $keys[$index][$side] = $key;
                $vectors[] = [$vector, $outcome, $key];
                $outcomes[$outcome ? 'true' : 'false'][] = $key;
            });
            foreach ($conditions as $index => $condition) {
                $true = isset($keys[$index][0]) ? $this->hit($keys[$index][0], $scope) : null;
                $false = isset($keys[$index][1]) ? $this->hit($keys[$index][1], $scope) : null;
                $after = self::outcome($true, $false);
                if ($after !== null) {
                    $this->edits->wrap($condition->getStartFilePos(), self::end($condition), '((', $after);
                }
            }
        } else {
            // The same condition is reached with different values before it, so
            // the values are added up as digits of a number in base three.
            $base = self::$next;
            self::$next += 3 ** count($conditions);
            $local = '$__d' . $this->scopes[$scope]->locals++;
            $this->paths($links, 0, str_repeat('-', count($conditions)), function (string $vector, bool $outcome) use (&$vectors, &$outcomes, $base): void {
                $code = 0;
                foreach (str_split($vector) as $index => $value) {
                    $code += match ($value) { 'T' => 1, 'F' => 2, '-' => 0 } * 3 ** $index;
                }
                $vectors[] = [$vector, $outcome, $base + $code];
                $outcomes[$outcome ? 'true' : 'false'][] = $base + $code;
            });
            foreach ($conditions as $index => $condition) {
                $side = function (int $digit) use ($links, $index, $base, $local, $scope): string {
                    $value = $digit * 3 ** $index;
                    if (is_int($links[$index][$digit - 1])) {
                        return $index === 0 ? "{$local}={$value}" : "{$local}+={$value}";
                    }
                    return $this->hit($index === 0 ? $base + $value : ($base + $value) . "+{$local}", $scope);
                };
                $this->edits->wrap($condition->getStartFilePos(), self::end($condition), '((', ')?(' . $side(1) . '):!(' . $side(2) . '))');
            }
        }
        $this->found['decisions'][] = [
            'line' => $node->getStartLine(), 'kind' => $kind, 'conditions' => $lines, 'offset' => $node->getStartFilePos(),
            'true' => $outcomes['true'], 'false' => $outcomes['false'], 'vectors' => $vectors, 'links' => $links,
        ];
    }

    /** What follows a condition to record its value and still have it. */
    private static function outcome(?string $true, ?string $false): ?string
    {
        return match (true) {
            $true !== null && $false !== null => ")?({$true}):!({$false}))",
            $true !== null => ")&&({$true}))",
            $false !== null => ")||!({$false}))",
            default => null,
        };
    }

    private function links(Expr $node): array
    {
        $index = 0;
        $links = [];
        $this->link($node, true, false, $index, $links);
        ksort($links);
        return $links;
    }

    /** Every way through a decision, with the condition and value that ended it. */
    private function paths(array $links, int $index, string $vector, Closure $each): void
    {
        foreach ($links[$index] as $side => $to) {
            $vector[$index] = $side === 0 ? 'T' : 'F';
            is_int($to) ? $this->paths($links, $to, $vector, $each) : $each($vector, $to, $index, $side);
        }
    }
}

if (realpath($argv[0]) === __FILE__) {
    [, $copy, $directory, $manifest] = $argv;
    $instrumenter = new Instrumenter(($argv[4] ?? 'full') === 'full');
    $files = [];
    $started = hrtime(true);
    foreach (php_files("{$copy}/{$directory}") as $path) {
        $source = file_get_contents($path);
        try {
            [$text, $found] = $instrumenter->file($source);
        } catch (Unsupported $limit) {
            fwrite(STDERR, "not measured: {$path}: {$limit->getMessage()}\n");
            continue;
        }
        write_file($path, $text);
        $files[substr($path, strlen($copy) + 1)] = $found;
    }
    file_put_contents($manifest, json_encode($files, JSON_THROW_ON_ERROR));
    $count = fn (string $what): int => array_sum(array_map(fn (array $file): int => count($file[$what]), $files));
    printf(
        "%d files, %d statements, %d functions, %d branch points, %d decisions, %.0f ms\n",
        count($files), $count('statements'), $count('functions'), $count('branches'), $count('decisions'),
        (hrtime(true) - $started) / 1e6,
    );
}
