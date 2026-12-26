<?php
// Compiles every mutant Infection would make into one copy of the source, each
// behind a number checked at run time.
//
//   php mutate.php <project> <source directory> <copy> <mutants.json> [file filter]
//
// The mutants are Infection's own: its classes find them, so both tools judge
// the same ones under the same ids. What a switch cannot express (a method's
// visibility, a default value) becomes a file of its own, loaded instead of the
// original in the one process that tests it.
declare(strict_types=1);

require getenv('INFECTION') . '/vendor/autoload.php';
require __DIR__ . '/lib.php';

use Infection\Logger\MutationGeneration\PsrMutationGenerationDiagnosticLogger;
use Infection\Mutator\MutatorFactory;
use Infection\Mutator\MutatorResolver;
use Infection\Mutator\NodeMutationGenerator;
use Infection\PhpParser\NodeTraverserFactory;
use Infection\Source\MatcherLine\NullSourceLineMatcher;
use Infection\TestFramework\Tracing\Trace\EmptyTrace;
use Infection\TestFramework\Tracing\Trace\LineRangeCalculator;
use PhpParser\Node;
use PhpParser\Node\Expr;
use PhpParser\Node\Stmt;
use PhpParser\NodeTraverser;
use PhpParser\NodeVisitorAbstract;

/** Prints code on one line, so a mutant never moves the lines after it. */
final class OneLine extends PhpParser\PrettyPrinter\Standard
{
    protected function resetState(): void
    {
        parent::resetState();
        $this->nl = ' ';
    }

    protected function setIndentLevel(int $level): void
    {
        $this->indentLevel = $level;
        $this->nl = ' ';
    }

    protected function indent(): void
    {
        $this->indentLevel += 4;
    }

    protected function outdent(): void
    {
        $this->indentLevel -= 4;
    }

    protected function pComments(array $comments): string
    {
        return '';
    }

    protected function pSingleQuotedString(string $string): string
    {
        return strpbrk($string, "\r\n") === false ? parent::pSingleQuotedString($string) : '"' . $this->escapeString($string, '"') . '"';
    }

    protected function pScalar_String(Node\Scalar\String_ $node): string
    {
        return $this->pSingleQuotedString($node->value);
    }

    protected function pScalar_InterpolatedString(Node\Scalar\InterpolatedString $node): string
    {
        return '"' . $this->pEncapsList($node->parts, '"') . '"';
    }

    /** @param int|Node|Node[] $code */
    public function code(int|Node|array $code): string
    {
        $text = match (true) {
            is_int($code) => '',
            $code instanceof Expr => $this->prettyPrintExpr($code),
            default => $this->prettyPrint(is_array($code) ? $code : [$code]),
        };
        if (strpbrk($text, "\r\n") !== false) {
            throw new LogicException("a mutant over several lines: {$text}");
        }
        return trim($text);
    }
}

final class Compiler
{
    private int $next = 1;
    private OneLine $printer;
    /** @var array<string, Infection\Mutator\Mutator<Node>> */
    private array $mutators;
    private NodeTraverserFactory $traversers;
    /** @var list<array> */
    public array $mutants = [];
    /** @var array<int, Infection\Mutation\Mutation> the mutants by number, for exact.php */
    public array $made = [];

    public function __construct()
    {
        $this->printer = new OneLine(['phpVersion' => PhpParser\PhpVersion::getHostVersion()]);
        $this->mutators = (new MutatorFactory())->create((new MutatorResolver())->resolve(['@default' => true]), false);
        $this->traversers = new NodeTraverserFactory(
            new NullSourceLineMatcher(), new LineRangeCalculator(), false,
            new PsrMutationGenerationDiagnosticLogger(new Psr\Log\NullLogger(), false), array_keys($this->mutators), [],
        );
    }

    /** @return array{string, array<int, string>} the source with every switch, and the files of their own */
    public function file(string $path, string $relative): array
    {
        $source = file_get_contents($path);
        $parser = (new PhpParser\ParserFactory())->createForHostVersion();
        $tree = $parser->parse($source);
        $tokens = $parser->getTokens();
        $info = new SplFileInfo($path);
        $this->traversers->createEnrichmentTraverser($info, new EmptyTrace($info))->traverse($tree);
        $generator = new NodeMutationGenerator($this->mutators, $info->getRealPath(), $tree, $tokens, $source);
        $collector = new class($generator) extends NodeVisitorAbstract {
            /** @var list<array{Node, Infection\Mutation\Mutation}> */
            public array $found = [];
            /** @var list<string> */
            public array $classes = [];

            public function __construct(private readonly NodeMutationGenerator $generator)
            {
            }

            public function leaveNode(Node $node): null
            {
                foreach ($this->generator->generate($node) as $mutation) {
                    $this->found[] = [$node, $mutation];
                }
                if ($node instanceof Stmt\ClassLike && isset($node->namespacedName)) {
                    $this->classes[] = $node->namespacedName->toString();
                }
                return null;
            }
        };
        (new NodeTraverser($collector))->traverse($tree);

        $sites = new SplObjectStorage();
        $own = [];
        foreach ($collector->found as [$node, $mutation]) {
            $mutant = [
                'id' => $mutation->getHash(), 'file' => $relative, 'mutator' => $mutation->getMutatorName(),
                'line' => $node->getStartLine(), 'start' => $node->getStartFilePos(), 'end' => $node->getEndFilePos() + 1,
                'inside' => $this->inside($node), 'classes' => $collector->classes,
            ];
            $placed = $this->place($node, $mutation->getMutatedNode()->unwrap());
            if ($placed === null) {
                $own[] = [$mutant, $node, $mutation];
                continue;
            }
            [$site, $code] = $placed;
            $list = $sites->offsetExists($site) ? $sites[$site] : [];
            $list[] = [$mutant, $code, $mutation];
            $sites[$site] = $list;
        }
        // Outer sites first, so their switches are put around the inner ones.
        $order = [];
        foreach ($sites as $site) {
            $order[] = $site;
        }
        usort($order, static fn (Node $a, Node $b): int => [$a->getStartFilePos(), -$a->getEndFilePos()] <=> [$b->getStartFilePos(), -$b->getEndFilePos()]);
        $edits = new Edits();
        $locals = new SplObjectStorage();
        foreach ($order as $site) {
            $list = $sites[$site];
            $first = $this->next;
            $codes = [];
            foreach ($list as [$mutant, $code, $mutation]) {
                $this->made[$this->next] = $mutation;
                $this->mutants[] = ['n' => $this->next] + $mutant + ['kind' => 'switch'];
                $codes[$this->next++] = $this->printer->code($code);
            }
            $function = self::functionOf($site);
            $number = '\SupercovProbe::$m';
            if ($function !== null && !$function instanceof Expr\ArrowFunction) {
                $number = '$__m';
                $locals[$function] = true;
            }
            [$before, $after] = $site instanceof Expr
                ? self::expression($number, $first, $codes)
                : self::statement($number, $first, $codes);
            $edits->wrap($site->getStartFilePos(), $site->getEndFilePos() + 1, $before, $after);
        }
        $help = new Tokens($tokens);
        foreach ($locals as $function) {
            $real = array_values(array_filter($function->getStmts(), static fn (Node $statement): bool => !$statement instanceof Stmt\Nop));
            $edits->insert($help->end($help->before($real[0]->getStartTokenPos())), '$__m=\SupercovProbe::$m;');
        }
        $this->loops($tree, $help, $edits);
        $files = [];
        foreach ($own as [$mutant, $node, $mutation]) {
            $this->made[$this->next] = $mutation;
            $this->mutants[] = ['n' => $this->next] + $mutant + ['kind' => 'file'];
            $files[$this->next++] = $this->rewritten($source, $node, $mutation->getMutatedNode()->unwrap(), $help);
        }
        return [$edits->apply($source), $files];
    }

    /** @param array<int, string> $codes */
    private static function expression(string $number, int $first, array $codes): array
    {
        if (count($codes) < 3) {
            $before = '';
            foreach ($codes as $n => $code) {
                $before .= "({$number}==={$n}?({$code}):";
            }
            return [$before . '(', ')' . str_repeat(')', count($codes))];
        }
        $last = $first + count($codes) - 1;
        $arms = implode('', array_map(static fn (int $n, string $code): string => "{$n}=>({$code}),", array_keys($codes), $codes));
        return ["({$number}>={$first}&&{$number}<={$last}?match({$number}){{$arms}}:(", '))'];
    }

    /** @param array<int, string> $codes */
    private static function statement(string $number, int $first, array $codes): array
    {
        $before = '';
        foreach ($codes as $n => $code) {
            $before .= ($before === '' ? '' : 'else') . "if({$number}==={$n}){{$code}}";
        }
        if (count($codes) < 3) {
            return ["{{$before}else{", '}}'];
        }
        $last = $first + count($codes) - 1;
        return ["{if({$number}>={$first}&&{$number}<={$last}){{$before}}else{", '}}'];
    }

    // Where a mutant's switch goes.

    /**
     * The smallest statement or expression a switch can stand for, and its mutated form.
     *
     * @param int|Node|Node[] $mutated
     * @return array{Node, int|Node|Node[]}|null
     */
    private function place(Node $node, int|Node|array $mutated): ?array
    {
        while ($mutated instanceof Node && ($narrower = self::narrower($node, $mutated)) !== null) {
            [$node, $mutated] = $narrower;
        }
        while (!self::switchable($node, $mutated)) {
            $parent = $node->getAttribute('parent');
            if ($parent === null || $parent instanceof Node\FunctionLike && !$parent instanceof Expr || $parent instanceof Stmt\ClassLike
                || $parent instanceof Node\Param || $parent instanceof Stmt\Static_ || $parent instanceof Node\AttributeGroup) {
                return null;
            }
            $mutated = self::with($parent, $node, $mutated);
            $node = $parent;
            if (self::spoils($node, $mutated)) {
                return null;
            }
        }
        return self::spoils($node, $mutated) ? null : [$node, $mutated];
    }

    /** Whether PHP warns about this or refuses it when the file is loaded, whichever mutant is on. */
    private static function spoils(Node $node, int|Node|array $mutated): bool
    {
        if (!$mutated instanceof Stmt\Break_ && !$mutated instanceof Stmt\Continue_) {
            return false;
        }
        $loops = self::loopsOf($node);
        $levels = $mutated->num instanceof Node\Scalar\Int_ ? $mutated->num->value : 1;
        return $levels < 1 || $levels > count($loops) || $mutated instanceof Stmt\Continue_ && $loops[$levels - 1] instanceof Stmt\Switch_;
    }

    /** The one child in which two nodes differ, if there is just one. */
    private static function narrower(Node $node, Node $mutated): ?array
    {
        if ($node::class !== $mutated::class) {
            return null;
        }
        $found = null;
        foreach ($node->getSubNodeNames() as $name) {
            $a = $node->{$name};
            $b = $mutated->{$name};
            if ($a === $b) {
                continue;
            }
            if ($found !== null) {
                return null;
            }
            if (is_array($a) && is_array($b) && count($a) === count($b)) {
                $changed = array_filter(array_keys($a), static fn (int|string $key): bool => ($b[$key] ?? null) !== $a[$key]);
                if (count($changed) !== 1) {
                    return null;
                }
                [$a, $b] = [$a[reset($changed)], $b[reset($changed)] ?? null];
            }
            if (!$a instanceof Expr || !$b instanceof Expr || !self::switchable($a, $b)) {
                return null;
            }
            $found = [$a, $b];
        }
        return $found;
    }

    /** A copy of a node with one child replaced, removed or turned into several. */
    private static function with(Node $parent, Node $child, int|Node|array $mutated): Node
    {
        $copy = clone $parent;
        foreach ($copy->getSubNodeNames() as $name) {
            if ($copy->{$name} === $child) {
                $copy->{$name} = is_int($mutated) ? null : $mutated;
                return $copy;
            }
            if (is_array($copy->{$name}) && ($at = array_search($child, $copy->{$name}, true)) !== false) {
                $list = $copy->{$name};
                array_splice($list, $at, 1, is_int($mutated) ? [] : (is_array($mutated) ? $mutated : [$mutated]));
                $copy->{$name} = $list;
                return $copy;
            }
        }
        throw new LogicException('not a child');
    }

    private static function functionOf(Node $node): ?Node\FunctionLike
    {
        for ($up = $node->getAttribute('parent'); $up !== null; $up = $up->getAttribute('parent')) {
            if ($up instanceof Node\FunctionLike) {
                return $up;
            }
        }
        return null;
    }

    private static function switchable(Node $node, int|Node|array $mutated): bool
    {
        $parent = $node->getAttribute('parent');
        if ($node instanceof Stmt) {
            return !$node instanceof Stmt\ElseIf_ && !$node instanceof Stmt\Else_ && !$node instanceof Stmt\Case_
                && !$node instanceof Stmt\Catch_ && !$node instanceof Stmt\Finally_ && !$node instanceof Stmt\ClassMethod
                && !$node instanceof Stmt\ClassLike && !$node instanceof Stmt\Static_ && $parent !== null && !$parent instanceof Stmt\ClassLike;
        }
        if (!$node instanceof Expr || !$mutated instanceof Expr) {
            return false;
        }
        for ($up = $node; $up !== null && !$up instanceof Stmt && !($up !== $node && $up instanceof Node\FunctionLike); $up = $up->getAttribute('parent')) {
            $above = $up->getAttribute('parent');
            // Text with values in it does not take every expression.
            if ($above instanceof Node\Scalar\InterpolatedString || $above instanceof Expr\ShellExec) {
                return false;
            }
            if ($above instanceof Node\Param || $above instanceof Node\StaticVar || $above instanceof Node\AttributeGroup
                || $above instanceof Stmt\Property || $above instanceof Stmt\ClassConst || $above instanceof Node\Const_) {
                return false;
            }
        }
        return match (true) {
            $parent instanceof Expr\Assign, $parent instanceof Expr\AssignOp => $parent->var !== $node,
            $parent instanceof Expr\AssignRef, $parent instanceof Stmt\Unset_, $parent instanceof Expr\Isset_, $parent instanceof Expr\Empty_,
            $parent instanceof Expr\PreInc, $parent instanceof Expr\PreDec, $parent instanceof Expr\PostInc, $parent instanceof Expr\PostDec => false,
            $parent instanceof Expr\BinaryOp\Coalesce => $parent->left !== $node,
            $parent instanceof Stmt\Foreach_ => $parent->expr === $node && !$parent->byRef,
            $parent instanceof Stmt\Return_ => !(self::functionOf($parent)?->returnsByRef() ?? false),
            $parent instanceof Node\ArrayItem => !$parent->byRef,
            $parent instanceof Expr\List_, $parent instanceof Stmt\Break_, $parent instanceof Stmt\Continue_ => false,
            // A chain that is only looked at, or written through, stays one.
            ($parent instanceof Expr\ArrayDimFetch || $parent instanceof Expr\PropertyFetch || $parent instanceof Expr\NullsafePropertyFetch)
                && $parent->var === $node => !($node instanceof Expr\Variable || $node instanceof Expr\ArrayDimFetch
                    || $node instanceof Expr\PropertyFetch || $node instanceof Expr\NullsafePropertyFetch || $node instanceof Expr\StaticPropertyFetch),
            default => true,
        };
    }

    /**
     * The loops and switches a `break` here can leave, innermost first.
     *
     * @return list<Node>
     */
    private static function loopsOf(Node $node): array
    {
        $loops = [];
        for ($up = $node->getAttribute('parent'); $up !== null && !$up instanceof Node\FunctionLike; $up = $up->getAttribute('parent')) {
            if ($up instanceof Stmt\For_ || $up instanceof Stmt\Foreach_ || $up instanceof Stmt\While_ || $up instanceof Stmt\Do_ || $up instanceof Stmt\Switch_) {
                $loops[] = $up;
            }
        }
        return $loops;
    }

    /**
     * Where the statements and functions around a node start, innermost first,
     * which is how the coverage run's manifest names them.
     *
     * @return list<int>
     */
    private function inside(Node $node): array
    {
        $inside = [];
        for ($up = $node; $up !== null; $up = $up->getAttribute('parent')) {
            if ($up instanceof Stmt && !$up instanceof Stmt\ClassLike || $up instanceof Node\FunctionLike) {
                $inside[] = $up->getStartFilePos();
            }
            if ($up instanceof Expr\ArrowFunction) {
                array_splice($inside, -1, 0, [$up->expr->getStartFilePos()]);
            }
            if ($up instanceof Stmt\ClassMethod) {
                break;
            }
        }
        return $inside;
    }

    /** A turn of a loop costs one of the turns a test is allowed. */
    private function loops(array $tree, Tokens $tokens, Edits $edits): void
    {
        $finder = new PhpParser\NodeFinder();
        foreach ($finder->find($tree, static fn (Node $node): bool => $node instanceof Stmt\For_ || $node instanceof Stmt\Foreach_
            || $node instanceof Stmt\While_ || $node instanceof Stmt\Do_) as $loop) {
            $open = $loop instanceof Stmt\Do_ ? $tokens->after($loop->getStartTokenPos()) : $tokens->afterParentheses($loop->getStartTokenPos());
            $turn = '--\SupercovProbe::$n||\SupercovProbe::hang();';
            if ($tokens->text($open) === '{') {
                $edits->insert($tokens->end($open), $turn);
            } elseif ($tokens->text($open) !== ';') {
                $edits->wrap($tokens->start($open), $loop->stmts[0]->getEndFilePos() + 1, '{' . $turn, '}');
            }
        }
    }

    /** A whole file with one mutant in it and nothing else changed. */
    private function rewritten(string $source, Node $node, int|Node|array $mutated, Tokens $tokens): string
    {
        if ($node instanceof Stmt\ClassMethod) {
            $from = $node->isProtected() ? 'protected' : 'public';
            $to = $from === 'public' ? 'protected' : 'private';
            for ($index = $node->getStartTokenPos(); strtolower($tokens->text($index)) !== 'function'; ++$index) {
                if (strtolower($tokens->text($index)) === $from) {
                    return substr_replace($source, $to, $tokens->start($index), strlen($from));
                }
            }
            return substr_replace($source, "{$to} ", $tokens->start($index), 0);
        }
        $start = $node->getStartFilePos();
        $code = $this->printer->code($mutated);
        return substr_replace($source, $mutated instanceof Expr ? "({$code})" : $code, $start, $node->getEndFilePos() + 1 - $start);
    }
}

if (realpath($_SERVER['argv'][0]) !== __FILE__) {
    return;
}
[, $project, $directory, $copy, $out] = $argv;
$filter = $argv[5] ?? '';
chdir($project);
if (is_file('vendor/autoload.php')) {
    require 'vendor/autoload.php';
}
$started = hrtime(true);
$compiler = new Compiler();
$own = 0;
foreach (php_files("{$project}/{$directory}") as $path) {
    $relative = substr($path, strlen($project) + 1);
    if ($filter !== '' && preg_match("#{$filter}#", $relative) !== 1) {
        continue;
    }
    [$text, $files] = $compiler->file($path, $relative);
    write_file("{$copy}/{$relative}", $text);
    foreach ($files as $n => $rewritten) {
        file_put_contents(dirname("{$copy}/{$relative}") . "/.mutant-{$n}.php", $rewritten);
        ++$own;
    }
}
file_put_contents($out, json_encode($compiler->mutants, JSON_THROW_ON_ERROR));
printf("%d mutants, %d of them in files of their own, %.0f ms\n", count($compiler->mutants), $own, (hrtime(true) - $started) / 1e6);
