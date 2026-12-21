/*
 * Test program for pltx_rec. Writes synthetic recordings and, next to each, a plain dump of the rows it gave the
 * writer (`<name>.rows`: per row an f64 time and one f64 per channel, little-endian on the usual hosts) so another
 * reader can compare. Also checks argument and error handling.
 *
 *   rec_test DIR SECONDS     8 int16 channels at 1 kHz (built with the default macros)
 *   rec_test DIR mixed       int16 and float32 channels, partial pages, early commits (built with PLTX_SLOT 4)
 *
 * SPDX-License-Identifier: Apache-2.0
 */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../pltx_rec.h"

#define CHECK(c)                                                       \
    do {                                                               \
        if (!(c)) {                                                    \
            fprintf(stderr, "%s:%d: check failed: %s\n", __FILE__, __LINE__, #c); \
            exit(1);                                                   \
        }                                                              \
    } while (0)

static int file_write(void *user, const void *data, size_t len) {
    return fwrite(data, 1, len, (FILE *)user) == len ? 0 : -1;
}

static int failing_after;
static int fail_write(void *user, const void *data, size_t len) {
    (void)user;
    (void)data;
    (void)len;
    return failing_after-- > 0 ? 0 : -1;
}

static int null_write(void *user, const void *data, size_t len) {
    (void)user;
    (void)data;
    (void)len;
    return 0;
}

static uint32_t rng = 2463534242u;
static uint32_t next(void) {
    rng ^= rng << 13;
    rng ^= rng >> 17;
    rng ^= rng << 5;
    return rng;
}

static FILE *open_out(const char *dir, const char *name) {
    char path[1024];
    FILE *f;
    snprintf(path, sizeof path, "%s/%s", dir, name);
    f = fopen(path, "wb");
    if (!f) {
        perror(path);
        exit(1);
    }
    return f;
}

static void dump(FILE *rows, double t, const double *v, int n) {
    CHECK(fwrite(&t, 8, 1, rows) == 1);
    CHECK(fwrite(v, 8, (size_t)n, rows) == (size_t)n);
}

static pltx_rec rec; /* static: the writer state is meant to live in static memory on a device */

static void errors(void) {
    pltx_channel one[1] = {{"a", NULL, PLTX_INT16}};
    pltx_channel dup[2] = {{"a", NULL, PLTX_INT16}, {"a", NULL, PLTX_INT16}};
    int16_t v[1] = {1};
    pltx_channel latin1[1] = {{"temp", "\xb0" "C", PLTX_INT16}};
    pltx_channel cut[1] = {{"t\xc3", NULL, PLTX_INT16}};
    pltx_channel surrogate[1] = {{"x\xed\xa0\x80", NULL, PLTX_INT16}};
    pltx_channel utf8[1] = {{"temp", "\xc2\xb0" "C", PLTX_INT16}};
    CHECK(pltx_rec_open(&rec, null_write, NULL, latin1, 1, -1) == PLTX_E_ARG);
    CHECK(pltx_rec_row(&rec, 1.0, v, NULL) == PLTX_E_STOPPED); /* a failed open stops the recorder */
    CHECK(pltx_rec_open(&rec, null_write, NULL, cut, 1, -1) == PLTX_E_ARG);
    CHECK(pltx_rec_open(&rec, null_write, NULL, surrogate, 1, -1) == PLTX_E_ARG);
    CHECK(pltx_rec_open(&rec, null_write, NULL, utf8, 1, -1) == PLTX_OK);
    CHECK(pltx_rec_open(&rec, null_write, NULL, one, 1, INFINITY) == PLTX_E_ARG);
    CHECK(pltx_rec_open(&rec, null_write, NULL, one, 1, 1.7e15) == PLTX_E_ARG);
    CHECK(pltx_rec_open(&rec, null_write, NULL, one, 1, NAN) == PLTX_E_ARG);
    CHECK(pltx_rec_open(&rec, null_write, NULL, one, 1, -INFINITY) == PLTX_E_ARG);
    CHECK(pltx_rec_open(&rec, null_write, NULL, one, 0, -1) == PLTX_E_ARG);
    CHECK(pltx_rec_row(&rec, 1.0, v, NULL) == PLTX_E_STOPPED); /* also when open failed before any write */
    CHECK(pltx_rec_commit(&rec) == PLTX_E_STOPPED);
    CHECK(pltx_rec_open(&rec, null_write, NULL, dup, 2, -1) == PLTX_E_ARG);
    CHECK(pltx_rec_open(&rec, null_write, NULL, one, 1, -1) == PLTX_OK);
    CHECK(pltx_rec_row(&rec, 1.0, v, NULL) == PLTX_OK);
    CHECK(pltx_rec_row(&rec, 0.5, v, NULL) == PLTX_E_TIME);
    CHECK(pltx_rec_row(&rec, NAN, v, NULL) == PLTX_E_TIME);
    CHECK(pltx_rec_row(&rec, INFINITY, v, NULL) == PLTX_E_TIME);
    CHECK(pltx_rec_row(&rec, 1.0, NULL, NULL) == PLTX_E_ARG);
    CHECK(rec.commits == (PLTX_PAGE == 1 && PLTX_ROUNDS == 1)); /* one-row segments commit at once */
    CHECK(pltx_rec_commit(&rec) == PLTX_OK);
    CHECK(rec.commits == 1);
    CHECK(pltx_rec_commit(&rec) == PLTX_OK && rec.commits == 1); /* nothing buffered, no commit */
    /* A failing write stops the recorder for good. */
    failing_after = 40;
    CHECK(pltx_rec_open(&rec, fail_write, NULL, one, 1, -1) == PLTX_OK);
    {
        int i, st = PLTX_OK;
        for (i = 0; i < 100000 && st == PLTX_OK; i++) st = pltx_rec_row(&rec, i, v, NULL);
        CHECK(st == PLTX_E_WRITE);
        CHECK(pltx_rec_row(&rec, 1e9, v, NULL) == PLTX_E_STOPPED);
        CHECK(pltx_rec_commit(&rec) == PLTX_E_STOPPED);
    }
#if PLTX_PAGE == 1 && PLTX_ROUNDS == 1
    /* One commit per row: the format's commit limit is reached, and nothing is written after it. */
    CHECK(pltx_rec_open(&rec, null_write, NULL, one, 1, -1) == PLTX_OK);
    {
        long i;
        int st = PLTX_OK;
        uint64_t at = 0;
        for (i = 0; i < 3000000L && st == PLTX_OK; i++) {
            at = rec.at;
            st = pltx_rec_row(&rec, (double)i, v, NULL);
        }
        CHECK(st == PLTX_E_FULL && rec.commits == 2796202u && rec.at == at);
        CHECK(pltx_rec_row(&rec, 1e9, v, NULL) == PLTX_E_STOPPED);
    }
#endif
}

#if PLTX_SLOT == 2
/* 8 int16 channels at 1 kHz: slow waves with a few counts of noise, like 12-bit ADC readings. */
static void sensors(const char *dir, long seconds) {
    static const pltx_channel ch[8] = {
        {"engine.speed", "rpm", PLTX_INT16}, {"coolant.temp", "dC", PLTX_INT16},
        {"battery.voltage", "mV", PLTX_INT16}, {"motor.current", "mA", PLTX_INT16},
        {"pedal.position", "permille", PLTX_INT16}, {"accel.x", "mg", PLTX_INT16},
        {"accel.y", "mg", PLTX_INT16}, {"accel.z", "mg", PLTX_INT16}};
    const double start = 1766300000.0;
    long i, n = seconds * 1000;
    FILE *out = open_out(dir, "sensors.pltx"), *rows = open_out(dir, "sensors.rows");
    CHECK(pltx_rec_open(&rec, file_write, out, ch, 8, start) == PLTX_OK);
    for (i = 0; i < n; i++) {
        double t = start + (double)i / 1000.0, s = (double)i / 1000.0, d[8];
        int16_t v[8];
        int k;
        for (k = 0; k < 8; k++) {
            double wave = 1500.0 * sin(s * (0.01 + 0.07 * k)) + 400.0 * sin(s * (1.3 + k));
            v[k] = (int16_t)(2048.0 + wave + (double)(next() % 9) - 4.0);
            d[k] = v[k];
        }
        CHECK(pltx_rec_row(&rec, t, v, NULL) == PLTX_OK);
        if (seconds <= 120) dump(rows, t, d, 8);
    }
    CHECK(pltx_rec_commit(&rec) == PLTX_OK);
    fclose(out);
    fclose(rows);
}
#else
/* int16 and float32 channels; constant stretches, repeated times, full int16 range, commits mid-page. */
static void mixed(const char *dir) {
    static const pltx_channel ch[5] = {{"gear", NULL, PLTX_INT16},
                                       {"raw", "count", PLTX_INT16},
                                       {"pressure", "bar", PLTX_FLOAT32},
                                       {"flag", NULL, PLTX_INT16},
                                       {"name \"quoted\"\twith tab", "\xc2\xb0" "C", PLTX_FLOAT32}};
    long i;
    double t = 100.0;
    FILE *out = open_out(dir, "mixed.pltx"), *rows = open_out(dir, "mixed.rows");
    CHECK(pltx_rec_open(&rec, file_write, out, ch, 5, -1) == PLTX_OK);
    for (i = 0; i < 20000; i++) {
        int16_t v[5];
        float f[5];
        double d[5];
        if (i % 997 != 0) t += (i / 3000) % 2 ? 0.0005 : 0.25 * (double)(next() % 5);
        v[0] = (int16_t)(i / 4000);
        v[1] = (int16_t)(next() & 0xffff);
        f[2] = (float)(1.0 + 0.001 * (double)(next() % 1000));
        /* Values whose widening to binary64 must not depend on the FPU: denormals, NaN, infinities, -0. */
        if (i % 1000 == 1) {
            static const uint32_t special[6] = {0x00000001u, 0x007FFFFFu, 0x7FC00000u, 0xFF800000u, 0x80000000u,
                                                0x80000001u};
            memcpy(&f[2], &special[(i / 1000) % 6], 4);
        }
        v[3] = (int16_t)(i > 5000 && i < 9000);
        f[4] = i % 50 < 25 ? 21.5f : -0.0f;
        d[0] = v[0];
        d[1] = v[1];
        d[2] = f[2];
        d[3] = v[3];
        d[4] = f[4];
        CHECK(pltx_rec_row(&rec, t, v, f) == PLTX_OK);
        dump(rows, t, d, 5);
        if (i == 0 || i == 777 || i == 4095 || i == 12345) CHECK(pltx_rec_commit(&rec) == PLTX_OK);
    }
    CHECK(pltx_rec_commit(&rec) == PLTX_OK);
    CHECK(pltx_rec_commit(&rec) == PLTX_OK); /* nothing buffered: no new commit */
    fclose(out);
    fclose(rows);
}
#endif

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "usage: rec_test DIR SECONDS|mixed\n");
        return 2;
    }
    errors();
#if PLTX_SLOT == 2
    sensors(argv[1], atol(argv[2]));
#else
    mixed(argv[1]);
#endif
    printf("sizeof(pltx_rec) = %lu bytes\n", (unsigned long)sizeof(pltx_rec));
    return 0;
}
