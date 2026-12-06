/* Loaded only into the isolated Switch fixture and fenced to its CLI PID. */
#include <limits.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

static int cut_is(const char *point) {
    const char *owner = getenv("SWITCH_CUT_PID");
    const char *cut = getenv("SWITCH_CUT");
    return owner && cut && strtol(owner, NULL, 10) == getpid() && !strcmp(cut, point);
}

ssize_t write(int fd, const void *buf, size_t count) {
    if (fd == STDOUT_FILENO && count >= sizeof("hgs: paused") - 1
        && cut_is("pause") && !memcmp(buf, "hgs: paused", sizeof("hgs: paused") - 1))
        kill(getpid(), SIGKILL);
    if (fd == STDOUT_FILENO && count >= sizeof("hgs: switched") - 1
        && cut_is("complete") && !memcmp(buf, "hgs: switched", sizeof("hgs: switched") - 1))
        kill(getpid(), SIGKILL);
    return syscall(SYS_write, fd, buf, count);
}

int fsync(int fd) {
    static int handoff_writes;
    int status = syscall(SYS_fsync, fd);
    if (status == 0 && (cut_is("publish") || cut_is("pause-admit"))) {
        char path[PATH_MAX], directory[PATH_MAX], descriptor[32];
        int pause_admit = cut_is("pause-admit");
        snprintf(descriptor, sizeof(descriptor), "/proc/self/fd/%d", fd);
        snprintf(directory, sizeof(directory), "%s/%s", getenv("HGS_STATE_DIR"),
                 pause_admit ? "switch-handoffs/by-run" : "archives");
        ssize_t size = readlink(descriptor, path, sizeof(path) - 1);
        if (size >= 0) {
            path[size] = '\0';
            /* Reserve, admit, Ready, then Pause admission, before touching the source. */
            if (!strcmp(path, directory) && (!pause_admit || ++handoff_writes == 4))
                kill(getpid(), SIGKILL);
        }
    }
    return status;
}
