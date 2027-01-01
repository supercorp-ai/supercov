// Every construct the C and C++ instrumenter rewrites, measured end to end.
//
//   node scripts/cpp-syntax-zoo.mjs
//
// A program in C and one in C++, each run twice. The first run drives every
// construct one way, and leaves out just the statements on lines that end in
// `// second`.
// The two together drive each both ways, and nothing may be left uncovered:
// a construct measured wrongly reads as one or the other here.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, resolve } from 'node:path';

const repository = resolve(import.meta.dirname, '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`);
// `cl` and `clang-cl` have options of their own.
const microsoft = /(?:^|-)cl(?:\.exe)?$/iu.test(process.env.CC ?? '');
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-cpp-syntax-zoo-'));

const files = {
  '.gitignore': '.supercov/\nzoo\ncpp_zoo\n*.exe\n*.o\n*.obj\n',
  'Makefile': `CC ?= cc
CXX ?= c++
all: zoo cpp_zoo
zoo: tests/zoo_test.c src/zoo.c
	$(CC) ${microsoft ? '-nologo -W3 -Fe:$@.exe' : '-std=c99 -pedantic -Wall -Wextra -Werror -Wno-deprecated-non-prototype -o $@'} $^
cpp_zoo: tests/cpp_zoo_test.cpp src/flow.cpp src/shape.hpp
	$(CXX) ${microsoft ? '-nologo -W3 -EHsc -std:c++17 -permissive- $(CXXFLAGS) -Fe:$@.exe' : '-std=c++17 -pedantic -Wall -Wextra -Werror -pthread -o $@'} tests/cpp_zoo_test.cpp src/flow.cpp
one: all
	./zoo
	./cpp_zoo
both: one
	./zoo second
	./cpp_zoo second
.PHONY: all one both
`,
  'src/zoo.c': `#include <setjmp.h>
#include <stdlib.h>
#include <string.h>

#define SQUARE(x) ((x) * (x))
#define BAIL(x) do { if (x == 1) return -1; } while (0)

struct point { int x, y; };

static const struct point origin = { .x = 0, .y = 0 };

int branches(int second)
{
    int seen = second > 1 ? 100 : 0;
    if (second)
        seen++; // second
    if (!second) seen += 2; else seen += 3; // second
    if (second > 0) {
        seen += 1; // second
    } else if (seen == 2) {
        seen += SQUARE(2);
    } else {
        seen = 0; // second
    }
#ifdef NEVER
    seen = missing();
#elif defined(__clang__) || defined(__GNUC__) || defined(_MSC_VER)
    if (seen > 100)
#ifdef NEVER
        return 0;
#else
        seen = 1;
#endif
    seen++;
#endif
    return second ? seen
                  : -seen;
}

int loops(int second)
{
    int total = 0, i;
    for (i = 0; i < 3; i++)
        total += i;
    for (i = 0; ; i++) {
        if (i == 2)
            continue;
        if (i > 3)
            break;
    }
    while (total > (second ? 0 : 3)) {
        total--; // second
    }
    do
        total++;
    while (second && total < 5);
    do {
        total += 2;
    } while (0);
    return total;
}

int chooses(int value)
{
    switch (value) {
    case 0:
        value = 5;
        /* fall through */
    case 1:
        value++;
        break;
    case 2: {
        value = 7; // second
        break; // second
    }
    case 3: case 4: return 9; // second
    default:
        return 1; // second
    }
    return value;
}

int jumps(int second)
{
    int tries = 0;
again:
    tries++;
    if (second && tries < 3)
        goto again; // second
    if (tries == 1) goto done;
    tries = 10; // second
done:
    return tries;
}

static jmp_buf place;

int leaves(int second)
{
    if (setjmp(place)) {
        return 1; // second
    }
    if (second)
        longjmp(place, 1); // second
    return 0;
}

int decides(int a, int b, int c)
{
    int kept = a && (b || c);
    if ((a > 0 && b > 0) || c > 0)
        kept |= 2;
    return a || b ? kept : !c;
}

int checks(int second)
{
    BAIL(second);
    return second > -2 && origin.x == second;
}

int old_style(second)
    int second;
{
    char *text = malloc(4);
    if (second == 6 || second == 7) {
        free(text); // second
        return 0; // second
    }
    memcpy(text, "abc", 4);
    { int length = (int)strlen(text); free(text); return length; }
}
`,
  'tests/zoo_test.c': `#include <stdio.h>
int branches(int), loops(int), chooses(int), jumps(int), leaves(int), decides(int, int, int), checks(int), old_style(int);
static int bad;
static void at(int line, int got, int wanted) { if (got != wanted) { bad++; printf("line %d: %d, not %d\\n", line, got, wanted); } }
#define same(got, wanted) at(__LINE__, got, wanted)
int main(int count, char **words)
{
    int second = count > 1;
    (void)words;
    same(branches(second), second ? 6 : -7);
    same(loops(second), second ? 7 : 6);
    same(chooses(0), 6);
    same(chooses(1), 2);
    same(jumps(second), second ? 10 : 1);
    same(leaves(second), second);
    same(decides(1, 1, 0), 3);
    same(checks(second), second ? -1 : 1);
    same(old_style(1), 3);
    if (second) {
        same(branches(2), 2);
        same(branches(-1), 1);
        same(chooses(2), 7);
        same(chooses(3), 9);
        same(chooses(4), 9);
        same(chooses(5), 1);
        same(old_style(7), 0);
        same(old_style(6), 0);
        same(checks(-2), 0);
        same(checks(-1), 0);
        same(decides(0, 0, 0), 1);
        same(decides(0, 1, 0), 0);
        same(decides(1, 0, 1), 3);
        same(decides(1, 0, 0), 0);
    }
    return bad;
}
`,
  'src/shape.hpp': `#pragma once
#include <memory>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

namespace zoo {

struct Shape {
    Shape() = default;
    Shape(const Shape &) = delete;
    explicit Shape(int size) : size_(size > 0 ? size : 1), name_("shape") {}
    virtual ~Shape() { closed++; }
    virtual int area() const = 0;
    int size() const { return size_; }
    static int closed;
protected:
    int size_ = 2;
    std::string name_;
};

struct Square final : Shape {
    using Shape::Shape;
    int area() const override { return size_ * size_; }
};

template <typename T>
T larger(T a, T b)
{
    if (a > b)
        return a;
    return b; // second
}

template <typename T, typename... Rest>
int sum(T first, Rest... rest)
{
    if constexpr (sizeof...(rest) > 0)
        return first + sum(rest...);
    else
        return first;
}

template <int N>
struct Count {
    static constexpr int value = N;
    int of(bool twice) const { return twice ? N * 2 : N; }
};

constexpr int power(int base, int times)
{
    int result = 1; // second
    for (int i = 0; i < times; ++i) // second
        result *= base; // second
    return times < 0 ? 0 : result; // second
}
static_assert(power(2, 3) == 8, "a constant all the same");

constexpr bool is_even(int n) { return n % 2 == 0; }

}
`,
  'src/flow.cpp': `#include "shape.hpp"
#include <algorithm>
#include <functional>
#include <initializer_list>
#include <map>
#include <mutex>
#include <thread>

namespace zoo {

int Shape::closed = 0;

namespace {
enum class Color { red, green, blue };

struct Guard {
    int &count;
    ~Guard() { ++count; }
};

int throws(int n)
{
    if (n == 7)
        throw 'c'; // second
    if (n < 0)
        throw std::out_of_range("n"); // second
    return n;
}
}

int catches(int second) try {
    int count = 0;
    {
        Guard guard{count};
        try {
            count += throws(second > 1 ? 7 : second ? -1 : 1);
        } catch (const std::out_of_range &error) {
            count += 10 * (error.what()[0] == 'n'); // second
        } catch (...) {
            throw; // second
        }
    }
    if (second)
        throw count; // second
    return count;
} catch (int count) {
    return count; // second
} catch (char) {
    return second; // second
}

int ranges(bool second)
{
    int total = 0;
    std::vector<int> numbers = second ? std::vector<int>{1, 2, 3} : std::vector<int>{};
    for (const auto &number : numbers) {
        total += number; // second
    }
    for (int n : numbers) total += n; // second
    for (int n : numbers)
#ifdef NEVER
        missing(n);
#else
        total += n; // second
#endif
    for (int n : numbers)
#ifndef NEVER
        total += 2 * n; // second
#else
        missing(n);
#endif
    std::map<std::string, int> named;
    if (second) named["a"] = 1; // second
    for (auto &[name, value] : named)
        total += value + static_cast<int>(name.size()); // second
    if (auto found = named.find(second ? "a" : "b"); found != named.end())
        total += found->second; // second
    if (auto *first = second ? &numbers : nullptr) {
        total += static_cast<int>(first->size()); // second
    } else {
        total += 100;
    }
    return total;
}

int lambdas(bool second)
{
    int total = 0;
    auto add = [&total](int by) mutable -> int { return total += by; };
    std::function<int(int)> twice = [](int n) {
        if (n > 1)
            return n * 2; // second
        return n;
    };
    add(twice(second ? 2 : 1));
    std::vector<int> numbers{3, 1, 2};
    std::sort(numbers.begin(), numbers.end(), [](int a, int b) { return a < b; });
    auto generic = [](auto a, auto b) { return a < b && b > 2; };
    return total + numbers[0] + (generic(1, second ? 3 : 2) ? 10 : 0) + (generic(1.0, second ? 3.0 : 0.5) ? 1 : 0);
}

int colors(int which)
{
    switch (static_cast<Color>(which)) {
    case Color::red: {
        const std::string name = "red";
        return static_cast<int>(name.size());
    }
    case Color::green:
        which += 10; // second
        [[fallthrough]];
    case Color::blue:
        return which; // second
    }
    return -1; // second
}

int shapes(bool second)
{
    std::unique_ptr<Shape> shape = second ? std::make_unique<Square>(3) : std::make_unique<Square>();
    int area = shape->area() + larger(3, 1) + sum(1, 2, 3) + Count<2>{}.of(false);
    area += second ? Count<2>{}.of(true) + larger<long>(1, 2) + power(2, 2) + power(2, -1) : 0;
    shape.reset();
    static const int once = Shape::closed;
    return area + once + (is_even(second ? 1 : 2) ? 1000 : 0) + Square(second ? 0 : 1).size();
}

int threads(bool second)
{
    std::mutex guard;
    int total = 0;
    std::vector<std::thread> all;
    for (int i = 0; i < 4; i++)
        all.emplace_back([&, i] {
            const std::lock_guard<std::mutex> held(guard);
            if (second && i > 1)
                total += 10; // second
            total++;
        });
    for (; !all.empty(); all.pop_back()) all.back().join();
    return total;
}

bool words(const std::string &text, bool strict)
{
    return not text.empty() and (text[0] == 'a' or not strict);
}

}
`,
  'tests/cpp_zoo_test.cpp': `#include <cstdio>
#include <string>
namespace zoo {
int catches(int), ranges(bool), lambdas(bool), colors(int), shapes(bool), threads(bool);
bool words(const std::string &, bool);
}
static int bad;
static void at(int line, int got, int wanted) { if (got != wanted) { bad++; std::printf("line %d: %d, not %d\\n", line, got, wanted); } }
#define same(got, wanted) at(__LINE__, got, wanted)
int main(int count, char **)
{
    using namespace zoo;
    const bool second = count > 1;
    same(catches(second), second ? 11 : 2);
    same(ranges(second), second ? 36 : 100);
    same(lambdas(second), second ? 16 : 2);
    same(colors(0), 3);
    same(shapes(second), second ? 9 + 3 + 6 + 2 + 4 + 2 + 4 + 0 + 1 + 1 : 4 + 3 + 6 + 2 + 1 + 1000 + 1);
    same(threads(second), second ? 24 : 4);
    same(words("a", true), 1);
    if (second) {
        same(catches(2), 2);
        same(colors(1), 11);
        same(colors(2), 2);
        same(colors(3), -1);
        same(words("", true), 0);
        same(words("b", true), 0);
        same(words("b", false), 1);
    }
    return bad;
}
`,
};

const notObserved = {
  'src/zoo.c': ['6 branches-in-a-macro', '45 loop-without-condition'],
  'src/shape.hpp': [],
  'src/flow.cpp': [],
};

const run = (command, args) => {
  const ran = spawnSync(command, args, { cwd: temporary, encoding: 'utf8' });
  assert.equal(ran.status, 0, `${command} ${args.join(' ')}\n${ran.stdout}${ran.stderr}`);
  return ran.stdout;
};
const file = (path) => JSON.parse(run(binary, ['runs', 'latest', 'file', path, '--limit', '0', '--json'])).data;

try {
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(resolve(temporary, path)), { recursive: true });
    writeFileSync(resolve(temporary, path), text);
  }
  run('git', ['init', '-q']);
  run('make', ['both']);
  const measured = Object.keys(files).filter((path) => path.startsWith('src/'));

  run(binary, ['--', 'make', 'one']);
  for (const path of measured) {
    const second = files[path].split('\n').flatMap((line, index) => (/\/\/ second$/u.test(line) ? [index + 1] : []));
    const { gapLines } = file(path);
    if (path === 'src/flow.cpp') {
      const loops = gapLines.filter(({ source }) => source === 'for (int n : numbers)');
      assert.deepEqual(loops.map(({ obligations }) => obligations.map(({ missing }) => missing)), [['entered'], ['entered']]);
    }
    const gaps = gapLines.filter((gap) => gap.obligations.some(({ kind }) => kind === 'statement'));
    assert.deepEqual(gaps.map((gap) => gap.line), second, `${path}: what only the second run reaches`);
  }

  run(binary, ['--', 'make', 'both']);
  for (const path of measured) {
    const { counts, gapLines } = file(path);
    const missing = gapLines.flatMap(({ obligations }) => obligations);
    assert.deepEqual(missing, [], `${path}: nothing is left\n${JSON.stringify(missing, null, 1)}`);
    const said = gapLines.flatMap(({ limitations }) => limitations.map(({ kind, line }) => `${line} ${kind}`));
    assert.deepEqual(said, notObserved[path], `${path}: what is said not to be observed`);
    console.log(path, JSON.stringify(counts));
  }
  // With a switch at each mutant everything still compiles, and reads the same.
  run(binary, ['mutants', '--', 'make', 'both']);
  for (const path of measured) {
    const missing = file(path).gapLines.flatMap(({ obligations }) => obligations);
    assert.deepEqual(missing, [], `${path}: nothing is left with mutants\n${JSON.stringify(missing, null, 1)}`);
  }
  const { mutants, summary } = JSON.parse(run(binary, ['runs', 'latest', 'mutants', '--limit', '0', '--json'])).data;
  const { killed = 0, timeout = 0, survived = 0, ...others } = summary.strong;
  console.log(JSON.stringify(summary.strong));
  assert.deepEqual(others, {}, JSON.stringify(mutants.filter(({ strong }) => !['killed', 'timeout', 'survived'].includes(strong?.status)), null, 1));
  assert.ok(killed + timeout > 3 * survived);
  console.log('[cpp-syntax-zoo] every construct the C and C++ instrumenter rewrites reads as its programs drove it');
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
