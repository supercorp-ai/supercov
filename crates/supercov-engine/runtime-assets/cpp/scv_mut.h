/* The switches of the mutants in Supercov's copy of a C or C++ source: every
   mutant is in the program, and at most one of them is on in a process.

   In C++ an operator is a template that leaves the operators of classes as they
   are. In C it is the author's text a second time, and what a pointer cannot
   have is chosen away. What the compiler makes of a switch leaves its number in
   the object file, so a template nobody used has no mutants. */
#ifndef __SCV_MUT_H
#define __SCV_MUT_H

/* A number no place of the copy has: nothing here says what mutants there are
   but which of its `#if`s the compiler kept. */
#if defined(_MSC_VER) && !defined(__clang__) && !defined(__cplusplus)
__SCV_MARK(4294967295)
#endif

#if defined(__STDC_HOSTED__) && !__STDC_HOSTED__
static __SCV_UNUSED int __scv_m = -1;
#else
#ifdef __cplusplus
extern "C" {
#endif
#ifdef _WIN32
__declspec(dllimport) void *__stdcall GetCurrentProcess(void);
__declspec(dllimport) int __stdcall TerminateProcess(void *, unsigned);
__declspec(dllimport) void *__stdcall GetProcessHeap(void);
__declspec(dllimport) void *__stdcall HeapAlloc(void *, unsigned long, __scv_size);
__declspec(dllimport) int __stdcall WideCharToMultiByte(unsigned, unsigned long, const __scv_letter *, int, char *, int, const char *, int *);
__declspec(dllimport) __scv_letter *__stdcall GetEnvironmentStringsW(void);
__declspec(dllimport) void *__stdcall GetStdHandle(unsigned long);
__declspec(dllimport) unsigned long __stdcall GetFileType(void *);
__declspec(dllimport) int __stdcall GetNamedPipeServerProcessId(void *, unsigned long *);
/* As below. A library has its own, and reads them itself. */
__declspec(selectany) int __scv_m = -1;
__declspec(selectany) char *__scv_w = 0;
__declspec(selectany) char *__scv_u = 0;
#if defined(_DEBUG) && defined(_MSC_VER)
/* The C library for debugging asks in a window what to do about a failure. */
#ifdef _DLL
__declspec(dllimport)
#endif
int __cdecl _CrtSetReportMode(int, int);
#endif

/* A setting, in UTF-8, or none. */
__SCV_SHARED char *__scv_setting(const char *called) {
    __scv_letter name[64], *wide;
    unsigned long length;
    char *text;
    int size;
    __scv_letters(name, 0, called);
    length = GetEnvironmentVariableW(name, 0, 0);
    if (!length) return 0;
    wide = (__scv_letter *)HeapAlloc(GetProcessHeap(), 0, (__scv_size)length * 2);
    if (!wide || !GetEnvironmentVariableW(name, wide, length)) return 0;
    size = WideCharToMultiByte(65001, 0, wide, -1, 0, 0, 0, 0);
    text = (char *)HeapAlloc(GetProcessHeap(), 0, (__scv_size)size + 1);
    if (text && !WideCharToMultiByte(65001, 0, wide, -1, text, size, 0, 0)) return 0;
    return text;
}
/* Which mutant is on, by its number, and where to say what runs. */
__SCV_SHARED void __scv_switch(void) {
    __scv_letter name[64], path[4096];
    const char *value = __scv_setting("SUPERCOV_CPP_MUTANT");
    void *file, *memory;
    unsigned long length;
    __scv_u = __scv_setting("SUPERCOV_CPP_TESTS");
    if (value) {
        __scv_m = 0;
        while (*value >= '0' && *value <= '9') __scv_m = __scv_m * 10 + (*value++ - '0');
    }
    __scv_letters(name, 0, "SUPERCOV_CPP_TEST");
    length = GetEnvironmentVariableW(name, path, 4096);
    if (!length || length >= 4096) return;
#if defined(_DEBUG) && defined(_MSC_VER)
    _CrtSetReportMode(0, 0);
    _CrtSetReportMode(1, 0);
    _CrtSetReportMode(2, 0);
#endif
    file = CreateFileW(path, 0xC0000000ul, 7, 0, 3, 0x80, 0);
    if (file == (void *)~(__scv_size)0) return;
    memory = CreateFileMappingW(file, 0, 4, 0, 4096, 0);
    CloseHandle(file);
    if (memory) __scv_w = (char *)MapViewOfFile(memory, 6, 0, 0, 4096);
}
__SCV_SHARED void __scv_exit(int status) { TerminateProcess(GetCurrentProcess(), (unsigned)status); }
/* What it takes to run this process again: its environment, and whether
   someone else reads what it writes or writes what it reads. */
__SCV_SHARED void __scv_again(char **nothing) {
    const __scv_letter *all = GetEnvironmentStringsW();
    unsigned length = 0;
    int stream;
    (void)nothing;
    while (all && (all[length] || all[length + 1])) length++;
    __scv_flush(12, (const char *)all, length * 2);
    for (stream = 0; stream < 2; stream++) {
        /* A file, or a pipe by the process that made it. What a program reads
           another may be waiting for right now, and to ask of it would wait. */
        void *const handle = GetStdHandle((unsigned long)(-10 - stream));
        const unsigned long kind = GetFileType(handle);
        unsigned long maker;
        char text[32];
        unsigned at = 2;
        text[0] = (char)('0' + stream);
        text[1] = kind == 1 ? '/' : '|';
        if (kind == 3 && stream && GetNamedPipeServerProcessId(handle, &maker)) at = __scv_digits(text, at, maker);
        if (kind == 1 || kind == 3) __scv_flush(9, text, at);
    }
}
#else
/* The mutant that is on, or none. */
__SCV_SHARED int __scv_m = -1;
/* Where the test that runs is written for whoever waits: how many began, `r`
   for one that runs, `f` that failed, `e` that ended otherwise, then its name.
   And the only tests of Unity's to run, each on a line of its own. */
__SCV_SHARED char *__scv_w;
__SCV_SHARED const char *__scv_u;
extern void __scv_exit(int) __SCV_NAMED("_exit");
#ifdef __APPLE__
extern int __scv_fcntl(int, int, ...) __SCV_NAMED("fcntl");
extern long __scv_lseek(int, long, int) __SCV_NAMED("lseek");
extern int __scv_isatty(int) __SCV_NAMED("isatty");
#endif

/* Which mutant is on, by its number, and where to say what runs. */
__SCV_SHARED void __scv_switch(void) {
    const char *value = __scv_getenv("SUPERCOV_CPP_MUTANT");
    int file;
    __scv_u = __scv_getenv("SUPERCOV_CPP_TESTS");
    if (value && *value) {
        __scv_m = 0;
        while (*value >= '0' && *value <= '9') __scv_m = __scv_m * 10 + (*value++ - '0');
    }
    value = __scv_getenv("SUPERCOV_CPP_TEST");
    if (!value) return;
#ifdef __APPLE__
    file = __scv_open(value, 0x1000002);
#else
    file = __scv_open(value, 0x80002);
#endif
    if (file < 0) return;
    __scv_w = (char *)__scv_mmap(0, 4096, 3, 1, file, 0);
    if ((long)__scv_w == -1) __scv_w = 0;
    __scv_close(file);
}
#endif
__SCV_SHARED void __scv_told(const char *file, const char *test) {
    unsigned at = 5;
    if (!__scv_w) return;
    ++*(unsigned *)(void *)__scv_w;
    while (file && *file && at < 2048) __scv_w[at++] = *file++;
    __scv_w[at++] = '\n';
    while (test && *test && at < 4095) __scv_w[at++] = *test++;
    __scv_w[at] = 0;
    __scv_w[4] = 'r';
}
/* The first test that fails with a mutant on settles it. */
__SCV_SHARED void __scv_settled(char how) {
    if (!__scv_w) return;
    __scv_w[4] = how == 'f' ? 'f' : 'e';
    if (how == 'f' && __scv_m >= 0) __scv_exit(1);
}
/* Whether a test is one of those to run. */
__SCV_SHARED int __scv_chosen(const char *test) {
    const char *at = __scv_u;
    while (at && *at) {
        unsigned same = 0;
        while (test[same] && at[same] == test[same]) same++;
        if (!test[same] && (at[same] == '\n' || !at[same])) return 1;
        while (*at && *at != '\n') at++;
        if (*at) at++;
    }
    return !__scv_u;
}
#ifndef _WIN32
/* What it takes to run this process again: its environment, and whether
   someone else reads what it writes or writes what it reads. */
__SCV_SHARED void __scv_again(char **environment) {
    char path[4096];
    int i = 0, stream;
    while (environment && environment[i]) {
        const char *first = environment[i];
        const char *end = first;
        while (environment[i] == end) {
            end += __scv_length(end) + 1;
            i++;
        }
        __scv_flush(8, first, (unsigned)(end - first));
    }
    for (stream = 0; stream < 2; stream++) {
        long length = 1;
#ifdef __APPLE__
        if (__scv_fcntl(stream, 50, path + 1) == 0) {
            length += __scv_length(path + 1);
        } else if (__scv_lseek(stream, 0, 1) < 0 && !__scv_isatty(stream)) {
            /* A pipe by the number of this end, or a socket. */
            __scv_wide own[23], theirs[23];
            const int size = sizeof own;
            path[1] = '|';
            length = 2;
            if (__scv_fdinfo(__scv_getpid(), stream, 6, own, size) == size) {
                length = __scv_digits(path, 1, own[20]);
                if (__scv_fdinfo(__scv_getppid(), stream, 6, theirs, size) == size && theirs[20] == own[20]) length = 1;
            }
        }
#elif defined(__linux__)
        char parent[64];
        long i, theirs;
        char above[4096];
        char own[20] = "/proc/self/fd/0";
        const char *text = "/proc/";
        unsigned at = 0;
        own[14] = (char)('0' + stream);
        i = __scv_readlink(own, path + 1, sizeof path - 1);
        while (*text) parent[at++] = *text++;
        at = __scv_digits(parent, at, (__scv_wide)__scv_getppid());
        for (text = "/fd/"; *text;) parent[at++] = *text++;
        parent[at++] = (char)('0' + stream);
        parent[at] = 0;
        theirs = __scv_readlink(parent, above, sizeof above);
        if (i > 0) {
            long same = 0;
            while (same < i && theirs == i && above[same] == path[1 + same]) same++;
            /* A pipe as the one that started it has it. Supercov gives a command
               no file, and a shell may have sent its own output to one first. */
            length += same == i && path[1] != '/' ? 0 : i;
        }
#endif
        path[0] = (char)('0' + stream);
        __scv_flush(9, path, (unsigned)length);
    }
}
#endif
#ifdef __cplusplus
}
#endif
#endif

#if defined(_MSC_VER) && !defined(__clang__)
/* In C the compiler refuses to multiply a pointer, and what it refuses is
   taken out. In C++ a template that is used has a variable with its number. */
#ifndef __cplusplus
#define __SCV_M(n) (__scv_m == (n))
#define __SCV_MA(n, a) (__scv_m == (n) && sizeof(1 * (a)))
#define __SCV_MB(n, a, b) (__scv_m == (n) && sizeof(1 * (a)) && sizeof(1 * (b)))
#define __SCV_IN(n, count) (__scv_m >= (n) && __scv_m < (n) + (count))
#endif
#define __SCV_K(n) (__scv_m == (n))
#define __SCV_O(op, other, a, b) ((a)other(b))
#else
#if defined(_WIN32)
/* A symbol with no more than a name: an assembler for Windows has no way back
   from another section. */
#define __SCV_SITE(n) __asm__ __volatile__(".set scv%c0, 1" : : "i"(n))
#define __SCV_SITE_IF(n, is) __asm__ __volatile__(".if %c1\n.set scv%c0, 1\n.endif" : : "i"(n), "i"(is))
#else
#if defined(__APPLE__)
#define __SCV_OBJECT ".pushsection __DATA,__scv,regular,no_dead_strip\n"
#elif defined(__arm__)
#define __SCV_OBJECT ".pushsection .scv,\"\",%%progbits\n"
#else
#define __SCV_OBJECT ".pushsection .scv,\"\",@progbits\n"
#endif
#define __SCV_SITE(n) __asm__ __volatile__(__SCV_OBJECT ".long %c0\n.popsection" : : "i"(n))
#define __SCV_SITE_IF(n, is) __asm__ __volatile__(__SCV_OBJECT ".if %c1\n.long %c0\n.endif\n.popsection" : : "i"(n), "i"(is))
#endif

/* In C: whether mutant `n` is on, the first of its place, and any other. */
#define __SCV_M(n) __extension__({ __SCV_SITE(n); __scv_m == (n); })
/* The same unless what it is with is a pointer. */
#define __SCV_MA(n, a) __extension__({ __SCV_SITE_IF(n, __builtin_classify_type(a) != 5); __scv_m == (n); })
#define __SCV_MB(n, a, b) __extension__({ __SCV_SITE_IF(n, __builtin_classify_type(a) != 5 && __builtin_classify_type(b) != 5); __scv_m == (n); })
#define __SCV_K(n) (__scv_m == (n))
/* `count` mutants from `n` on are in one place. */
#define __SCV_IN(n, count) __extension__({ __SCV_SITE(n); __scv_m >= (n) && __scv_m < (n) + (count); })
#ifdef __cplusplus
extern "C++" {
template <class __scv_T> inline __scv_T __scv_number(__scv_T x) { return x; }
template <class __scv_T> inline long __scv_number(__scv_T *) { return 1; }
}
#define __SCV_NUMBER(x) __scv_number(x)
#else
#define __SCV_NUMBER(x) __builtin_choose_expr(__builtin_classify_type(x) == 5, 1, x)
#endif
/* What `other` makes of the operands of `op`, as the type of that. */
#define __SCV_O(op, other, a, b) ((__typeof__((a)op(b)))(__SCV_NUMBER(a) other __SCV_NUMBER(b)))
#endif

#ifdef __cplusplus
extern "C++" {
namespace __scv {
#if __SCV_CPP >= 201103L
#define __SCV_CX constexpr __SCV_ALWAYS
#else
#define __SCV_CX __SCV_ALWAYS
#endif
#if defined(_MSC_VER) && !defined(__clang__)
template <int __scv_I> struct site { static int number; };
template <int __scv_I> int site<__scv_I>::number = __scv_I;
template <int __scv_I> __SCV_ALWAYS bool live() { return __scv_m == site<__scv_I>::number; }
template <int __scv_I, int __scv_N> __SCV_ALWAYS bool lives() {
    return __scv_m >= site<__scv_I>::number && __scv_m < __scv_I + __scv_N;
}
#else
template <int __scv_I> __SCV_ALWAYS bool live() {
    __SCV_SITE(__scv_I);
    return __scv_m == __scv_I;
}
template <int __scv_I, int __scv_N> __SCV_ALWAYS bool lives() {
    __SCV_SITE(__scv_I);
    return __scv_m >= __scv_I && __scv_m < __scv_I + __scv_N;
}
#endif
/* Whether a mutant is on. None is for the compiler. */
template <int __scv_I> __SCV_CX bool on() { return __SCV_CONSTANT ? false : live<__scv_I>(); }
template <int __scv_I, int __scv_N> __SCV_CX bool in() { return __SCV_CONSTANT ? false : lives<__scv_I, __scv_N>(); }
/* Another mutant of a place that is told of already. */
template <int __scv_I> __SCV_CX bool too() { return __SCV_CONSTANT ? false : __scv_m == __scv_I; }

template <bool, class __scv_T = void> struct when {};
template <class __scv_T> struct when<true, __scv_T> { typedef __scv_T type; };
template <class __scv_T> struct bare { typedef __scv_T type; };
template <class __scv_T> struct bare<__scv_T &> : bare<__scv_T> {};
template <class __scv_T> struct bare<const __scv_T> : bare<__scv_T> {};
template <class __scv_T> struct bare<volatile __scv_T> : bare<__scv_T> {};
template <class __scv_T> struct bare<const volatile __scv_T> : bare<__scv_T> {};

#if __SCV_CPP >= 201103L
template <class __scv_T> struct bare<__scv_T &&> : bare<__scv_T> {};
/* 0 a class, 1 a pointer, 2 an array, a function or nullptr, 3 a number, 4 an enum, 5 a bool. */
template <class __scv_T> struct sort { enum { v = __is_class(__scv_T) || __is_union(__scv_T) ? 0 : __is_enum(__scv_T) ? 4 : 3 }; };
template <> struct sort<bool> { enum { v = 5 }; };
template <class __scv_T> struct sort<__scv_T *> { enum { v = 1 }; };
template <class __scv_T> struct sort<__scv_T[]> { enum { v = 2 }; };
template <class __scv_T, decltype(sizeof 0) __scv_N> struct sort<__scv_T[__scv_N]> { enum { v = 2 }; };
template <class __scv_R, class... __scv_A> struct sort<__scv_R(__scv_A...)> { enum { v = 2 }; };
template <> struct sort<decltype(nullptr)> { enum { v = 2 }; };
template <class __scv_A> struct kind { enum { v = sort<typename bare<__scv_A>::type>::v }; };
/* Operands the language has go by value: in C++11 a `static constexpr` member has no
   definition, and a reference to it would not link. Classes go by reference and keep
   their operator. */
template <class __scv_A> struct number { enum { v = int(kind<__scv_A>::v) >= 3 }; };
template <class __scv_A> struct object { enum { v = int(kind<__scv_A>::v) == 0 }; };
template <class __scv_A, class __scv_B> struct basic { enum { v = !object<__scv_A>::v && !object<__scv_B>::v }; };
/* `p == 0`: the zero is no null pointer once it went through a parameter. */
template <class __scv_A, class __scv_B> struct null { enum { v = int(kind<__scv_A>::v) == 1 && int(kind<__scv_B>::v) == 3 }; };

#define __SCV_KEEP(name, op, by_left, by_right, by_both) \
    template <int __scv_I, class __scv_A, class __scv_B> \
    __SCV_CX auto name(__scv_A &&a, __scv_B b)->typename when<by_left, decltype(static_cast<__scv_A &&>(a) op b)>::type { \
        return static_cast<__scv_A &&>(a) op b; \
    } \
    template <int __scv_I, class __scv_A, class __scv_B> \
    __SCV_CX auto name(__scv_A a, __scv_B &&b)->typename when<by_right, decltype(a op static_cast<__scv_B &&>(b))>::type { \
        return a op static_cast<__scv_B &&>(b); \
    } \
    template <int __scv_I, class __scv_A, class __scv_B> \
    __SCV_CX auto name(__scv_A &&a, __scv_B &&b)->typename when<by_both, decltype(static_cast<__scv_A &&>(a) op static_cast<__scv_B &&>(b))>::type { \
        return static_cast<__scv_A &&>(a) op static_cast<__scv_B &&>(b); \
    }
#define __SCV_KEEP_MATH(name, op) \
    __SCV_KEEP(name, op, (!number<__scv_A>::v && number<__scv_B>::v), (number<__scv_A>::v && !number<__scv_B>::v), (!number<__scv_A>::v && !number<__scv_B>::v))
#define __SCV_KEEP_TEST(name, op) \
    __SCV_KEEP(name, op, (object<__scv_A>::v && number<__scv_B>::v), (number<__scv_A>::v && object<__scv_B>::v), \
               (!basic<__scv_A, __scv_B>::v && !number<__scv_A>::v && !number<__scv_B>::v))
#define __SCV_MATH(name, op, other) \
    template <int __scv_I, class __scv_A, class __scv_B> \
    __SCV_CX auto name(__scv_A a, __scv_B b)->typename when<number<__scv_A>::v && number<__scv_B>::v, decltype(a op b)>::type { \
        return on<__scv_I>() ? a other b : a op b; \
    } \
    __SCV_KEEP_MATH(name, op)
__SCV_MATH(add, +, -)
__SCV_MATH(sub, -, +)
__SCV_MATH(mul, *, /)
__SCV_MATH(div, /, *)
__SCV_MATH(rem, %, /)

#define __SCV_TESTS(name, op, value) \
    template <int __scv_I, class __scv_A, class __scv_B> \
    __SCV_CX auto name(__scv_A a, __scv_B b)->typename when<basic<__scv_A, __scv_B>::v && !null<__scv_A, __scv_B>::v && !null<__scv_B, __scv_A>::v, decltype(a op b)>::type { \
        return value(a, b); \
    } \
    template <int __scv_I, class __scv_A, class __scv_B> __SCV_CX typename when<null<__scv_A, __scv_B>::v, bool>::type name(__scv_A a, __scv_B b) { \
        return value(a, (__scv_A)b); \
    } \
    template <int __scv_I, class __scv_A, class __scv_B> __SCV_CX typename when<null<__scv_B, __scv_A>::v, bool>::type name(__scv_A a, __scv_B b) { \
        return value((__scv_B)a, b); \
    } \
    __SCV_KEEP_TEST(name, op)
#define __SCV_EQ(a, b) on<__scv_I>() ? a != b : a == b
#define __SCV_NE(a, b) on<__scv_I>() ? a == b : a != b
#define __SCV_LT(a, b) on<__scv_I>() ? a <= b : too<__scv_I + 1>() ? a >= b : a < b
#define __SCV_LE(a, b) on<__scv_I>() ? a < b : too<__scv_I + 1>() ? a > b : a <= b
#define __SCV_GT(a, b) on<__scv_I>() ? a >= b : too<__scv_I + 1>() ? a <= b : a > b
#define __SCV_GE(a, b) on<__scv_I>() ? a > b : too<__scv_I + 1>() ? a < b : a >= b
__SCV_TESTS(eq, ==, __SCV_EQ)
__SCV_TESTS(ne, !=, __SCV_NE)
__SCV_TESTS(lt, <, __SCV_LT)
__SCV_TESTS(le, <=, __SCV_LE)
__SCV_TESTS(gt, >, __SCV_GT)
__SCV_TESTS(ge, >=, __SCV_GE)

template <int __scv_I, class __scv_A> __SCV_CX auto neg(__scv_A a)->typename when<number<__scv_A>::v, decltype(-a)>::type { return on<__scv_I>() ? +a : -a; }
template <int __scv_I, class __scv_A>
__SCV_CX auto neg(__scv_A &&a)->typename when<!number<__scv_A>::v, decltype(-static_cast<__scv_A &&>(a))>::type {
    return -static_cast<__scv_A &&>(a);
}
/* Of a `!`: a class may have one that gives something else. */
template <int __scv_I, class __scv_A> __SCV_CX typename when<int(kind<__scv_A>::v) == 5, bool>::type flip(__scv_A a) { return on<__scv_I>() != a; }
template <int __scv_I, class __scv_A> __SCV_CX typename when<int(kind<__scv_A>::v) != 5, __scv_A>::type flip(__scv_A &&a) { return static_cast<__scv_A &&>(a); }

/* `++` and `+=` change what they are given; a class and a pointer keep theirs. */
template <class __scv_A> struct counts { enum { v = int(kind<__scv_A>::v) == 3 }; };
#define __SCV_STEP(name, change, other, result) \
    template <int __scv_I, class __scv_A> __SCV_CX auto name(__scv_A &a)->typename when<counts<__scv_A>::v, decltype(change)>::type { \
        return on<__scv_I>() ? other : change; \
    } \
    template <int __scv_I, class __scv_A> __SCV_CX auto name(__scv_A &&a)->typename when<!counts<__scv_A>::v, decltype(result)>::type { return result; }
__SCV_STEP(up, ++a, --a, ++static_cast<__scv_A &&>(a))
__SCV_STEP(down, --a, ++a, --static_cast<__scv_A &&>(a))
__SCV_STEP(upped, a++, a--, static_cast<__scv_A &&>(a)++)
__SCV_STEP(downed, a--, a++, static_cast<__scv_A &&>(a)--)
#define __SCV_BECOMES(name, op, other) \
    template <int __scv_I, class __scv_A, class __scv_B> \
    __SCV_CX typename when<counts<__scv_A>::v && number<__scv_B>::v, __scv_A &>::type name(__scv_A &a, __scv_B b) { \
        return on<__scv_I>() ? (a other b) : (a op b); \
    } \
    template <int __scv_I, class __scv_A, class __scv_B> \
    __SCV_CX auto name(__scv_A &&a, __scv_B &&b)->typename when<!(counts<__scv_A>::v && number<__scv_B>::v), decltype(static_cast<__scv_A &&>(a) op static_cast<__scv_B &&>(b))>::type { \
        return static_cast<__scv_A &&>(a) op static_cast<__scv_B &&>(b); \
    }
__SCV_BECOMES(added, +=, -=)
__SCV_BECOMES(subbed, -=, +=)
__SCV_BECOMES(mulled, *=, /=)
__SCV_BECOMES(dived, /=, *=)

#else
/* A compiler told to be as old as this has no way to tell a number from a class
   in a type it returns, so its operators stay as they are. */
template <class __scv_T> __scv_T &any();
#define __SCV_OLD(name, op) \
    template <int __scv_I, class __scv_A, class __scv_B> inline __typeof__(any<const __scv_A>() op any<const __scv_B>()) name(const __scv_A &a, const __scv_B &b) { return a op b; }
__SCV_OLD(add, +)
__SCV_OLD(sub, -)
__SCV_OLD(mul, *)
__SCV_OLD(div, /)
__SCV_OLD(rem, %)
__SCV_OLD(eq, ==)
__SCV_OLD(ne, !=)
__SCV_OLD(lt, <)
__SCV_OLD(le, <=)
__SCV_OLD(gt, >)
__SCV_OLD(ge, >=)
template <int __scv_I, class __scv_A> inline __typeof__(-any<const __scv_A>()) neg(const __scv_A &a) { return -a; }
template <int __scv_I> inline bool flip(bool a) { return on<__scv_I>() != a; }
template <int __scv_I, class __scv_A> inline __scv_A &up(__scv_A &a) { return ++a; }
template <int __scv_I, class __scv_A> inline __scv_A &down(__scv_A &a) { return --a; }
template <int __scv_I, class __scv_A> inline __typeof__(any<__scv_A>()++) upped(__scv_A &a) { return a++; }
template <int __scv_I, class __scv_A> inline __typeof__(any<__scv_A>()--) downed(__scv_A &a) { return a--; }
template <int __scv_I, class __scv_A, class __scv_B> inline __scv_A &added(__scv_A &a, const __scv_B &b) { return a += b; }
template <int __scv_I, class __scv_A, class __scv_B> inline __scv_A &subbed(__scv_A &a, const __scv_B &b) { return a -= b; }
template <int __scv_I, class __scv_A, class __scv_B> inline __scv_A &mulled(__scv_A &a, const __scv_B &b) { return a *= b; }
template <int __scv_I, class __scv_A, class __scv_B> inline __scv_A &dived(__scv_A &a, const __scv_B &b) { return a /= b; }
#endif
}
}
#endif
#endif
