/* Hits and the active mutant, one copy per process. No system headers: this is the first
   thing every file of the build reads, and it must compile as C89 and as C++11. */
#ifndef SC_RT_H
#define SC_RT_H
#include "sc_size.h"

#define SC_WEAK __attribute__((weak, visibility("default"), used))
#ifdef __APPLE__
#define SC_NAMED(n) __asm__("_" n)
#define SC_SECTION ".pushsection __DATA,__sc_sites\n"
#else
#define SC_NAMED(n) __asm__(n)
#define SC_SECTION ".pushsection .sc_sites,\"\",@progbits\n"
#endif

#ifdef __cplusplus
extern "C" {
#endif

__attribute__((weak, visibility("default"), aligned(16384))) unsigned char __sc_h[SC_N];
__attribute__((weak, visibility("default"))) int __sc_m;
__attribute__((weak, visibility("default"))) int __sc_s[8]; /* ready, evidence file, owner, hooked, framework */
__attribute__((weak, visibility("default"))) unsigned long long __sc_t[2]; /* wall and CPU at the last mark */

extern char *__sc_getenv(const char *) SC_NAMED("getenv");
extern int __sc_open(const char *, int, ...) SC_NAMED("open");
extern long __sc_write(int, const void *, unsigned long) SC_NAMED("write");
extern void *__sc_mmap(void *, unsigned long, int, int, int, long) SC_NAMED("mmap");
extern int __sc_getpid(void) SC_NAMED("getpid");
extern int __sc_clock(int, void *) SC_NAMED("clock_gettime");
extern char *__sc_getcwd(char *, unsigned long) SC_NAMED("getcwd");
extern void __sc_quit(int) SC_NAMED("_exit") __attribute__((noreturn));
#ifdef __linux__
extern int __sc_prctl(int, unsigned long, unsigned long, unsigned long, unsigned long) SC_NAMED("prctl");
#endif

SC_WEAK unsigned long long __sc_now(int cpu) {
    long long t[2];
#ifdef __APPLE__
    __sc_clock(cpu ? 12 : 6, t);
#else
    __sc_clock(cpu ? 2 : 1, t);
#endif
    return (unsigned long long)t[0] * 1000000000ull + (unsigned long long)t[1];
}

/* One record: what was hit since the last one, under a name */
SC_WEAK void __sc_flush(unsigned kind, const char *name, unsigned length) {
    unsigned head[8];
    unsigned ids[1024];
    unsigned long i, n = 0;
    unsigned long long now[2];
    if (__sc_s[1] <= 0 || __sc_s[2] != __sc_getpid()) return;
    now[0] = __sc_now(0);
    now[1] = __sc_now(1);
    for (i = 0; i < SC_N / 8; i++) {
        if (((unsigned long long *)__sc_h)[i]) {
            unsigned k;
            for (k = 0; k < 8; k++) n += __sc_h[i * 8 + k] != 0;
        }
    }
    head[0] = kind;
    head[1] = length;
    head[2] = (unsigned)n;
    head[3] = (unsigned)__sc_s[4];
    ((unsigned long long *)(void *)head)[2] = now[0] - __sc_t[0];
    ((unsigned long long *)(void *)head)[3] = now[1] - __sc_t[1];
    if (__sc_write(__sc_s[1], head, sizeof head) < 0) return;
    if (length && __sc_write(__sc_s[1], name, length) < 0) return;
    n = 0;
    for (i = 0; i < SC_N / 8; i++) {
        if (((unsigned long long *)__sc_h)[i]) {
            unsigned k;
            for (k = 0; k < 8; k++) {
                if (__sc_h[i * 8 + k]) {
                    ids[n++] = (unsigned)(i * 8 + k);
                    if (n == 1024) {
                        if (__sc_write(__sc_s[1], ids, sizeof ids) < 0) return;
                        n = 0;
                    }
                }
            }
            ((unsigned long long *)__sc_h)[i] = 0;
        }
    }
    if (n && __sc_write(__sc_s[1], ids, n * sizeof *ids) < 0) return;
    __sc_t[0] = __sc_now(0);
    __sc_t[1] = __sc_now(1);
}

SC_WEAK unsigned __sc_length(const char *s) {
    unsigned n = 0;
    while (s && s[n]) n++;
    return n;
}

/* Runs before static initialization, once per file of the program; the first one counts */
__attribute__((weak, visibility("default"), constructor(101))) void __sc_init(int argc, char **argv, char **envp) {
    char path[4096];
    char *value;
    unsigned n = 0, k;
    int i, pid;
    (void)envp;
    if (__sc_s[0]) return;
    __sc_s[0] = 1;
    __sc_m = -1;
    value = __sc_getenv("SC_MUTANT");
    if (value) {
        __sc_m = 0;
        while (*value) __sc_m = __sc_m * 10 + (*value++ - '0');
#ifdef __linux__
        __sc_prctl(4, 0, 0, 0, 0); /* no core dump when a mutant crashes */
#endif
        return;
    }
    value = __sc_getenv("SC_OUT");
    if (!value) return;
    /* Shared with forked children, such as death tests */
#ifdef __APPLE__
    __sc_mmap(__sc_h, SC_N, 3, 0x1011, -1, 0);
#else
    __sc_mmap(__sc_h, SC_N, 3, 0x31, -1, 0);
#endif
    pid = __sc_getpid();
    while (value[n] && n < 4000) { path[n] = value[n]; n++; }
    path[n++] = '/';
    for (k = 1000000000; k; k /= 10) path[n++] = (char)('0' + (unsigned)pid / k % 10);
    path[n++] = '-';
    {
        unsigned long long t = __sc_now(0);
        for (k = 0; k < 16; k++) { path[n++] = (char)('a' + (t & 15)); t >>= 4; }
    }
    path[n] = 0;
#ifdef __APPLE__
    __sc_s[1] = __sc_open(path, 0x1000209, 0644);
#else
    __sc_s[1] = __sc_open(path, 0x80441, 0644);
#endif
    __sc_s[2] = pid;
    __sc_t[0] = __sc_now(0);
    __sc_t[1] = __sc_now(1);
    if (!__sc_getcwd(path, sizeof path)) path[0] = 0;
    __sc_flush(0, path, __sc_length(path));
    for (i = 0; i < argc; i++) __sc_flush(1, argv[i], __sc_length(argv[i]));
}

__attribute__((weak, visibility("default"), destructor(101))) void __sc_fini(void) {
    if (__sc_s[0] == 1) {
        __sc_s[0] = 2;
        __sc_flush(4, "", 0);
    }
}

/* The hooks of the test frameworks. Kinds: 2 outside tests, 3 a test, 4 the end */
SC_WEAK void __sc_begin(const char *outside) {
    __sc_flush(2, outside, __sc_length(outside));
}
SC_WEAK void __sc_end(const char *test) {
    __sc_flush(3, test, __sc_length(test));
}
/* With a mutant active the first failure settles it */
SC_WEAK void __sc_failed(void) {
    if (__sc_m >= 0) __sc_quit(1);
}
SC_WEAK int __sc_once(int framework) {
    if (__sc_s[3]++) return 0;
    __sc_s[4] = framework;
    return 1;
}

#ifdef __cplusplus
}
#endif

/* ---- probes ---- */

#ifdef __cplusplus
#define SC_X(i) (void)(__sc_h[i] = 1)
#define SC_T(i) (__sc_h[i] = 1, true)
#define SC_F(i) (__sc_h[i] = 1, false)
#define SC_M(i, lo, n) (__sc_h[i] = 1, (unsigned)(__sc_m - (lo)) < (n))
/* The same where the compiler may evaluate the code itself */
#define SC_XK(i) (__builtin_is_constant_evaluated() ? (void)0 : (void)(__sc_h[i] = 1))
#define SC_MK(i, lo, n) (__builtin_is_constant_evaluated() ? false : (__sc_h[i] = 1, (unsigned)(__sc_m - (lo)) < (n)))
#else
#define SC_X(i) (void)(__sc_h[i] = 1)
#define SC_T(i) (__sc_h[i] = 1, 1)
#define SC_F(i) (__sc_h[i] = 1, 0)
#define SC_M(i, lo, n) (__sc_h[i] = 1, (unsigned)(__sc_m - (lo)) < (n))
#endif

/* ---- mutants ---- */

/* Leaves the number of a site in the program, so that what was compiled can be told from what
   was only parsed: an operator of a class, or a template nobody used, leaves nothing */
#define SC_C(i, kind) \
    __asm__ __volatile__(SC_SECTION ".if %c1\n.long %c0\n.endif\n.popsection" : : "i"(i), "i"(__builtin_classify_type(kind) != 5))

#define SC_SITE(i) __asm__ __volatile__(SC_SECTION ".long %c0\n.popsection" : : "i"(i))
#ifndef __cplusplus
#define SC_XC(i) SC_SITE(i); __sc_h[i] = 1
#endif

#if defined(__cplusplus) && __cplusplus >= 201103L
#define SC_XC(i) (__builtin_is_constant_evaluated() ? (void)0 : __sc::mark<i>())
namespace __sc {
/* Which way through a decision was taken: its number if true, the complement if false */
constexpr inline __attribute__((always_inline)) bool way(int n) {
    return (__builtin_is_constant_evaluated() ? (void)0 : (void)(__sc_h[n < 0 ? ~n : n] = 1)), n >= 0;
}
template <int __sc_I> inline void mark() {
    SC_SITE(__sc_I);
    __sc_h[__sc_I] = 1;
}
template <bool, class __sc_T = void> struct on {};
template <class __sc_T> struct on<true, __sc_T> { typedef __sc_T type; };
template <class __sc_T> struct bare { typedef __sc_T type; };
template <class __sc_T> struct bare<__sc_T &> : bare<__sc_T> {};
template <class __sc_T> struct bare<__sc_T &&> : bare<__sc_T> {};
template <class __sc_T> struct bare<const __sc_T> : bare<__sc_T> {};
template <class __sc_T> struct bare<volatile __sc_T> : bare<__sc_T> {};
template <class __sc_T> struct bare<const volatile __sc_T> : bare<__sc_T> {};
/* 0 a class, 1 a pointer, 2 an array, a function or nullptr, 3 a number, 4 an enum */
template <class __sc_T> struct sort { enum { v = __is_class(__sc_T) || __is_union(__sc_T) ? 0 : __is_enum(__sc_T) ? 4 : 3 }; };
template <class __sc_T> struct sort<__sc_T *> { enum { v = 1 }; };
template <class __sc_T> struct sort<__sc_T[]> { enum { v = 2 }; };
template <class __sc_T, decltype(sizeof 0) N> struct sort<__sc_T[N]> { enum { v = 2 }; };
template <class __sc_R, class... __sc_A> struct sort<__sc_R(__sc_A...)> { enum { v = 2 }; };
template <> struct sort<decltype(nullptr)> { enum { v = 2 }; };
template <class __sc_A> struct kind { enum { v = sort<typename bare<__sc_A>::type>::v }; };
/* Built-in operands go by value: in C++11 a `static constexpr` member has no definition, and a
   reference to it would not link. Classes go by reference and keep their operator. */
template <class __sc_A> struct number { enum { v = int(kind<__sc_A>::v) >= 3 }; };
template <class __sc_A> struct object { enum { v = int(kind<__sc_A>::v) == 0 }; };
template <class __sc_A, class __sc_B> struct basic { enum { v = !object<__sc_A>::v && !object<__sc_B>::v }; };
/* `p == 0`: the zero is no null pointer once it went through a parameter */
template <class __sc_A, class __sc_B> struct null { enum { v = int(kind<__sc_A>::v) == 1 && int(kind<__sc_B>::v) == 3 }; };

#define SC_KEEP(name, op, by_left, by_right, by_both)                                                               \
    template <int __sc_I, class __sc_A, class __sc_B>                                                                              \
    inline auto name(__sc_A &&a, __sc_B b)->typename on<by_left, decltype(static_cast<__sc_A &&>(a) op b)>::type {                 \
        return static_cast<__sc_A &&>(a) op b;                                                                           \
    }                                                                                                               \
    template <int __sc_I, class __sc_A, class __sc_B>                                                                              \
    inline auto name(__sc_A a, __sc_B &&b)->typename on<by_right, decltype(a op static_cast<__sc_B &&>(b))>::type {                \
        return a op static_cast<__sc_B &&>(b);                                                                           \
    }                                                                                                               \
    template <int __sc_I, class __sc_A, class __sc_B>                                                                              \
    inline auto name(__sc_A &&a, __sc_B &&b)->typename on<by_both, decltype(static_cast<__sc_A &&>(a) op static_cast<__sc_B &&>(b))>::type { \
        return static_cast<__sc_A &&>(a) op static_cast<__sc_B &&>(b);                                                        \
    }
#define SC_MATH(name, op, other)                                                                                    \
    template <int __sc_I, class __sc_A, class __sc_B>                                                                              \
    inline auto name(__sc_A a, __sc_B b)->typename on<number<__sc_A>::v && number<__sc_B>::v, decltype(a op b)>::type {                 \
        SC_SITE(__sc_I);                                                                                                 \
        return a other b;                                                                                           \
    }                                                                                                               \
    SC_KEEP(name, op, (!number<__sc_A>::v && number<__sc_B>::v), (number<__sc_A>::v && !number<__sc_B>::v), (!number<__sc_A>::v && !number<__sc_B>::v))
SC_MATH(add, +, -)
SC_MATH(sub, -, +)
SC_MATH(mul, *, /)
SC_MATH(div, /, *)
SC_MATH(rem, %, /)

#define SC_TEST(name, op, first, second)                                                                            \
    template <int __sc_I, class __sc_A, class __sc_B>                                                                              \
    inline auto name(__sc_A a, __sc_B b)                                                                                      \
        ->typename on<basic<__sc_A, __sc_B>::v && !null<__sc_A, __sc_B>::v && !null<__sc_B, __sc_A>::v, decltype(a op b)>::type {                 \
        SC_SITE(__sc_I);                                                                                                 \
        return __sc_m == __sc_I ? a first b : a second b;                                                                \
    }                                                                                                               \
    template <int __sc_I, class __sc_A, class __sc_B> inline typename on<null<__sc_A, __sc_B>::v, bool>::type name(__sc_A a, __sc_B b) {               \
        SC_SITE(__sc_I);                                                                                                 \
        return __sc_m == __sc_I ? a first(__sc_A) b : a second(__sc_A) b;                                                          \
    }                                                                                                               \
    template <int __sc_I, class __sc_A, class __sc_B> inline typename on<null<__sc_B, __sc_A>::v, bool>::type name(__sc_A a, __sc_B b) {               \
        SC_SITE(__sc_I);                                                                                                 \
        return __sc_m == __sc_I ? (__sc_B)a first b : (__sc_B)a second b;                                                          \
    }                                                                                                               \
    SC_KEEP(name, op, (object<__sc_A>::v && number<__sc_B>::v), (number<__sc_A>::v && object<__sc_B>::v), (!basic<__sc_A, __sc_B>::v && !number<__sc_A>::v && !number<__sc_B>::v))
SC_TEST(eq, ==, !=, !=)
SC_TEST(ne, !=, ==, ==)
SC_TEST(lt, <, <=, >=)
SC_TEST(le, <=, <, >)
SC_TEST(gt, >, >=, <=)
SC_TEST(ge, >=, >, <)

template <int __sc_I, class __sc_A> inline auto neg(__sc_A a)->typename on<int(kind<__sc_A>::v) == 3, decltype(-a)>::type {
    SC_SITE(__sc_I);
    return +a;
}
template <int __sc_I, class __sc_A>
inline auto neg(__sc_A &&a)->typename on<int(kind<__sc_A>::v) != 3, decltype(-static_cast<__sc_A &&>(a))>::type {
    return -static_cast<__sc_A &&>(a);
}

#define SC_STEP(name, before, after, other, otherafter)                                                             \
    template <int __sc_I, class __sc_A> inline typename on<int(kind<__sc_A>::v) == 3, __sc_A &>::type name(__sc_A &a) {                      \
        SC_SITE(__sc_I);                                                                                                 \
        return other a otherafter;                                                                                  \
    }                                                                                                               \
    template <int __sc_I, class __sc_A>                                                                                       \
    inline auto name(__sc_A &&a)->typename on<int(kind<__sc_A>::v) != 3, decltype(before static_cast<__sc_A &&>(a) after)>::type { \
        return before static_cast<__sc_A &&>(a) after;                                                                   \
    }
SC_STEP(prei, ++, , --, )
SC_STEP(pred, --, , ++, )
#define SC_STEPPED(name, op, other)                                                                                 \
    template <int __sc_I, class __sc_A> inline auto name(__sc_A &a)->typename on<int(kind<__sc_A>::v) == 3, decltype(a op)>::type {     \
        SC_SITE(__sc_I);                                                                                                 \
        return a other;                                                                                             \
    }                                                                                                               \
    template <int __sc_I, class __sc_A>                                                                                       \
    inline auto name(__sc_A &&a)->typename on<int(kind<__sc_A>::v) != 3, decltype(static_cast<__sc_A &&>(a) op)>::type {           \
        return static_cast<__sc_A &&>(a) op;                                                                             \
    }
SC_STEPPED(posi, ++, --)
SC_STEPPED(posd, --, ++)
} /* namespace __sc */
#endif

/* Unity runs a test through this function; sc_hook.h defines the wrapper */
#if !defined(__cplusplus) && !defined(SC_UNITY_SELF)
static void __sc_unity(void (*test)(void), const char *name, const int line);
#define UnityDefaultTestRun __sc_unity
#endif
#endif
