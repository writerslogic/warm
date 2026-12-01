// Counts instructions the child executes between its first and second SIGUSR2, by single-stepping (no PMU needed).
// usage: icount <cmd> [args...]   prints "<n>" to stdout; the child's own stdout goes to stderr's fd? no: child stdout is discarded.
#include <stdio.h>
#include <stdlib.h>
#include <signal.h>
#include <sys/ptrace.h>
#include <sys/wait.h>
#include <unistd.h>
#include <fcntl.h>
int main(int argc, char** argv) {
    pid_t pid = fork();
    if (pid == 0) {
        int nul = open("/dev/null", O_WRONLY); dup2(nul, 1);
        ptrace(PTRACE_TRACEME, 0, 0, 0);
        execvp(argv[1], argv + 1);
        _exit(127);
    }
    int st; unsigned long long n = 0; int counting = 0;
    waitpid(pid, &st, 0);  // exec stop
    ptrace(PTRACE_CONT, pid, 0, 0);
    for (;;) {
        waitpid(pid, &st, 0);
        if (WIFEXITED(st) || WIFSIGNALED(st)) break;
        int sig = WSTOPSIG(st), deliver = 0;
        if (sig == SIGUSR2) {
            if (!counting) counting = 1;
            else { printf("%llu\n", n); kill(pid, SIGKILL); waitpid(pid, &st, 0); return 0; }
        } else if (sig != SIGTRAP) deliver = sig;
        if (counting) { n++; ptrace(PTRACE_SINGLESTEP, pid, 0, deliver); }
        else ptrace(PTRACE_CONT, pid, 0, deliver);
    }
    fprintf(stderr, "child ended before second marker\n");
    return 1;
}
