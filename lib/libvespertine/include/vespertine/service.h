#ifndef VESPERTINE_SERVICE_H
#define VESPERTINE_SERVICE_H

#include "system.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct vespertine_service vespertine_service_t;
typedef struct vespertine_result vespertine_result_t;
typedef struct vespertine_stream vespertine_stream_t;

/* sessions are blocking. serialize calls and close on each session */
vespertine_status_t vespertine_service_open(
    const char *path, 
    uintptr_t capability, 
    vespertine_service_t **out);

void vespertine_service_close(vespertine_service_t *session);

/* NULL, 0 => no argument
 * when VESPERTINE_OK is returned, *out owns the reply including a possible remote error. */
vespertine_status_t vespertine_service_call(
    vespertine_service_t *session, 
    uint32_t operation,
    const uint8_t *argument, 
    size_t argument_len, 
    vespertine_result_t **out);

vespertine_status_t vespertine_service_call_stream(
        vespertine_service_t *session,
        uint32_t operation,
        const uint8_t *argument,
        size_t argument_len,
        vespertine_stream_t **out);

/* four outcomes:
 * VESPERTINE_OK, *out = result with remote status 0        => one item 
 * VESPERTINE_OK, *out = NULL                               => end of stream 
 * VESPERTINE_OK, *out = result with nonzero remote status  => producer terminal failure 
 * Nonzero return value, *out = NULL                        => transport/packet error */
vespertine_status_t vespertine_stream_next(
        vespertine_stream_t *stream, 
        vespertine_result_t **out);

void vespertine_stream_close(vespertine_stream_t *stream);

/* zero remote status = success 
 * nonzero remote status = utf-8 encoded error text, no NUL terminator */
vespertine_status_t vespertine_result_view(
    const vespertine_result_t *result, 
    uint32_t *remote_status,
    const uint8_t **bytes, 
    size_t *length);

vespertine_status_t vespertine_result_as_u64(
    const vespertine_result_t *result, 
    uint64_t *out);

void vespertine_result_destroy(vespertine_result_t *result);

/* KERNEL SERVICE WRAPPERS */
vespertine_status_t vespertine_directory_list(
        uintptr_t directory, 
        size_t offset, 
        vespertine_stream_t **out);

#ifdef __cplusplus
}
#endif

#endif
