/* What Supercov's copy of a C or C++ source needs to record what ran: one byte
   for each probe, one array of them for each process, and a log of what each
   test wrote into it.

   This is the first thing every measured file reads, so it includes nothing of
   the system's, and it has to compile as C89 and as C++98. The functions of the
   C library are declared under names of our own. */
#ifndef __SCV_RT_H
#define __SCV_RT_H
#include "scv_size.h"

#ifdef __cplusplus
#define __SCV_BOOL bool
#define __SCV_ON true
#define __SCV_NO false
#else
#define __SCV_BOOL _Bool
#define __SCV_ON 1
#define __SCV_NO 0
#endif

/* What the C++ is that the compiler has: Microsoft's says so apart. */
#ifdef _MSVC_LANG
#define __SCV_CPP _MSVC_LANG
#elif defined(__cplusplus)
#define __SCV_CPP __cplusplus
#endif
#if defined(_MSC_VER) && !defined(__clang__)
#define __SCV_ALWAYS __forceinline
#define __SCV_UNUSED
#else
#define __SCV_ALWAYS __inline__ __attribute__((always_inline))
#define __SCV_UNUSED __attribute__((unused))
#endif

/* Which `#if`s the compiler kept: a number in a section of the object file.
   Microsoft's leaves it in what it tells the linker, as `detect_mismatch`
   does, which its older ones pass over in C. */
#if defined(_MSC_VER) && !defined(__clang__)
#define __SCV_MARK(n) __pragma(comment(linker, "/FAILIFMISMATCH:\"scv" #n "=1\""))
#elif defined(_WIN32)
#define __SCV_NAME_OF(name, count) name##count
#define __SCV_NAME(name, count) __SCV_NAME_OF(name, count)
#define __SCV_MARK(n) static const int __attribute__((section(".scv"), used)) __SCV_NAME(__scv_k, __COUNTER__) = n;
#elif defined(__APPLE__)
#define __SCV_MARK(n) __asm__(".pushsection __DATA,__scv,regular,no_dead_strip\n.long " #n "\n.popsection");
#elif defined(__arm__)
#define __SCV_MARK(n) __asm__(".pushsection .scv,\"\",%progbits\n.long " #n "\n.popsection");
#else
#define __SCV_MARK(n) __asm__(".pushsection .scv,\"\",@progbits\n.long " #n "\n.popsection");
#endif

#if defined(__STDC_HOSTED__) && !__STDC_HOSTED__
/* A program without a C library has nowhere to write to. */
static __SCV_UNUSED unsigned char __scv_h[__SCV_N];
#define __SCV_PROGRAM(file)
#else

#ifdef __APPLE__
#define __SCV_NAMED(name) __asm__("_" name)
#define __SCV_PAGE 16384
#else
#define __SCV_NAMED(name) __asm__(name)
#define __SCV_PAGE 65536
#endif
#if defined(__APPLE__) && !defined(__clang__)
#define __SCV_FIRST(what) what
#else
#define __SCV_FIRST(what) what(101)
#endif
#ifndef _WIN32
#define __SCV_SHARED __attribute__((weak, visibility("default")))
#elif defined(__GNUC__) && !defined(__clang__)
/* What is weak is not to be relied on there. */
#define __SCV_SHARED static __attribute__((unused))
#elif defined(__cplusplus)
#define __SCV_SHARED inline
#else
#define __SCV_SHARED __inline
#endif

#ifdef _WIN32
typedef unsigned long long __scv_wide;
#include "scv_win.h"
#endif

#ifdef __cplusplus
extern "C" {
#endif

#ifndef _WIN32
__extension__ typedef unsigned long long __scv_wide;

/* Aligned to a page of any system, so that a file can be mapped over it. */
__attribute__((weak, visibility("default"), aligned(__SCV_PAGE))) unsigned char __scv_h[__SCV_N];

/* 0 whether it is set up, 1 the log, 2 the process it belongs to, 3 whether a
   test framework reports to it, 4 which, 5 one more than its exit status. */
__SCV_SHARED int __scv_s[8];
/* When the last record was written. */
__SCV_SHARED __scv_wide __scv_t;

extern char *__scv_getenv(const char *) __SCV_NAMED("getenv");
extern int __scv_open(const char *, int, ...) __SCV_NAMED("open");
extern int __scv_close(int) __SCV_NAMED("close");
extern int __scv_ftruncate(int, long) __SCV_NAMED("ftruncate");
extern long __scv_read(int, void *, unsigned long) __SCV_NAMED("read");
extern long __scv_write(int, const void *, unsigned long) __SCV_NAMED("write");
/* The C library's `iovec`. */
struct __scv_part {
    const void *at;
    unsigned long length;
};
extern long __scv_writes(int, const struct __scv_part *, int) __SCV_NAMED("writev");
extern void *__scv_mmap(void *, unsigned long, int, int, int, long) __SCV_NAMED("mmap");
extern int __scv_compare(const void *, const void *, unsigned long) __SCV_NAMED("memcmp");
extern int __scv_getpid(void) __SCV_NAMED("getpid");
extern int __scv_getppid(void) __SCV_NAMED("getppid");
extern int __scv_clock(int, void *) __SCV_NAMED("clock_gettime");
extern char *__scv_getcwd(char *, unsigned long) __SCV_NAMED("getcwd");
extern long __scv_readlink(const char *, char *, unsigned long) __SCV_NAMED("readlink");
#ifdef __APPLE__
extern int __scv_munmap(void *, unsigned long) __SCV_NAMED("munmap");
extern int __scv_sysctl(int *, unsigned, void *, unsigned long *, void *, unsigned long) __SCV_NAMED("sysctl");
extern int __scv_pidinfo(int, int, __scv_wide, void *, int) __SCV_NAMED("proc_pidinfo");
extern int __scv_fdinfo(int, int, int, void *, int) __SCV_NAMED("proc_pidfdinfo");
#endif

__SCV_SHARED __scv_wide __scv_now(int clock) {
    long t[2];
    if (__scv_clock(clock, t)) return 0;
    return (__scv_wide)t[0] * 1000000000u + (__scv_wide)t[1];
}
#endif

/* `value` in digits at the end of `text`. */
__SCV_SHARED unsigned __scv_digits(char *text, unsigned at, __scv_wide value) {
    char digits[24];
    unsigned count = 0;
    do {
        digits[count++] = (char)('0' + (int)(value % 10));
        value /= 10;
    } while (value);
    while (count) text[at++] = digits[--count];
    return at;
}

__SCV_SHARED unsigned __scv_length(const char *text) {
    unsigned length = 0;
    while (text && text[length]) length++;
    return length;
}

/* The next number from `at` on that was written to, or as many as there are.
   Most tests reach little of a project, and this is compiled as the project is,
   which may be without optimizations: the C library passes over what is empty. */
__SCV_SHARED unsigned long __scv_next(unsigned long at) {
    while (at < __SCV_N) {
#ifndef _WIN32
        if (!(at % 512) && !__scv_h[at] && !__scv_compare(__scv_h + at, __scv_h + at + 1, 511)) {
            at += 512;
            continue;
        }
#endif
        if (!(at % 8) && !*(__scv_wide *)(void *)(__scv_h + at)) {
            at += 8;
            continue;
        }
        if (__scv_h[at]) break;
        at++;
    }
    return at;
}

/* One record: what ran since the last, under a name. A forked child writes into
   the same array, and its parent reports for it. */
__SCV_SHARED void __scv_flush(unsigned kind, const char *name, unsigned length) {
    unsigned head[8], ids[1024];
    unsigned long i, count = 0, there;
    __scv_wide now;
#ifndef _WIN32
    struct __scv_part parts[3];
#endif
    if (__scv_s[1] <= 0 || __scv_s[2] != __scv_getpid()) return;
    now = __scv_now(0);
    for (i = __scv_next(0); i < __SCV_N; i = __scv_next(i + 1)) {
        if (count < 1024) ids[count] = (unsigned)i;
        count++;
    }
    head[0] = kind;
    head[1] = length;
    head[2] = (unsigned)count;
    head[3] = (unsigned)__scv_s[4];
    head[4] = (unsigned)__scv_t;
    head[5] = (unsigned)(__scv_t >> 32);
    head[6] = (unsigned)now;
    head[7] = (unsigned)(now >> 32);
    there = count < 1024 ? count : 1024;
#ifdef _WIN32
    if (__scv_write(__scv_s[1], head, sizeof head) < 0) return;
    if (length && __scv_write(__scv_s[1], name, length) < 0) return;
    if (there && __scv_write(__scv_s[1], ids, there * sizeof *ids) < 0) return;
#else
    /* At once: there are two records for each test. */
    parts[0].at = head;
    parts[0].length = sizeof head;
    parts[1].at = name;
    parts[1].length = length;
    parts[2].at = ids;
    parts[2].length = there * sizeof *ids;
    if (__scv_writes(__scv_s[1], parts, 3) < 0) return;
#endif
    /* As many as were said: threads go on, and what they add is the next
       record's. */
    while (count) {
        for (i = 0; i < there; i++) __scv_h[ids[i]] = 0;
        count -= there;
        if (!count) break;
        i = ids[1023];
        for (there = 0; there < count && there < 1024; there++) {
            i = __scv_next(i + 1);
            if (i >= __SCV_N) break;
            ids[there] = (unsigned)i;
        }
        there = count < 1024 ? count : 1024;
        if (__scv_write(__scv_s[1], ids, there * sizeof *ids) < 0) return;
    }
    __scv_t = __scv_now(0);
}

#ifdef __SCV_MUTANTS
/* In `scv_mut.h`. */
#ifdef _WIN32
__SCV_SHARED void __scv_switch(void);
__SCV_SHARED void __scv_again(char **);
__SCV_SHARED void __scv_told(const char *, const char *);
__SCV_SHARED void __scv_settled(char);
#else
extern void __scv_switch(void);
extern void __scv_again(char **);
extern void __scv_told(const char *, const char *);
extern void __scv_settled(char);
#endif
#endif

#ifdef __linux__
/* The command lines of what started this process, each with where it runs: a
   test may be a script. */
__SCV_SHARED void __scv_ancestors(void) {
    char path[64], text[4096];
    int pid = __scv_getppid(), depth, file;
    for (depth = 0; depth < 12 && pid > 1; depth++) {
        unsigned at = 0, to;
        long length;
        const char *prefix = "/proc/";
        while (*prefix) path[at++] = *prefix++;
        at = __scv_digits(path, at, (__scv_wide)pid);
        to = at;
        for (prefix = "/cmdline"; *prefix;) path[at++] = *prefix++;
        path[at] = 0;
        file = __scv_open(path, 0x80000);
        if (file < 0) return;
        length = __scv_read(file, text, sizeof text);
        __scv_close(file);
        if (length < 0) return;
        __scv_flush(2, text, (unsigned)length);
        at = to;
        for (prefix = "/cwd"; *prefix;) path[at++] = *prefix++;
        path[at] = 0;
        length = __scv_readlink(path, text, sizeof text);
        __scv_flush(13, text, length > 0 ? (unsigned)length : 0);
        at = to;
        for (prefix = "/stat"; *prefix;) path[at++] = *prefix++;
        path[at] = 0;
        file = __scv_open(path, 0x80000);
        if (file < 0) return;
        length = __scv_read(file, text, sizeof text - 1);
        __scv_close(file);
        /* `1 (a name) S 2 …`, and the name may hold anything. */
        while (length > 0 && text[length - 1] != ')') length--;
        if (length <= 0) return;
        for (pid = 0, length += 3; text[length] >= '0' && text[length] <= '9'; length++) {
            pid = pid * 10 + (text[length] - '0');
        }
    }
}
#elif defined(__APPLE__)
__SCV_SHARED void __scv_ancestors(void) {
    /* What a process may be given, which is told whole or not at all. */
    const unsigned long most = 1 << 20;
    char *text = (char *)__scv_mmap(0, most, 3, 0x1002, -1, 0);
    char place[2352];
    int pid = __scv_getppid(), depth;
    if ((long)text == -1) return;
    for (depth = 0; depth < 12 && pid > 1; depth++) {
        int of[3] = {1, 49, 0}, count;
        unsigned long length = most, at = sizeof count, from;
        of[2] = pid;
        if (__scv_sysctl(of, 3, text, &length, 0, 0) || length < at) break;
        count = *(int *)(void *)text;
        /* The program's path and what fills up its last word come first. */
        while (at < length && text[at]) at++;
        while (at < length && !text[at]) at++;
        for (from = at; at < length && count > 0; at++) count -= !text[at];
        __scv_flush(2, text + from, at - from < 4096 ? (unsigned)(at - from) : 4096);
        at = __scv_pidinfo(pid, 9, 0, place, sizeof place) > 0 ? 152 : 0;
        __scv_flush(13, place + 152, at ? __scv_length(place + 152) : 0);
        if (__scv_pidinfo(pid, 13, 0, place, 64) <= 0) break;
        pid = ((int *)(void *)place)[1];
    }
    __scv_munmap(text, most);
}
#endif

#ifdef __linux__
extern __attribute__((weak)) int __scv_on_exit(void (*)(int, void *), void *) __SCV_NAMED("on_exit");
__SCV_SHARED void __scv_exits(int status, void *nothing) {
    (void)nothing;
    __scv_s[5] = (status & 255) + 1;
}
#endif

#ifdef _WIN32
__SCV_SHARED void __cdecl __scv_finish(void) {
    if (__scv_s[0] != 1) return;
    __scv_s[0] = 2;
    __scv_flush(6, "", 0);
}

/* A file of the evidence, by the end of its name. */
__SCV_SHARED void *__scv_file_of(__scv_letter *path, unsigned end, char kind, unsigned long access) {
    path[end] = (__scv_letter)kind;
    path[end + 1] = 0;
    return CreateFileW(path, access, 7, 0, 1, 0x80, 0);
}

/* Runs before anything of the program does, or of a library when that is
   loaded: the first one counts, and the others use what it set up. */
__SCV_SHARED void __cdecl __scv_start(void) {
    __scv_letter path[4096], name[64];
    char text[32];
    void *memory, *file;
    struct __scv_once *once;
    unsigned char *numbers;
    unsigned at, end;
    int later;
    if (__scv_s[0]) return;
    __scv_s[0] = 1;
#ifdef __SCV_MUTANTS
    __scv_switch();
#endif
    __scv_letters(name, 0, "SUPERCOV_CPP_EVIDENCE");
    at = (unsigned)GetEnvironmentVariableW(name, path, 4000);
    if (!at || at >= 4000) return;
    end = __scv_letters(name, 0, "Local\\supercov-");
    text[__scv_digits(text, 0, (__scv_wide)(unsigned)__scv_getpid())] = 0;
    end = __scv_letters(name, end, text);
    __scv_letters(name, end, "-s");
    memory = CreateFileMappingW((void *)~(__scv_size)0, 0, 4, 0, sizeof(struct __scv_once), name);
    later = GetLastError() == 183;
    if (!memory) return;
    once = (struct __scv_once *)MapViewOfFile(memory, 6, 0, 0, 0);
    if (!once) return;
    __scv_letters(name, end, "-h");
    file = (void *)~(__scv_size)0;
    if (!later) {
        path[at++] = '\\';
        text[__scv_digits(text, 0, (__scv_wide)(unsigned)__scv_getpid())] = 0;
        at = __scv_letters(path, at, text);
        path[at++] = '-';
        text[__scv_digits(text, 0, __scv_now(0))] = 0;
        at = __scv_letters(path, at, text);
        path[at++] = '.';
        /* What a process that is killed ran is in the file all the same. */
        file = __scv_file_of(path, at, 'm', 0xC0000000ul);
        if (file == (void *)~(__scv_size)0) return;
    }
    memory = CreateFileMappingW(file, 0, 4, 0, __SCV_N, name);
    if (!later) CloseHandle(file);
    if (!memory) return;
    numbers = (unsigned char *)MapViewOfFile(memory, 6, 0, 0, 0);
    if (!numbers) return;
    __scv_h = numbers;
    __scv_q = once;
    if (later) return;
    __scv_s[0] = 1;
    once->log = __scv_file_of(path, at, 'l', 4);
    __scv_s[1] = once->log != (void *)~(__scv_size)0;
    __scv_s[2] = __scv_getpid();
    __scv_t = __scv_now(0);
    /* Which process started this one the system does not say: the nearest that
       records left its number for it. */
    __scv_letters(name, 0, "SUPERCOV_CPP_PARENT");
    at = (unsigned)GetEnvironmentVariableW(name, path, 24);
    end = 0;
    while (end < at && at < 24) {
        text[end] = (char)path[end];
        end++;
    }
    text[end++] = ' ';
    __scv_flush(0, text, end);
    text[__scv_digits(text, 0, (__scv_wide)(unsigned)__scv_getpid())] = 0;
    __scv_letters(path, 0, text);
    SetEnvironmentVariableW(name, path);
    at = (unsigned)GetCurrentDirectoryW(4096, path);
    if (at < 4096) __scv_flush(10, (const char *)path, at * 2);
    at = 0;
    while (GetCommandLineW()[at]) at++;
    __scv_flush(11, (const char *)GetCommandLineW(), at * 2);
#ifdef __SCV_MUTANTS
    __scv_again(0);
#endif
    atexit(__scv_finish);
}
#ifdef _MSC_VER
/* Not `.CRT$XCU`, where the program's own globals are: once that is named,
   Visual Studio 2019 sets them up in another order. */
#pragma section(".CRT$XCB", read)
#pragma section(".CRT$XCT", read)
__declspec(selectany) __declspec(allocate(".CRT$XCB")) void(__cdecl *__scv_starts)(void) = __scv_start;
#ifdef _WIN64
#pragma comment(linker, "/include:__scv_starts")
#define __SCV_KEPT __pragma(comment(linker, "/include:__scv_programs"))
#else
#pragma comment(linker, "/include:___scv_starts")
#define __SCV_KEPT __pragma(comment(linker, "/include:___scv_programs"))
#endif
#else
static __attribute__((constructor(101))) void __scv_starts(void) { __scv_start(); }
#endif
#else
/* Runs before anything of the program does, once for each file of it: the first
   one counts. */
__attribute__((weak, visibility("default"), __SCV_FIRST(constructor))) void __scv_start(int argc, char **argv, char **environment) {
    char path[4096];
    const char *folder;
    unsigned at = 0, end;
    int i, file, pid;
    if (__scv_s[0]) return;
    __scv_s[0] = 1;
#ifdef __SCV_MUTANTS
    __scv_switch();
#else
    (void)environment;
#endif
    folder = __scv_getenv("SUPERCOV_CPP_EVIDENCE");
    if (!folder) return;
    pid = __scv_getpid();
    while (folder[at] && at < 4000) {
        path[at] = folder[at];
        at++;
    }
    path[at++] = '/';
    at = __scv_digits(path, at, (__scv_wide)pid);
    path[at++] = '-';
    at = __scv_digits(path, at, __scv_now(0));
    path[at++] = '.';
    end = at;
    path[end] = 'm';
    path[end + 1] = 0;
#ifdef __APPLE__
    file = __scv_open(path, 0x1000A02, 0600);
#else
    file = __scv_open(path, 0x800C2, 0600);
#endif
    if (file < 0) return;
    /* What a process that is killed ran is in the file all the same. */
    if (!__scv_ftruncate(file, __SCV_N)) __scv_mmap(__scv_h, __SCV_N, 3, 0x11, file, 0);
    __scv_close(file);
    path[end] = 'l';
#ifdef __APPLE__
    __scv_s[1] = __scv_open(path, 0x1000A09, 0600);
#else
    __scv_s[1] = __scv_open(path, 0x804C1, 0600);
#endif
    __scv_s[2] = pid;
    __scv_t = __scv_now(0);
    at = __scv_digits(path, 0, (__scv_wide)__scv_getppid());
    path[at++] = ' ';
    if (!__scv_getcwd(path + at, sizeof path - at)) path[at] = 0;
    __scv_flush(0, path, __scv_length(path));
    for (i = 0; i < argc; i++) __scv_flush(1, argv[i], __scv_length(argv[i]));
#ifdef __SCV_MUTANTS
    __scv_again(environment);
#endif
#if defined(__linux__) || defined(__APPLE__)
    __scv_ancestors();
#endif
#ifdef __linux__
    if (__scv_on_exit) __scv_on_exit(__scv_exits, 0);
#endif
}

__attribute__((weak, visibility("default"), __SCV_FIRST(destructor))) void __scv_finish(void) {
    char text[24];
    if (__scv_s[0] != 1) return;
    __scv_s[0] = 2;
    /* The status it ends with, where the C library says. */
    __scv_flush(6, text, __scv_s[5] ? __scv_digits(text, 0, (__scv_wide)(unsigned)(__scv_s[5] - 1)) : 0);
}

#endif

/* What the hooks of the test frameworks call. */
__SCV_SHARED int __scv_reports(int framework) {
    if (__scv_s[3]) return 0;
    __scv_s[3] = 1;
    __scv_s[4] = framework;
    return 1;
}
/* The file a test is in, on a line of its own, and what it is called. What ran
   until now ran outside of it. */
__SCV_SHARED void __scv_begins(const char *file, const char *test) {
    char text[4096];
    unsigned at = 0;
#ifdef __SCV_MUTANTS
    __scv_told(file, test);
#endif
    while (file && *file && at < 2048) text[at++] = *file++;
    text[at++] = '\n';
    while (test && *test && at < sizeof text) text[at++] = *test++;
    __scv_flush(4, text, at);
}
/* At the end of a file with a `main`: the program is of this file. */
#ifdef _MSC_VER
#ifdef __cplusplus
#define __SCV_C extern "C"
#else
#define __SCV_C
#endif
#define __SCV_PROGRAM(file) \
    static void __cdecl __scv_program(void) { __scv_flush(7, file, __scv_length(file)); } \
    __SCV_C __declspec(selectany) __declspec(allocate(".CRT$XCT")) void(__cdecl *__scv_programs)(void) = __scv_program; \
    __SCV_KEPT
#else
#define __SCV_PROGRAM(file) static __attribute__((constructor)) void __scv_program(void) { __scv_flush(7, file, __scv_length(file)); }
#endif
/* `p` for one that passed, `f` that failed, `s` that was skipped. */
__SCV_SHARED void __scv_ends(char how) {
#ifdef __SCV_MUTANTS
    __scv_settled(how);
#endif
    __scv_flush(5, &how, 1);
}

#ifdef __cplusplus
}
#endif
#endif

/* Threads that keep writing to one line of memory wait for each other, so where
   a project starts any, a probe reads before it writes. */
#ifdef __SCV_THREADS
#define __SCV_HIT(n) (__scv_h[n] || (__scv_h[n] = 1))
#define __SCV_X(n) if (!__scv_h[n]) __scv_h[n] = 1
#else
#define __SCV_HIT(n) (__scv_h[n] = 1)
#define __SCV_X(n) (void)(__scv_h[n] = 1)
#endif

/* In an unoptimized C++ build each use of a template would emit the
   read, test and store for every probe. Share the store, including the
   ones in guarded expressions. The constant-evaluation check stays at
   the call site so a constant expression never calls the recorder. */
#if defined(__cplusplus) && defined(__GNUC__) && !defined(__OPTIMIZE__) && !defined(_MSC_VER)
extern "C++" {
namespace __scv {
inline void __scv_hit(unsigned n) {
    (void)__SCV_HIT(n);
}
}
}
#undef __SCV_HIT
#undef __SCV_X
#define __SCV_HIT(n) ::__scv::__scv_hit(n)
#define __SCV_X(n) __SCV_HIT(n)
#define __SCV_WAY_INLINE inline
#else
#define __SCV_WAY_INLINE __SCV_ALWAYS
#endif
#define __SCV_T(n) ((void)__SCV_HIT(n), __SCV_ON)
#define __SCV_F(n) ((void)__SCV_HIT(n), __SCV_NO)

/* A decision with too many ways to write each out: every condition adds what
   tells it apart, and the sum is the number of the way. */
#if !defined(_MSC_VER) || defined(__clang__)
#define __SCV_SB(n) __extension__({ unsigned __scv_n = (n); __SCV_BOOL __scv_r = (
#define __SCV_SE ); (void)__SCV_HIT(__scv_n); __scv_r; })
#define __SCV_OFF(by) (__scv_n += (by), __SCV_NO)
#elif defined(__cplusplus)
/* No statement is part of an expression there, so the sum is in an object that
   is there while the condition is worked out, or until something is thrown. */
extern "C++" {
namespace __scv {
struct sum {
    unsigned n;
    sum *outer;
    static sum *&last() {
        static __declspec(thread) sum *innermost;
        return innermost;
    }
    explicit sum(unsigned first) : n(first), outer(last()) { last() = this; }
    ~sum() {
        if (n != ~0u) last() = outer;
    }
    static bool off(unsigned by) { return last()->n += by, false; }
    static bool ends(bool result) {
        sum *it = last();
        (void)__SCV_HIT(it->n);
        it->n = ~0u;
        last() = it->outer;
        return result;
    }
    bool begins() const { return true; }
};
}
}
#define __SCV_SB(n) (::__scv::sum(n).begins() && ::__scv::sum::ends(
#define __SCV_SE ))
#define __SCV_OFF(by) ::__scv::sum::off(by)
#else
/* The same in C, where nothing is thrown: the sums that are not done yet. */
static __declspec(thread) struct { unsigned at, n[64]; } __scv_sums;
static __inline _Bool __scv_summed(_Bool result) {
    (void)__SCV_HIT(__scv_sums.n[__scv_sums.at-- & 63]);
    return result;
}
#define __SCV_SB(n_) (__scv_sums.n[++__scv_sums.at & 63] = (n_), __scv_summed(
#define __SCV_SE ))
#define __SCV_OFF(by) (__scv_sums.n[__scv_sums.at & 63] += (by), __SCV_NO)
#endif

#ifdef __cplusplus
/* The same where the compiler may run the code by itself. */
#ifdef __has_builtin
#if __has_builtin(__builtin_is_constant_evaluated)
#define __SCV_CONSTANT __builtin_is_constant_evaluated()
#endif
#elif defined(__GNUC__) && __GNUC__ == 9 || defined(_MSC_VER) && _MSC_VER >= 1925
#define __SCV_CONSTANT __builtin_is_constant_evaluated()
#endif
#ifndef __SCV_CONSTANT
#define __SCV_CONSTANT false
#endif
#define __SCV_XE(n) (__SCV_CONSTANT ? (void)0 : (void)__SCV_HIT(n))
#define __SCV_XK(n) __SCV_XE(n)
#if !defined(_MSC_VER) || defined(__clang__)
#define __SCV_SEK ); __SCV_XE(__scv_n); __scv_r; })
#else
#define __SCV_SEK __SCV_SE
#endif
extern "C++" {
namespace __scv {
/* Which way a condition went: its number if it held, else the complement. */
#if __SCV_CPP >= 201103L
constexpr
#endif
__SCV_WAY_INLINE bool way(int n) {
    return __SCV_XE(n < 0 ? ~n : n), n >= 0;
}
}
}
#define __SCV_W ::__scv::way
#else
/* A header may be both C and C++. */
/* Let a debug build share the one store between decisions. A logical
   expression in C has type int. */
static __SCV_UNUSED __inline int __scv_way(int n) {
    (void)__SCV_HIT(n < 0 ? ~n : n);
    return n >= 0;
}
#define __SCV_W __scv_way
#define __SCV_XK(n) __SCV_X(n)
#define __SCV_SEK __SCV_SE
#endif
#ifdef __SCV_MUTANTS
#include "scv_mut.h"
#endif
#endif
