<?php

// The tests of a suite by number, and the suite cut down to some of them.
// Valid back to PHP 7.2.

declare(strict_types=1);

use PHPUnit\Framework\TestSuite;

final class PHPUnit_SupercovSuite
{
    /**
     * Each test's name, its file, and the number of the test class it is in,
     * as the driver is told of them.
     *
     * @var array<int, array{0: string, 1: string, 2: int}>
     */
    public $tests = [];

    /** @var array<int, string> What each is called here: its name, or its file if it has none. */
    public $keys = [];

    /** @var array<string, int> */
    public $numbers = [];

    /** @var array<int, TestSuite[]> The suites around each test, outermost first. */
    private $paths = [];

    /** @var object[] */
    private $cases = [];

    /** @var array<int, string[]> What each depends on. */
    private $needs = [];

    /** @var array<string, int[]> The tests of each method and, as `Class::class`, of each class. */
    private $methods = [];

    /** @var array<int, int> The number the driver has for each, where it is another. */
    private $called;

    /** @var int */
    private $classes = 0;

    /** @var Closure Names a test as `PHPUnit_Supercov::begin` is told. */
    private $names;

    public function __construct(TestSuite $suite, Closure $names)
    {
        $this->names = $names;
        $this->walk($suite, [$suite], 0);
    }

    private function walk(TestSuite $suite, array $path, int $class): void
    {
        foreach ($suite->tests() as $test) {
            if ($test instanceof TestSuite) {
                $name = method_exists($test, 'name') ? $test->name() : $test->getName();
                $begins = $class === 0 && class_exists($name, false);
                $inner = $begins ? ++$this->classes : $class;
                $this->walk($test, array_merge($path, [$test]), $inner);
                continue;
            }
            [$name, $file] = ($this->names)($test);
            $key = $name === '' ? $file : $name;
            if (isset($this->numbers[$key])) {
                continue;
            }
            $number = count($this->keys);
            $this->numbers[$key] = $number;
            $this->keys[] = $key;
            $this->tests[] = [$name, $file, $class];
            $this->paths[] = $path;
            $this->cases[] = $test;
            $called = method_exists($test, 'nameWithDataSet') ? $test->nameWithDataSet() : $test->getName();
            $method = get_class($test) . '::' . preg_replace('/(#| with data set ).*/s', '', $called);
            $this->methods[$method][] = $number;
            $this->methods[get_class($test) . '::class'][] = $number;
            foreach (method_exists($test, 'requires') ? $test->requires() : [] as $needed) {
                $this->needs[$number][] = $needed->getTarget();
            }
        }
    }

    /** The driver's number for a test. */
    public function numbered(string $name, string $file): int
    {
        $number = $this->numbers[$name === '' ? $file : $name] ?? -1;
        return $this->called === null ? $number : $this->called[$number] ?? -1;
    }

    /** @param string[] $keys what the driver has numbered */
    public function calls(array $keys): void
    {
        $this->called = [];
        foreach ($keys as $theirs => $key) {
            if (isset($this->numbers[$key])) {
                $this->called[$this->numbers[$key]] = $theirs;
            }
        }
    }

    /**
     * Leaves only these tests, in this order as far as the tests of a class
     * stay together, and what they depend on.
     *
     * @param int[] $selected
     */
    public function keep(array $selected): void
    {
        if ($this->needs !== []) {
            $all = [];
            foreach ($selected as $number) {
                $this->add($number, $all, []);
            }
            $selected = array_keys($all);
        }
        $suites = $children = [];
        $previous = [];
        foreach ($selected as $number) {
            $path = $this->paths[$number];
            // Adjacent cases often belong to the same class or data set.
            // Keep the entire path in order the first time we visit it.
            if ($path !== $previous) {
                $previous = $path;
                $suite = spl_object_id($path[0]);
                $suites[$suite] = $path[0];
                for ($depth = 1; $depth < count($path); ++$depth) {
                    $next = spl_object_id($path[$depth]);
                    $children[$suite][$next] = $path[$depth];
                    $suites[$next] = $path[$depth];
                    $suite = $next;
                }
            }
            $case = $this->cases[$number];
            $children[$suite][spl_object_id($case)] = $case;
        }
        $tests = new ReflectionProperty(TestSuite::class, 'tests');
        if (PHP_VERSION_ID < 80100) {
            $tests->setAccessible(true);
        }
        foreach ($suites as $id => $suite) {
            $tests->setValue($suite, array_values($children[$id]));
        }
    }

    /** PHPUnit skips a test if what it depends on did not run before it. */
    private function add(int $number, array &$all, array $path): void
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
