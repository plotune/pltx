/*
 * pltx_rec: a small PLTX revision 3 writer for embedded data loggers. EXPERIMENTAL: not yet run on real hardware.
 *
 * C99, no malloc, no compression library, append-only. All state lives in one `pltx_rec` value whose size is fixed at
 * compile time by the macros below. Every channel is sampled at the same moments: one call to pltx_rec_row() gives one
 * time and one value per channel.
 *
 * Channels are int16 (stored exactly, bit-packed) or, with PLTX_SLOT 4, float32 (stored as binary64).
 *
 * Data reaches storage through your write callback in commits. A commit is written every PLTX_ROUNDS pages and by
 * pltx_rec_commit(). After a power loss, everything up to the last complete commit stays readable; `pltx finalize`
 * removes the incomplete tail and adds the root index.
 *
 * SPDX-License-Identifier: Apache-2.0
 */
#ifndef PLTX_REC_H
#define PLTX_REC_H

#include <stddef.h>
#include <stdint.h>

/* Most channels (1 to 64). */
#ifndef PLTX_MAX_CHANNELS
#define PLTX_MAX_CHANNELS 8
#endif
/* Samples per page (1 to 2048). */
#ifndef PLTX_PAGE
#define PLTX_PAGE 256
#endif
/* Pages per channel in one segment; a commit follows each segment. */
#ifndef PLTX_ROUNDS
#define PLTX_ROUNDS 16
#endif
/* Bytes buffered per value: 2 for int16 channels only, 4 to allow float32 channels. */
#ifndef PLTX_SLOT
#define PLTX_SLOT 2
#endif

/* Define PLTX_SMALL for microcontrollers with very little RAM: a 64-byte CRC table instead of 1 KiB and a smaller
 * write buffer, at about half the checksum speed. A 2-channel build with PLTX_PAGE 32 and PLTX_ROUNDS 4 needs well
 * under 1 KiB of state. Define PLTX_NO_HINT to leave out the short plain-text note written after the catalog. */

#if PLTX_MAX_CHANNELS < 1 || PLTX_MAX_CHANNELS > 64
#error "PLTX_MAX_CHANNELS must be 1 to 64"
#endif
#if PLTX_PAGE < 1 || PLTX_PAGE > 2048
#error "PLTX_PAGE must be 1 to 2048"
#endif
#if PLTX_SLOT != 2 && PLTX_SLOT != 4
#error "PLTX_SLOT must be 2 or 4"
#endif

#ifdef __cplusplus
extern "C" {
#endif

typedef enum { PLTX_INT16 = 0, PLTX_FLOAT32 = 1 } pltx_type;

typedef struct {
    const char *name;  /* required, unique */
    const char *unit;  /* optional, may be NULL */
    pltx_type type;
} pltx_channel;

/* Append `len` bytes to the file. Return 0 on success. Call fsync or the like here if every commit must be durable. */
typedef int (*pltx_write_fn)(void *user, const void *data, size_t len);

typedef enum {
    PLTX_OK = 0,
    PLTX_E_WRITE = 1,   /* the write callback failed; the recorder stops */
    PLTX_E_ARG = 2,     /* invalid argument */
    PLTX_E_TIME = 3,    /* time not finite, or earlier than the previous row */
    PLTX_E_STOPPED = 4  /* an earlier error stopped the recorder */
} pltx_status;

/* Per-page record kept until the segment is committed. */
typedef struct {
    double first, last;
    uint64_t t_at;
    uint32_t t_len;
    uint16_t count;
    uint64_t v_at[PLTX_MAX_CHANNELS];
    uint32_t v_len[PLTX_MAX_CHANNELS];
} pltx_round;

typedef struct {
    pltx_write_fn write;
    void *user;
    uint64_t at;          /* bytes written so far */
    uint64_t prev_commit; /* offset of the last commit block, 0 for none */
    double last_time;
    uint32_t channels;
    uint8_t type[PLTX_MAX_CHANNELS];
    uint16_t fill;        /* rows in the current page */
    uint16_t rounds;      /* pages finished in the current segment */
    int status;
    double times[PLTX_PAGE];
    uint8_t values[PLTX_PAGE * PLTX_MAX_CHANNELS * PLTX_SLOT];
    pltx_round round[PLTX_ROUNDS];
} pltx_rec;

/*
 * Start a recording: writes the header and the catalog. `created` is the file creation time in Unix seconds, or a
 * negative number to leave it out. Times passed to pltx_rec_row are seconds on any one time axis (Unix time lets
 * readers accept dates).
 */
pltx_status pltx_rec_open(pltx_rec *r, pltx_write_fn write, void *user, const pltx_channel *channels, uint32_t count,
                          double created);

/* Add one row: a time and one value per channel. int16 channels read `int16_values`, float32 channels `float_values`
 * (either may be NULL when no channel of that type exists). Times must not decrease. */
pltx_status pltx_rec_row(pltx_rec *r, double time, const int16_t *int16_values, const float *float_values);

/* Write buffered rows and a commit now. Call before closing the file or at a safe point. */
pltx_status pltx_rec_commit(pltx_rec *r);

#ifdef __cplusplus
}
#endif

#endif
