#ifndef VESPERTINE_LAUNCH_H
#define VESPERTINE_LAUNCH_H

#include "system.h"

#ifdef __cplusplus
extern "C" {
#endif

struct vespertine_launch_grant {
    uintptr_t handle, tag;
    uint8_t rights;
};

struct vespertine_launch {
    uintptr_t launcher, executable, root, cwd, source, sink, report, group;
    uint8_t root_rights, root_below, cwd_rights, cwd_below;
    const char *name;
    const char *invocation_name;
    const char *const *arguments;
    size_t argument_count;
    const struct vespertine_launch_grant *grants;
    size_t grant_count;
    const char *runtime;
    const uint8_t *adapter_data;
    size_t adapter_len;
    const uint8_t *startup;
    size_t startup_len;
    uint64_t caught;
};

/* Borrows all inputs. UINTPTR_MAX means absent for executable (registry lookup),
 * stdio and group. Arguments exclude the optional invocation name. Runtime
 * data applies only to matching images. On success the caller owns a suspended
 * process handle and must resume or terminate it. */
vespertine_status_t vespertine_launch_suspended(
    const struct vespertine_launch *request, size_t size, uintptr_t *process);

#ifdef __cplusplus
}
#endif
#endif
