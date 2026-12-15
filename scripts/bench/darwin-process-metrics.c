#include <libproc.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    pid_t pid = (pid_t)strtol(argv[1], NULL, 10);
    struct rusage_info_v4 info;
    if (proc_pid_rusage(pid, RUSAGE_INFO_V4, (rusage_info_t *)&info) != 0) return 1;
    printf("%llu %llu\n",
           (unsigned long long)info.ri_diskio_bytesread,
           (unsigned long long)info.ri_interval_max_phys_footprint);
    return 0;
}
