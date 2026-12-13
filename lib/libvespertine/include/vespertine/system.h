#ifndef VESPERTINE_SYSTEM_H
#define VESPERTINE_SYSTEM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef uint32_t vespertine_status_t;

#define VESPERTINE_OK UINT32_C(0)
#define VESPERTINE_SYSINFO_ABI UINT32_C(1)

struct vespertine_sysinfo {
    uint32_t abi_version;
    uint32_t struct_size;

    uint32_t online_logical_cpus;
    uint32_t kernel_name_len;
    uint32_t kernel_version_len;
    uint32_t kernel_commit_len;
    uint32_t architecture_len;
    uint32_t cpu_model_len;

    uint64_t uptime_ns;
    uint64_t managed_memory_bytes;
    uint64_t free_memory_bytes;
    uint64_t total_root_bytes;
    uint64_t free_root_bytes;

    uint8_t kernel_name[32];
    uint8_t kernel_version[64];
    uint8_t kernel_commit[64];
    uint8_t architecture[16];
    uint8_t cpu_model[128];
};

/*
 * writes a sysinfo snapshot on success. pass sizeof(*out) as out_size
 * returns VESPERTINE_OK on success or a native vespertine error code
 * on failure, *out is unchanged
 */
vespertine_status_t vespertine_system_get_snapshot(
    struct vespertine_sysinfo *out,
    size_t out_size);

/*
 * fills buffer[0..len] with random bytes, waiting until the kernel
 * generator is ready. len 0 just waits.
 * returns VESPERTINE_OK or a native vespertine error code
 */
vespertine_status_t vespertine_get_random(void *buffer, size_t len);

#ifdef __cplusplus
}
#endif

#endif
