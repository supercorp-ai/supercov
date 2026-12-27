/* What `scv_rt.h` stands on where the program is one of Windows, under the
   names it has for the C library of other systems.

   A program and its libraries each have a copy of all there is here, so what a
   process has only once is in memory that they find by the process's number.
   The system's functions are declared as `windows.h` does, for a file that
   includes that too. */
#ifndef __SCV_WIN_H
#define __SCV_WIN_H

#if defined(__cplusplus) && (!defined(_MSC_VER) || defined(_NATIVE_WCHAR_T_DEFINED))
typedef wchar_t __scv_letter;
#else
typedef unsigned short __scv_letter;
#endif

#ifdef _WIN64
typedef unsigned long long __scv_size;
#else
typedef unsigned long __scv_size;
#endif

#ifdef __cplusplus
extern "C" {
#endif
struct _SECURITY_ATTRIBUTES;
struct _OVERLAPPED;
struct _FILETIME;
__declspec(dllimport) void *__stdcall CreateFileW(const __scv_letter *, unsigned long, unsigned long, struct _SECURITY_ATTRIBUTES *, unsigned long, unsigned long, void *);
__declspec(dllimport) int __stdcall WriteFile(void *, const void *, unsigned long, unsigned long *, struct _OVERLAPPED *);
__declspec(dllimport) int __stdcall CloseHandle(void *);
__declspec(dllimport) void *__stdcall CreateFileMappingW(void *, struct _SECURITY_ATTRIBUTES *, unsigned long, unsigned long, unsigned long, const __scv_letter *);
__declspec(dllimport) void *__stdcall MapViewOfFile(void *, unsigned long, unsigned long, unsigned long, __scv_size);
__declspec(dllimport) unsigned long __stdcall GetCurrentProcessId(void);
__declspec(dllimport) unsigned long __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall GetSystemTimePreciseAsFileTime(struct _FILETIME *);
__declspec(dllimport) unsigned long __stdcall GetEnvironmentVariableW(const __scv_letter *, __scv_letter *, unsigned long);
__declspec(dllimport) int __stdcall SetEnvironmentVariableW(const __scv_letter *, const __scv_letter *);
__declspec(dllimport) unsigned long __stdcall GetCurrentDirectoryW(unsigned long, __scv_letter *);
__declspec(dllimport) __scv_letter *__stdcall GetCommandLineW(void);
int __cdecl atexit(void(__cdecl *)(void));

/* `s` and `t` are those of `scv_rt.h`; the rest is the log. */
struct __scv_once {
    int s[8];
    __scv_wide t;
    void *log;
};
__declspec(selectany) struct __scv_once __scv_own = {{0}, 0, 0};
__declspec(selectany) struct __scv_once *__scv_q = &__scv_own;
/* Where a program is not asked what it runs, or before it is. */
__declspec(selectany) unsigned char __scv_nowhere[__SCV_N] = {0};
__declspec(selectany) unsigned char *__scv_h = __scv_nowhere;
#define __scv_s (__scv_q->s)
#define __scv_t (__scv_q->t)

__SCV_SHARED int __scv_getpid(void) { return (int)GetCurrentProcessId(); }
/* In nanoseconds since 1970, of the tenths of microseconds since 1601. */
__SCV_SHARED __scv_wide __scv_now(int clock) {
    unsigned long t[2];
    (void)clock;
    GetSystemTimePreciseAsFileTime((struct _FILETIME *)(void *)t);
    return ((((__scv_wide)t[1] << 32) | t[0]) - 116444736000000000ull) * 100;
}
__SCV_SHARED long __scv_write(int file, const void *from, unsigned long length) {
    unsigned long written;
    (void)file;
    return WriteFile(__scv_q->log, from, length, &written, 0) ? (long)written : -1;
}
__SCV_SHARED unsigned __scv_letters(__scv_letter *into, unsigned at, const char *text) {
    while (*text) into[at++] = (__scv_letter)*text++;
    into[at] = 0;
    return at;
}
#ifdef __cplusplus
}
#endif
#endif
