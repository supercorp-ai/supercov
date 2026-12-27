// Runs Supercov on C and C++ written in the ways a formatter would never leave:
// labels in the middle of other statements, macros that hold half of one,
// branches the preprocessor takes apart. What such a program says must be the
// same with and without Supercov, and with a switch at each mutant, and all it
// does must be told of. `cpp-syntax-zoo.mjs` has the usual constructs.
//
// Only GCC and Clang take all of it.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, resolve } from 'node:path';

const repository = resolve(import.meta.dirname, '..');
const binary = process.env.SUPERCOV_BINARY ?? resolve(repository, `target/debug/supercov${process.platform === 'win32' ? '.exe' : ''}`);
if (/(?:^|-)cl(?:\.exe)?$/iu.test(process.env.CC ?? '')) {
  console.log('[cpp-odd-programs] skipped: not for the options and the C of cl');
  process.exit(0);
}
const temporary = mkdtempSync(resolve(realpathSync.native(tmpdir()), 'supercov-cpp-odd-programs-'));

const files = {
  // Older compilers know C++20 by the name it had before.
  Makefile: String.raw`CC ?= cc
CXX ?= c++
both: odd oddpp
	./odd
	./odd second
	./oddpp
	./oddpp second
odd: tests/odd_test.c src/odd.c
	$(CC) -std=gnu11 -w -o $@ $^
oddpp: tests/oddpp_test.cpp src/odd.cpp
	$(CXX) -std=c++2a -w -o $@ $^
`,
  'src/odd.c': String.raw`#include <assert.h>
#include <stdlib.h>
#include <string.h>

#define EACH(i, n) for (int i = 0; i < (n); i++)
#define EVERY for (int at = 0; at < 2; at++)
#define DEBUG_ONLY(x)
#define RUN(code) code
#define REST default: total = 9; break;
#define LAND(place) place: total++
#define STEP total++;
#define BOTH(a, b) ((a) && (b))
#define EITHER(a, b) ((a) || (b))
#define LOW(a) ((a) & 1)
#define UNTIL(n) while (n)
#define TWICE(x) do { x; x; } while (0)
#define FIRST second &
#define KB *(1 << 2)
#define NEXT /* fallthrough */
#define UNUSED(x) (void)(x)

static int calls;
static int call(int value) { calls++; return value; }

int constants(int second)
{
    extern int elsewhere;
    static int kept = 1 && 2;
    struct pair { int one, two; };
    enum { LAST = 4 };
    int total = elsewhere + kept, plain;
    ;
    if (1) {
        total++;
    } else {
        total = 0; // never
    }
    if (0)
        total = 0; // never
    while (1) {
        if (total > LAST)
            break;
        total++;
    }
    do {
        total++;
        if (total > 9 - 4 * second)
            return -1; // second
    } while (total < 7);
    do { if (total++ > 12) break; } while (1);
    plain = 1 ? second : 2;
    total = plain ? total : 5;
    total += 2 + 1;
    total += "ab"[second & 1] == 'b';
    return total;
}

int ends(int a, int b)
{
    if (a) {
        if (b == 1)
            return 1; // second
        calls++;
    }
    calls++;
    if (b > 5) {
        if (a) // second
            return 2; // second
        else // second
            return 3; // second
    } else if (b == 5) {
        call(1); // second
    } else {
        call(2);
    }
    if (a)
        return 4;
    else
        return 5; // second
}

int macros(int second)
{
    int total = 0;
    EACH(i, 3) {
        total += i;
    }
    EACH(i, second)
        total++; // second
    EVERY
        total++;
    EVERY {
        total++;
    }
    EVERY if (second) total++; // second
    UNTIL(total > 6 && total < 9) {
        total++;
    }
    DEBUG_ONLY(total = 1;)
    total++;
    RUN(if (second) total++;)
    STEP
    TWICE(total++);
    STEP total++;
    if (BOTH(second > 1, total) || EITHER(!total, LOW(second)))
        total++; // second
    if (FIRST 1)
        total++; // second
    if (8 & second
        KB)
        total++; // second
    total += ({ int inner = second ? 5 : 6; inner; });
    ({ if (second) total++; });
    assert(total > 0);
    assert(total && (second || total));
    UNUSED(second > 1 && second < 3);
    goto last;
    LAND(last);
    LAND(again);
    if (second && total < 60)
        goto again; // second
    return total;
}

int choices(int value, int other)
{
    int total = 0;
    switch (value) {
    case 0:
        switch (other) {
        case 0: total = 1; break;
        case 1: total = 2; break; // second
        }
        break;
    case 1:
        call(1);
    case 2:
        total++;
        NEXT
    case 3:
        call(1);
        __attribute__((fallthrough));
    case 4:
        if (other) // second
    case 5:
            total += 5; // second
        break; // second
    case 6: {
        int inner = call(6); // second
        total = inner; // second
        break; // second
    }
    case 7:
        total = 1; // second
        goto out; // second
    REST
    }
    switch (value) total = 0; // never
    switch (other) {
        total = 0; // never
    case 1:
        while (total < 100) { // second
            total += 60; // second
    case 2:
            total++; // second
        }
    }
    while (value > 90) {
        if (value == 95)
            goto out; // second
        value--; // second
    }
    if (other == 7) switch (value) default: total = 4; // second
out:
    return total;
}

int split(int a, int b)
{
    int total = 0;
#ifdef NEVER
#else
    total++;
#endif
#ifdef NEVER
    if (b)
#endif
    total++;
    if (a &&
#ifdef NEVER
        !b &&
#endif
        b)
        total++; // second
    if (a
#ifdef NEVER
        + b
#endif
    )
        total++; // second
    total += (a &&
#ifdef NEVER
        !b &&
#endif
        b) ? 1 : 0;
    total += a
#ifdef NEVER
        + b
#endif
        ? 1 : 0;
    while (total > (a
#ifdef NEVER
        + b
#endif
        ? 3 : 1))
        total--;
#define MODE 1
#if MODE
    if (b)
        total++; // second
#undef MODE
#define MODE 0
#endif
#ifndef NEVER
    for (int i = 0; i < 2; i++) {
        total++;
#else
    for (;;) {
#endif
        total++;
    }
    if (b > 80)
#ifdef NEVER
        total = 1;
    else
        total = 2;
#else
        total = 3; // second
#endif
    if (b) {
        total++; // second
#ifdef NEVER
    } else {
        total--;
#endif
    }
#pragma GCC ivdep
    for (int i = 0; i < 2 + b; i++)
        total += i;
#pragma clang loop unroll(disable)
    while (total < 0)
        total++; // never
#pragma GCC diagnostic push
#pragma omp parallel for
    for (int i = 0; i < 2; i++)
        total += i;
#pragma GCC diagnostic pop
#pragma unroll
    do total++; while (total < 0);
    return total;
}

#ifdef NEVER
int shared(int a, int b) {
#else
int shared(int a) {
#endif
    return a ? 2 : 1;
}

#ifdef NEVER
int empty(int a, int b) {
#else
void empty(void) {
#endif
}

int wide(int a)
{
#define IS(n) (a >> n & 1)
    int total = 0;
    if ((IS(0) || IS(1)) && (IS(2) || IS(3)) && (IS(4) || IS(5)) && (IS(6) || IS(7)) && (IS(8) || IS(9))
        && (IS(10) || IS(11)) && (IS(12) || IS(13)) && (IS(14) || IS(15)) && (IS(16) || IS(17))
        && (IS(18) || IS(19)) && (IS(20) || IS(21)) && (IS(22) || IS(23)) && (IS(24) || IS(25)))
        total++; // second
    if ((IS(0) || IS(1)) && (IS(2) || IS(3)) && (IS(4) || IS(5)) && (IS(6) || IS(7)) && (IS(8) || IS(9))
        && (IS(10) || IS(11)) && (IS(12) || IS(13)))
        total++; // second
    return total;
}

int with_else(int a)
{
    int total = 0;
    if (a)
#ifdef NEVER
        total = 1;
    else
#endif
        total = 2; // second
    return total;
}

int denied(int a, int b)
{
    int kept = !(a && b);
    if (!!(a || b))
        kept += 2; // second
    if (!(a && b) || !((b > 1)))
        kept += 4;
    if (- -a)
        kept += 8; // second
    return kept + (!(-a) ? 16 : 0) + (a ?: 32);
}

int array(int a)
{
    int sized[a > 0 ? 2 : 3];
    char text[2] = "a\
";
    memset(sized, 0, sizeof sized);
    struct { int x; } one = { a ? 1 : 2 };
    return (int)(sizeof sized / sizeof *sized) + one.x + (text[0] == "a\
b"[0]);
}
`,
  'tests/odd_test.c': String.raw`#include <stdio.h>
#include <stdlib.h>
int constants(int), ends(int, int), macros(int), choices(int, int), split(int, int), shared(int), wide(int), with_else(int), denied(int, int), array(int);
void empty(void);
int elsewhere = 1;
int main(int count, char **words)
{
    int second = count > 1;
    (void)words;
    empty();
    printf("%d %d %d\n", constants(0), ends(1, 0), macros(second));
    printf("%d %d %d %d\n", choices(0, 0), choices(1, 0), choices(2, 0), choices(3, 0));
    printf("%d %d %d %d %d %d\n", split(0, 0), shared(0), wide(0), with_else(0), denied(0, 0), array(0));
    if (second) {
        printf("%d %d %d %d %d\n", ends(1, 1), ends(0, 6), ends(0, 5), ends(0, 0), constants(-1));
        printf("%d %d %d %d\n", constants(1), macros(2), macros(3), denied(1, 2));
        for (int value = 4; value < 10; value++) printf("%d ", choices(value, value == 4));
        for (int other = 0; other < 10; other++) printf("%d ", choices(0, other));
        printf("%d %d %d %d %d\n", choices(95, 0), choices(92, 0), choices(8, 7), choices(8, 0), choices(1, 7));
        printf("%d %d %d %d\n", split(1, 1), split(1, 0), split(0, 1), split(1, 90));
        printf("%d %d %d %d %d %d\n", shared(1), with_else(1), denied(1, 1), denied(1, 0), denied(0, 1), array(1));
        for (int a = 0; a < 1 << 14; a++) wide(a);
        printf("%d %d\n", wide((1 << 26) - 1), ends(1, 6));
    }
    return 0;
}
`,
  'src/odd.cpp': String.raw`#include <cassert>
#include <memory>
#include <string>
#include <vector>

#if defined(__cpp_consteval)
#define AT_COMPILE_TIME consteval
consteval int always(int a) { return a > 1 ? 2 : 3; }
#else
constexpr int always(int a) { return a > 1 ? 2 : 3; }
#endif
#define LOG_ALL catch (...) { return -1; }
#define CATCH_ALL(what) catch (...) { return what; }
#define CONST_IF if constexpr
#define COUNT total++;
#define LOCK(m) Guard m##_guard(m)

extern "C" int single(int a) { return a ? 1 : 2; }
namespace long_name { inline namespace v1 { int inner(int a) { if (a) return 1; return 2; } } }
namespace short_name = long_name;

struct Guard {
    explicit Guard(int &at) : at_(at) { at_++; }
    ~Guard() { at_--; }
    int &at_;
};

struct Next {
    int left;
    int *next() { return left > 0 ? &left : nullptr; }
};

constexpr int chosen()
{
#ifdef NEVER
    return 1;
#else
    return 2;
#endif
}

constexpr int both_kept(int a)
{
#ifdef NEVER
    return 1;
#endif
    return a > 0
#ifdef NEVER
        + 1
#endif
        ? 2 : 3;
}

constexpr auto named(int a) { return a; }
constexpr int bare(int a) { return a; }
constexpr std::pair<int, int> braced(int a) { return {a, a}; }

constexpr int falls(int a)
{
    int total = 0;
    switch (a) {
    case 0:
        total++;
    case 1:
        total += 2;
        break;
    default:
        total = 9;
    }
    return total;
}

int loops(int second)
{
    int total = 0;
    Next some{second};
    while (int *at = some.next()) {
        --*at; // second
        total++; // second
    }
    some.left = 3;
    while (int *at = some.next()) {
        if (--*at == 1)
            break;
    }
    some.left = 2;
    while (int *at = some.next())
#ifdef NEVER
        total++;
#else
        --*at;
#endif
    some.left = second;
    if (int *at = some.next())
        total += *at; // second
    if (int *at = some.next())
#ifdef NEVER
        total++;
    else
#endif
        total += *at; // second
    std::vector<int> all{1, 2};
#pragma GCC unroll 2
    for (int one : all) total += one;
    for (int one : all) {
        total += one;
#ifdef NEVER
    }
    {
#endif
    }
    CONST_IF (sizeof(int) == 4) total += second && second < 9 ? 1 : 2;
    for (constexpr int step = 2; total < 20;) total += step;
    if (constexpr int most = 4; second > most) total++;
    if (second > 1) all.clear(); // second
    for (int one : all) if (one > 1) goto out;
out:
    return total;
}

int classes(int second)
{
    struct Local {
        int value(int a) const { return a ? 1 : 2; }
        int kept = 3;
    };
    class { public: int of(int a) { if (a) return 5; return 6; } } unnamed;
    using Number = int;
    typedef int Other;
    static_assert(sizeof(Number) == sizeof(Other));
    int plain, *pointer = &plain, &reference = plain;
    plain = 1;
    Local first, *second_one = &first;
    Local third(first);
    int function(int);
    Guard guard(plain);
    LOCK(plain);
    [[maybe_unused]] int unused;
    [[likely]] plain += 2;
    const int sized = second ? 3 : 4;
    auto add = [&](int by) constexpr { return by + 1; };
    auto more = [=] { struct Deep { int f(int a) { return a && a != 9 ? 1 : 0; } }; return Deep{}.f(second); };
    int total = first.value(second) + third.kept + unnamed.of(second) + guard.at_ + *pointer + reference;
    return total + second_one->kept + sized + add(1) + more() + (second == 1 ? throw 7 : 0);
}

int tries(int second)
{
    try {
        if (second) throw std::string("a"); // second
    } CATCH_ALL(5)
    try {
        return classes(second);
    } LOG_ALL
}

struct Holder {
    Holder(int a) try : value(a ? throw 1 : 2) { value++; } catch (int) { caught++; }
    template <typename T> T as() const { return value > 1 ? T(value) : T(); }
    operator int() const { return value || caught; }
    friend int peek(const Holder &holder) { return holder.value; }
    int value;
    static int caught;
};
int Holder::caught = 0;
int held(int a)
{
    Holder holder(0);
    holder.value = a;
    Holder::caught = 0;
    int total = holder + (int)holder.as<long>();
    Holder::caught = 1;
    return total + holder;
}

template <typename T> int sized_of()
{
    if constexpr (sizeof(T) > 4) {
        return 8;
    } else {
        return 4;
    }
}

int denied(int total)
{
    const bool known = total == 1 || total > 1000;
    const bool now = not (total == 1) and total < 3000;
    return known + now;
}

int all(int second)
{
    int total = single(second) + short_name::inner(second) + always(2) + always(0) + chosen() + both_kept(second);
    total += named(second) + bare(second) + braced(second).first + falls(second) + falls(2 * second);
    total += loops(second) + tries(second) + Holder(0) + peek(Holder(0)) + (int)Holder(0).as<long>();
    try { Holder made(second); total += made; } catch (int) { total += 100; } // second
    COUNT
    total++;
    assert(total > 0 && "more than nothing");
    return total + denied(second) + sized_of<int>() + sized_of<double>();
}
`,
  'tests/oddpp_test.cpp': String.raw`#include <cstdio>
int all(int), classes(int), loops(int), held(int), denied(int);
int main(int count, char **)
{
    int second = count > 1;
    std::printf("%d %d %d\n", all(0), classes(0), loops(0));
    if (second) {
        std::printf("%d %d\n", all(1), loops(9));
        std::printf("%d %d %d %d %d %d\n", classes(9), classes(2), held(1), held(2) + held(0), denied(1), denied(2000) + denied(4000));
        try { classes(1); } catch (int n) { std::printf("%d\n", n); }
    }
    return 0;
}
`,
};

const notObserved = {
  'src/odd.c': [
    '5 branches-in-a-macro',
    '6 branches-in-a-macro',
    '12 branches-in-a-macro',
    '13 branches-in-a-macro',
    '15 branches-in-a-macro',
    '33 constant-condition',
    '38 constant-condition',
    '40 loop-with-constant-condition',
    '50 loop-with-constant-condition',
    '95 code-not-understood',
    '96 loop-in-a-macro',
    '115 condition-in-a-macro',
    '118 code-in-a-macro',
    '128 switch-not-observed',
    '173 switch-not-observed',
    '189 decision-not-split',
    '201 decision-not-split',
    '206 condition-not-observed',
    '211 condition-not-observed',
    '248 loop-of-a-pragma',
    '251 loop-of-a-pragma',
    '255 loop-of-a-pragma',
    '255 statement-not-observed',
    '259 loop-of-a-pragma',
    '259 statement-not-observed',
    '282 decision-too-wide',
  ],
  'src/odd.cpp': [
    '14 branches-in-a-macro',
    '47 condition-not-observed',
    '61 switch-not-observed',
    '82 condition-declares',
    '87 condition-declares',
    '96 condition-not-observed',
    '104 condition-not-observed',
    '105 condition-not-observed',
    '139 statement-not-observed',
    '152 code-not-understood',
    '200 condition-in-a-macro',
  ],
};

const run = (command, args) => {
  const ran = spawnSync(command, args, { cwd: temporary, encoding: 'utf8' });
  assert.equal(ran.status, 0, `${command} ${args.join(' ')}\n${ran.stdout}${ran.stderr}`);
  return ran.stdout;
};
// What the programs print, without what make and Supercov do.
const answers = (text) => text.split(/\r?\n/u).filter((line) => /^[-\d ]+$/u.test(line));
const file = (path) => JSON.parse(run(binary, ['runs', 'latest', 'file', path, '--limit', '0', '--json'])).data;

try {
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(resolve(temporary, path)), { recursive: true });
    writeFileSync(resolve(temporary, path), text);
  }
  run('git', ['init', '-q']);
  const plain = answers(run('make', ['both']));
  assert.ok(plain.length > 1);
  assert.deepEqual(answers(run(binary, ['--', 'make', 'both'])), plain, 'the same answers when measured');
  for (const path of ['src/odd.c', 'src/odd.cpp']) {
    const never = files[path].split('\n').flatMap((line, index) => (/\/\/ never$/u.test(line) ? [`${index + 1} statement`] : []));
    const { counts, gapLines } = file(path);
    const missing = gapLines.flatMap(({ line, obligations }) => obligations.filter(({ kind }) => kind !== 'line').map(({ kind }) => `${line} ${kind}`));
    assert.deepEqual(missing, never, `${path}: what is left`);
    const said = gapLines.flatMap(({ limitations }) => limitations.map(({ kind, line }) => `${line} ${kind}`));
    assert.deepEqual(said.filter((one) => !one.endsWith('consteval-function')), notObserved[path], `${path}: what is said not to be observed`);
    console.log(path, JSON.stringify(counts));
  }
  run(binary, ['mutants', '--', 'make', 'both']);
  const { mutants, summary } = JSON.parse(run(binary, ['runs', 'latest', 'mutants', '--limit', '0', '--json'])).data;
  const { killed, timeout, survived, 'no-coverage': never, ...others } = summary.strong;
  console.log(JSON.stringify(summary.strong));
  assert.ok(killed && timeout && survived && never);
  assert.deepEqual(others, {}, JSON.stringify(mutants.filter(({ strong }) => !['killed', 'timeout', 'survived', 'no-coverage'].includes(strong?.status)), null, 1));
  console.log('[cpp-odd-programs] what a formatter would never leave runs the same, and is told of');
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
