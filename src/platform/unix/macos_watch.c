/* Keep the Darwin kinfo_proc layout on the SDK side of the boundary. */
#include <sys/types.h>
#include <sys/sysctl.h>
#include <stdint.h>
#include <stdlib.h>

size_t hgs_watch_processes(int32_t (*rows)[3], size_t capacity) {
    int mib[] = { CTL_KERN, KERN_PROC, KERN_PROC_ALL, 0 };
    size_t bytes = 0;
    if (sysctl(mib, 4, NULL, &bytes, NULL, 0) || !bytes ||
        bytes / sizeof(struct kinfo_proc) > capacity) return 0;

    struct kinfo_proc *list = malloc(bytes);
    if (!list) return 0;
    size_t count = 0;
    /* A growing process list can exhaust the sizing call's allowance.
     * Discard partial snapshots and let the caller use ps. */
    size_t used = bytes;
    if (sysctl(mib, 4, list, &used, NULL, 0) == 0 &&
        used <= bytes && used % sizeof(*list) == 0) {
        count = used / sizeof(*list);
        for (size_t i = 0; i < count; ++i) {
            rows[i][0] = list[i].kp_proc.p_pid;
            rows[i][1] = list[i].kp_eproc.e_ppid;
            rows[i][2] = list[i].kp_eproc.e_pgid;
        }
    }
    free(list);
    return count;
}
