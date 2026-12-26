// spawn.c: `spawn n program args...`: starts it n times, one after the other; median and mean wall time, processor time and page faults of each.
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e3 + t.tv_nsec / 1e6; }
static int less(const void *a, const void *b) { double x = *(double *)a, y = *(double *)b; return x < y ? -1 : x > y; }
int main(int argc, char **argv) {
  int n = atoi(argv[1]); double *t = malloc(n * sizeof *t), sum = 0;
  for (int i = 0; i < n; i++) {
    double began = now(); pid_t p = vfork();
    if (!p) { int null = open("/dev/null", O_RDWR); dup2(null, 0); dup2(null, 1); dup2(null, 2); execv(argv[2], argv + 2); _exit(127); }
    int status; waitpid(p, &status, 0); t[i] = now() - began; sum += t[i];
  }
  struct rusage u; getrusage(RUSAGE_CHILDREN, &u);
  qsort(t, n, sizeof *t, less);
  printf("median %.3f ms  mean %.3f  processor %.3f (user %.3f, system %.3f)  page faults %ld\n", t[n / 2], sum / n,
         (u.ru_utime.tv_sec + u.ru_stime.tv_sec) * 1e3 / n + (u.ru_utime.tv_usec + u.ru_stime.tv_usec) / 1e3 / n,
         (u.ru_utime.tv_sec * 1e3 + u.ru_utime.tv_usec / 1e3) / n, (u.ru_stime.tv_sec * 1e3 + u.ru_stime.tv_usec / 1e3) / n, u.ru_minflt / n);
}
