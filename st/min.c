// min.c: `min exec|wait tool args...`: starts the tool and nothing else.
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>
extern char **environ;
int main(int argc, char **argv) {
  if (!strcmp(argv[1], "exec")) { execv(argv[2], argv + 2); return 127; }
  pid_t p = vfork();
  if (!p) { execv(argv[2], argv + 2); _exit(127); }
  int status; waitpid(p, &status, 0);
  return WIFEXITED(status) ? WEXITSTATUS(status) : 1;
}
