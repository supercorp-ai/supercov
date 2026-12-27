// What a directory of N links costs on this file system: by path or relative to the directory, with a long absolute text
// or a short relative one, by one thread or four.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

enum { N = 1500, ROUNDS = 15 };
static char at[4096];
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e3 + t.tv_nsec / 1e6; }
static int compare(const void *a, const void *b) { double x = *(double *)a, y = *(double *)b; return x < y ? -1 : x > y; }
static double median(double *v, int n) { qsort(v, n, sizeof *v, compare); return v[n / 2]; }
static void die(const char *what) { perror(what); exit(1); }

static void make_path(const char *text, int fast) {
  char path[5000], to[5000];
  int fd = fast ? open(at, O_RDONLY | O_DIRECTORY) : -1;
  for (int i = 0; i < N; i++) {
    snprintf(to, sizeof to, "%s/p%d", text, i);
    if (fast) { snprintf(path, sizeof path, "p%d", i); if (symlinkat(to, fd, path)) die("symlinkat"); }
    else { snprintf(path, sizeof path, "%s/p%d", at, i); if (symlink(to, path)) die("symlink"); }
  }
  if (fast) close(fd);
}
static void drop(int fast) {
  char path[5000];
  int fd = fast ? open(at, O_RDONLY | O_DIRECTORY) : -1;
  for (int i = 0; i < N; i++) {
    if (fast) { snprintf(path, sizeof path, "p%d", i); if (unlinkat(fd, path, 0)) die("unlinkat"); }
    else { snprintf(path, sizeof path, "%s/p%d", at, i); if (unlink(path)) die("unlink"); }
  }
  if (fast) close(fd);
}
struct part { int from, to, fast; };
static void *read_part(void *p) {
  struct part *part = p;
  char path[5000], text[5000];
  int fd = part->fast ? open(at, O_RDONLY | O_DIRECTORY) : -1;
  long sum = 0;
  for (int i = part->from; i < part->to; i++) {
    ssize_t n;
    if (part->fast) { snprintf(path, sizeof path, "p%d", i); n = readlinkat(fd, path, text, sizeof text); }
    else { snprintf(path, sizeof path, "%s/p%d", at, i); n = readlink(path, text, sizeof text); }
    if (n < 0) die("readlink");
    sum += n;
  }
  if (part->fast) close(fd);
  return (void *)sum;
}
static void read_all(int fast, int threads) {
  pthread_t started[8]; struct part parts[8];
  for (int k = 0; k < threads; k++) {
    parts[k] = (struct part){ N * k / threads, N * (k + 1) / threads, fast };
    if (threads == 1) read_part(&parts[k]);
    else pthread_create(&started[k], NULL, read_part, &parts[k]);
  }
  if (threads > 1) for (int k = 0; k < threads; k++) pthread_join(started[k], NULL);
}
static void list(void) {
  DIR *d = opendir(at); long n = 0;
  while (readdir(d)) n++;
  closedir(d);
  if (n != N + 2) die("count");
}
int main(int argc, char **argv) {
  snprintf(at, sizeof at, "%s", argv[1]);
  const char *texts[3] = { argv[2], argv[3], argv[4] };
  for (int t = 0; t < 3; t++) {
    double v[8][ROUNDS];
    for (int r = 0; r < ROUNDS; r++) {
      double a = now(); make_path(texts[t], 0); v[0][r] = now() - a;
      a = now(); list(); v[1][r] = now() - a;
      a = now(); read_all(0, 1); v[2][r] = now() - a;
      a = now(); read_all(1, 1); v[3][r] = now() - a;
      a = now(); read_all(1, 4); v[4][r] = now() - a;
      a = now(); drop(0); v[5][r] = now() - a;
      a = now(); make_path(texts[t], 1); v[6][r] = now() - a;
      a = now(); drop(1); v[7][r] = now() - a;
    }
    printf("text of %3zu characters, %d links, ms: make %.1f, by the directory %.1f | list %.2f | read %.2f, by the directory %.2f, with 4 threads %.2f | remove %.1f, by the directory %.1f\n",
           strlen(texts[t]) + 6, N, median(v[0], ROUNDS), median(v[6], ROUNDS), median(v[1], ROUNDS), median(v[2], ROUNDS),
           median(v[3], ROUNDS), median(v[4], ROUNDS), median(v[5], ROUNDS), median(v[7], ROUNDS));
  }
  return 0;
}
