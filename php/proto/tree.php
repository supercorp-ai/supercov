<?php
declare(strict_types=1);

use PHPUnit\Framework\TestSuite;

/** The suite's tests by number, and the suite cut down to some of them. */
final class SupercovTree
{
    /** @var list<string> */
    public array $names = [];
    /** @var array<string, int> */
    public array $numbers = [];
    /** @var list<string> the test class each belongs to */
    public array $groups = [];
    /** @var list<list<object>> the suites around each test, outermost first, and the test */
    private array $paths = [];
    private ReflectionProperty $tests;
    /** @var array<int, list<string>> the test methods a test depends on */
    private array $needs = [];
    /** @var array<string, list<int>> the tests of each method and, as `Class::class`, of each class */
    private array $methods = [];

    /** @param Closure(object): string $id */
    public function __construct(TestSuite $suite, private Closure $id)
    {
        $this->tests = new ReflectionProperty(TestSuite::class, 'tests');
        $this->walk($suite, [$suite], '');
    }

    private function walk(TestSuite $suite, array $path, string $group): void
    {
        foreach ($suite->tests() as $test) {
            if ($test instanceof TestSuite) {
                $name = method_exists($test, 'name') ? $test->name() : $test->getName();
                $this->walk($test, [...$path, $test], $group !== '' || !class_exists($name, false) ? $group : $name);
                continue;
            }
            $name = ($this->id)($test);
            if (!isset($this->numbers[$name])) {
                $this->numbers[$name] = count($this->names);
                $this->names[] = $name;
                $this->groups[] = $group;
                $this->paths[] = [...$path, $test];
                $number = count($this->names) - 1;
                $method = preg_replace('/(#| with data set ).*/s', '', $name);
                $this->methods[$method][] = $number;
                $this->methods[strstr($method, '::', true) . '::class'][] = $number;
                foreach (method_exists($test, 'requires') ? $test->requires() : [] as $dependency) {
                    $this->needs[$number][] = $dependency->getTarget();
                }
            }
        }
    }

    /**
     * @param list<int> $selected in the order to run them
     * @return list<object> what the outermost suite now holds
     */
    public function prune(array $selected): array
    {
        $suites = $children = $all = [];
        foreach ($selected as $number) {
            $this->add($number, $all);
        }
        foreach (array_keys($all) as $number) {
            $path = $this->paths[$number];
            for ($depth = 0; $depth + 1 < count($path); ++$depth) {
                $suites[spl_object_id($path[$depth])] = $path[$depth];
                $children[spl_object_id($path[$depth])][spl_object_id($path[$depth + 1])] = $path[$depth + 1];
            }
        }
        foreach ($suites as $id => $suite) {
            $this->tests->setValue($suite, array_values($children[$id]));
        }
        return array_values($children[spl_object_id($this->paths[$selected[0]][0])]);
    }

    /** PHPUnit skips a test whose dependencies did not run before it. */
    private function add(int $number, array &$all, array $path = []): void
    {
        if (isset($all[$number]) || isset($path[$number])) {
            return;
        }
        $path[$number] = true;
        foreach ($this->needs[$number] ?? [] as $method) {
            foreach ($this->methods[$method] ?? [] as $needed) {
                $this->add($needed, $all, $path);
            }
        }
        $all[$number] = true;
    }
}
