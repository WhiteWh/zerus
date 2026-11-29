/* Private test barrier before an owned helper enters Rust or its lease. */
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#if defined(__APPLE__)
#include <crt_externs.h>
#else
#include <fcntl.h>
#endif

static int worker_name(const char *name) {
    return !strcmp(name, "listing-metadata-worker") ||
           !strcmp(name, "archive-catalog-worker");
}

static int is_worker(void) {
#if defined(__APPLE__)
    char **args = *_NSGetArgv();
    return *_NSGetArgc() >= 3 && !strcmp(args[1], "__state") &&
           worker_name(args[2]);
#else
    char args[4096] = {0};
    int fd = open("/proc/self/cmdline", O_RDONLY);
    if (fd < 0) return 0;
    ssize_t n = read(fd, args, sizeof(args) - 1);
    close(fd);
    if (n <= 0) return 0;
    char *first = args + strlen(args) + 1;
    if (first >= args + n || strcmp(first, "__state")) return 0;
    char *second = first + strlen(first) + 1;
    return second < args + n && worker_name(second);
#endif
}

__attribute__((constructor)) static void pause_private_helper(void) {
    if (!is_worker()) return;
    const char *ready = getenv("ZERUS_ARCHIVE_TEST_READY_FD");
    const char *release = getenv("ZERUS_ARCHIVE_TEST_RELEASE_FD");
    if (!ready || !release) return;
    int ready_fd = atoi(ready), release_fd = atoi(release);
    if (write(ready_fd, "R", 1) != 1) _exit(97);
    close(ready_fd);
    char value = 0;
    ssize_t n;
    do { n = read(release_fd, &value, 1); } while (n < 0 && errno == EINTR);
    close(release_fd);
    /* Closing the private release pipe also settles the helper on test error. */
    if (n != 1 || value != 'R') _exit(98);
}
