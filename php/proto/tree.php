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
            }
        }
    }

    /**
     * @param list<int> $selected in the order to run them
     * @return list<object> what the outermost suite now holds
     */
    public function prune(array $selected): array
    {
        $suites = $children = [];
        foreach ($selected as $number) {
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
}
