#ifndef VESPERTINE_PIPELINE_H
#define VESPERTINE_PIPELINE_H

#include "system.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct vespertine_byte_reader vespertine_byte_reader_t;

/* The caller owns source and keeps it open until the reader is destroyed
 * use one reader per stream and serialize reads and destruction 
 * use a blocking socket with vespertine_byte_reader_read */
vespertine_status_t vespertine_byte_reader_create(
        uintptr_t source,
        vespertine_byte_reader_t **out);

/* A nonzero capacity requires a writable buffer of that size 
 * on success, *out read is the number of bytes copied
 * with nonzero capacity a successful zero count means EOF */
vespertine_status_t vespertine_byte_reader_read(
        vespertine_byte_reader_t *reader,
        uint8_t *buffer,
        size_t capacity,
        size_t *out_read);

/* Cursor state after a try. RETRY means the wire budget expired and the
 * caller may immediately run another pass after releasing its reader lock.
 * NEEDS_INPUT means further progress requires another socket read. */
typedef uint8_t vespertine_reader_state_t;
enum {
    VESPERTINE_READER_NEEDS_INPUT,
    VESPERTINE_READER_READABLE,
    VESPERTINE_READER_ERROR,
    VESPERTINE_READER_RETRY,
};

/* A zero capacity probes without consuming projected bytes or errors.
 * READABLE includes EOF. For a consuming call, out_state describes what
 * remains after the returned bytes or error have been delivered. */
vespertine_status_t vespertine_byte_reader_try(vespertine_byte_reader_t *reader,
        uint8_t *buffer, size_t capacity, size_t *out_read, vespertine_reader_state_t *out_state);

void vespertine_byte_reader_destroy(vespertine_byte_reader_t *reader);

vespertine_status_t vespertine_publish_bytes(
        uintptr_t sink,
        const uint8_t *buffer,
        size_t length,
        uint8_t nonblocking,
        size_t *out_written);

/* Owned item obtained from a packet fd. */
typedef struct vespertine_packet vespertine_packet_t;

typedef struct {
    uint16_t kind;
    const uint8_t *payload;
    size_t payload_len;
    const uint8_t *display;
    size_t display_len;
} vespertine_packet_view_t;

/* Resolve the current descriptor and share the cursor and O_NONBLOCK with
 * read() and dup aliases. Return an errno value, or zero on success.
 * A successful NULL *out is EOF. EINVAL at a partially consumed byte
 * projection leaves the cursor in place. The caller destroys each item. */
int vespertine_packet_read(int fd, vespertine_packet_t **out);

/* Publish the entire item, including schema declarations and display.
 * Returns an errno value, or zero on success. The caller retains the item. */
int vespertine_packet_write(int fd, const vespertine_packet_t *packet);

/* Pointers borrow storage from the item until it is destroyed. A NULL display
 * means absent; a non-NULL zero-length display means explicitly empty.
 * The display is UTF-8 with an explicit length. */
vespertine_status_t vespertine_packet_view(
        const vespertine_packet_t *packet, vespertine_packet_view_t *out);
void vespertine_packet_destroy(vespertine_packet_t *packet);

#ifdef __cplusplus
}
#endif

#endif
