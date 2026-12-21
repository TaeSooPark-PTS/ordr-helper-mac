#include <libproc.h>
#include <mach-o/loader.h>
#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>

static const char kWc3BinarySuffix[] = "/Warcraft III.app/Contents/MacOS/Warcraft III";

/// Cheap re-check of a previously found PID: returns `pid` (and fills `out_path`) if it is still
/// the Warcraft III game binary, or 0 if it exited / the PID was reused by another process.
int32_t wc3_check_pid(int32_t pid, char *out_path, size_t out_path_cap) {
    if (pid <= 0) {
        return 0;
    }
    char pathbuf[PROC_PIDPATHINFO_MAXSIZE];
    int len = proc_pidpath((pid_t)pid, pathbuf, sizeof(pathbuf));
    if (len <= 0 || strstr(pathbuf, kWc3BinarySuffix) == NULL) {
        return 0;
    }
    if (out_path && out_path_cap > 0) {
        size_t copy_len = (size_t)len < (out_path_cap - 1) ? (size_t)len : (out_path_cap - 1);
        memcpy(out_path, pathbuf, copy_len);
        out_path[copy_len] = '\0';
    }
    return pid;
}

/// Find the PID and executable path of a running Warcraft III process using libproc (zero AppKit overhead).
/// Returns PID > 0 if found, or 0 if not running.
int32_t wc3_find_process(char *out_path, size_t out_path_cap) {
    int needed = proc_listallpids(NULL, 0);
    if (needed <= 0) {
        return 0;
    }
    int count = needed + 64;
    pid_t *pids = (pid_t *)malloc((size_t)count * sizeof(pid_t));
    if (!pids) {
        return 0;
    }
    int actual = proc_listallpids(pids, count * (int)sizeof(pid_t));
    int32_t found_pid = 0;
    char pathbuf[PROC_PIDPATHINFO_MAXSIZE];

    for (int i = 0; i < actual; i++) {
        pid_t pid = pids[i];
        if (pid <= 0) continue;
        int len = proc_pidpath(pid, pathbuf, sizeof(pathbuf));
        if (len <= 0) continue;
        // Match the actual Warcraft III game binary (exclude Warcraft III Launcher)
        if (strstr(pathbuf, kWc3BinarySuffix) != NULL) {
            found_pid = (int32_t)pid;
            if (out_path && out_path_cap > 0) {
                size_t copy_len = (size_t)len < (out_path_cap - 1) ? (size_t)len : (out_path_cap - 1);
                memcpy(out_path, pathbuf, copy_len);
                out_path[copy_len] = '\0';
            }
            break;
        }
    }
    free(pids);
    return found_pid;
}

static uint64_t find_x86_64_exec_base(mach_port_t task) {
    mach_vm_address_t addr = 0;
    mach_vm_size_t size = 0;
    natural_t depth = 0;

    for (int i = 0; i < 16384; i++) {
        struct vm_region_submap_info_64 info;
        mach_msg_type_number_t count = VM_REGION_SUBMAP_INFO_COUNT_64;
        kern_return_t kr = mach_vm_region_recurse(
            task,
            &addr,
            &size,
            &depth,
            (vm_region_recurse_info_t)&info,
            &count
        );
        if (kr != KERN_SUCCESS) {
            break;
        }
        if (info.is_submap) {
            depth++;
            continue;
        }
        if ((info.protection & VM_PROT_READ) != 0 &&
            size >= sizeof(struct mach_header_64) &&
            addr >= 0x100000000ULL &&
            addr < 0x700000000000ULL) {
            struct mach_header_64 hdr;
            mach_vm_size_t out_size = 0;
            if (mach_vm_read_overwrite(
                    task,
                    addr,
                    sizeof(hdr),
                    (mach_vm_address_t)&hdr,
                    &out_size
                ) == KERN_SUCCESS &&
                out_size == sizeof(hdr)) {
                if (hdr.magic == MH_MAGIC_64 &&
                    hdr.filetype == MH_EXECUTE &&
                    hdr.cputype == CPU_TYPE_X86_64) {
                    return (uint64_t)addr;
                }
            }
        }
        if (size == 0) {
            break;
        }
        addr += size;
    }
    return 0;
}

int32_t wc3_attach(int32_t pid, uint32_t *out_task, uint64_t *out_base) {
    if (!out_task || !out_base || pid <= 0) {
        return KERN_INVALID_ARGUMENT;
    }
    *out_task = MACH_PORT_NULL;
    *out_base = 0;

    mach_port_t task = MACH_PORT_NULL;
    kern_return_t kr = task_for_pid(mach_task_self(), (pid_t)pid, &task);
    if (kr != KERN_SUCCESS) {
        return kr;
    }
    uint64_t base = find_x86_64_exec_base(task);
    if (base == 0) {
        mach_port_deallocate(mach_task_self(), task);
        return KERN_FAILURE;
    }
    *out_task = (uint32_t)task;
    *out_base = base;
    return KERN_SUCCESS;
}

void wc3_detach(uint32_t task) {
    if (task != MACH_PORT_NULL) {
        mach_port_deallocate(mach_task_self(), (mach_port_t)task);
    }
}

int32_t wc3_read_bytes(uint32_t task, uint64_t addr, void *buf, size_t len) {
    if (task == MACH_PORT_NULL || addr == 0 || !buf || len == 0) {
        return 0;
    }
    mach_vm_size_t out_size = 0;
    kern_return_t kr = mach_vm_read_overwrite(
        (mach_port_t)task,
        (mach_vm_address_t)addr,
        (mach_vm_size_t)len,
        (mach_vm_address_t)buf,
        &out_size
    );
    return (kr == KERN_SUCCESS && out_size == (mach_vm_size_t)len) ? 1 : 0;
}

/// Read-only physical memory footprint of the Warcraft III process in MiB (via libproc).
/// Used to warn the player before long-session WC3 memory leaks cause a Fatal Error.
uint32_t wc3_process_memory_mb(int32_t pid) {
    if (pid <= 0) {
        return 0;
    }
    struct rusage_info_v4 ri;
    memset(&ri, 0, sizeof(ri));
    if (proc_pid_rusage((pid_t)pid, RUSAGE_INFO_V4, (rusage_info_t *)&ri) != 0) {
        return 0;
    }
    return (uint32_t)(ri.ri_phys_footprint / (1024ULL * 1024ULL));
}
