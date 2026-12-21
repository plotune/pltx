/*
 * pltx_rec: a small PLTX revision 3 writer. See pltx_rec.h and FORMAT.md.
 *
 * Every block starts with a CRC32 of its content, so each block is generated twice: once to count its length and
 * checksum, once to write it. Nothing is assembled in memory beyond the page buffers in `pltx_rec`. Zstandard frames
 * are written with raw and run-length blocks only, which every Zstandard decoder reads and which need no compressor.
 *
 * SPDX-License-Identifier: Apache-2.0
 */
#include "pltx_rec.h"

#include <string.h>

/* Times and values are stored as binary64. On AVR, build with -mdouble=64 (avr-gcc 10 or later). */
typedef char pltx_needs_64_bit_double[sizeof(double) == 8 ? 1 : -1];

#if PLTX_ROUNDS < 1 || PLTX_ROUNDS * PLTX_MAX_CHANNELS * 44 > 131072
#error "PLTX_ROUNDS * PLTX_MAX_CHANNELS * 44 must fit one 128 KiB Zstandard block"
#endif

/* ---- CRC32 (IEEE) ---- */

/* Constant tables: they live in flash, need no start-up code and are safe to share between tasks and cores. */
#ifdef PLTX_SMALL
/* 16 entries (64 bytes) instead of 256 (1 KiB), at about half the speed. */
static const uint32_t crc_nib[16] = {0x00000000u, 0x1DB71064u, 0x3B6E20C8u, 0x26D930ACu, 0x76DC4190u, 0x6B6B51F4u,
                                     0x4DB26158u, 0x5005713Cu, 0xEDB88320u, 0xF00F9344u, 0xD6D6A3E8u, 0xCB61B38Cu,
                                     0x9B64C2B0u, 0x86D3D2D4u, 0xA00AE278u, 0xBDBDF21Cu};

static uint32_t crc_update(uint32_t crc, const uint8_t *p, size_t n) {
    size_t i;
    crc = ~crc;
    for (i = 0; i < n; i++) {
        crc = crc_nib[(crc ^ p[i]) & 15] ^ (crc >> 4);
        crc = crc_nib[(crc ^ ((uint32_t)p[i] >> 4)) & 15] ^ (crc >> 4);
    }
    return ~crc;
}
#define PLTX_STAGE 16
#else
static const uint32_t crc_tab[256] = {
    0x00000000u, 0x77073096u, 0xEE0E612Cu, 0x990951BAu, 0x076DC419u, 0x706AF48Fu,
    0xE963A535u, 0x9E6495A3u, 0x0EDB8832u, 0x79DCB8A4u, 0xE0D5E91Eu, 0x97D2D988u,
    0x09B64C2Bu, 0x7EB17CBDu, 0xE7B82D07u, 0x90BF1D91u, 0x1DB71064u, 0x6AB020F2u,
    0xF3B97148u, 0x84BE41DEu, 0x1ADAD47Du, 0x6DDDE4EBu, 0xF4D4B551u, 0x83D385C7u,
    0x136C9856u, 0x646BA8C0u, 0xFD62F97Au, 0x8A65C9ECu, 0x14015C4Fu, 0x63066CD9u,
    0xFA0F3D63u, 0x8D080DF5u, 0x3B6E20C8u, 0x4C69105Eu, 0xD56041E4u, 0xA2677172u,
    0x3C03E4D1u, 0x4B04D447u, 0xD20D85FDu, 0xA50AB56Bu, 0x35B5A8FAu, 0x42B2986Cu,
    0xDBBBC9D6u, 0xACBCF940u, 0x32D86CE3u, 0x45DF5C75u, 0xDCD60DCFu, 0xABD13D59u,
    0x26D930ACu, 0x51DE003Au, 0xC8D75180u, 0xBFD06116u, 0x21B4F4B5u, 0x56B3C423u,
    0xCFBA9599u, 0xB8BDA50Fu, 0x2802B89Eu, 0x5F058808u, 0xC60CD9B2u, 0xB10BE924u,
    0x2F6F7C87u, 0x58684C11u, 0xC1611DABu, 0xB6662D3Du, 0x76DC4190u, 0x01DB7106u,
    0x98D220BCu, 0xEFD5102Au, 0x71B18589u, 0x06B6B51Fu, 0x9FBFE4A5u, 0xE8B8D433u,
    0x7807C9A2u, 0x0F00F934u, 0x9609A88Eu, 0xE10E9818u, 0x7F6A0DBBu, 0x086D3D2Du,
    0x91646C97u, 0xE6635C01u, 0x6B6B51F4u, 0x1C6C6162u, 0x856530D8u, 0xF262004Eu,
    0x6C0695EDu, 0x1B01A57Bu, 0x8208F4C1u, 0xF50FC457u, 0x65B0D9C6u, 0x12B7E950u,
    0x8BBEB8EAu, 0xFCB9887Cu, 0x62DD1DDFu, 0x15DA2D49u, 0x8CD37CF3u, 0xFBD44C65u,
    0x4DB26158u, 0x3AB551CEu, 0xA3BC0074u, 0xD4BB30E2u, 0x4ADFA541u, 0x3DD895D7u,
    0xA4D1C46Du, 0xD3D6F4FBu, 0x4369E96Au, 0x346ED9FCu, 0xAD678846u, 0xDA60B8D0u,
    0x44042D73u, 0x33031DE5u, 0xAA0A4C5Fu, 0xDD0D7CC9u, 0x5005713Cu, 0x270241AAu,
    0xBE0B1010u, 0xC90C2086u, 0x5768B525u, 0x206F85B3u, 0xB966D409u, 0xCE61E49Fu,
    0x5EDEF90Eu, 0x29D9C998u, 0xB0D09822u, 0xC7D7A8B4u, 0x59B33D17u, 0x2EB40D81u,
    0xB7BD5C3Bu, 0xC0BA6CADu, 0xEDB88320u, 0x9ABFB3B6u, 0x03B6E20Cu, 0x74B1D29Au,
    0xEAD54739u, 0x9DD277AFu, 0x04DB2615u, 0x73DC1683u, 0xE3630B12u, 0x94643B84u,
    0x0D6D6A3Eu, 0x7A6A5AA8u, 0xE40ECF0Bu, 0x9309FF9Du, 0x0A00AE27u, 0x7D079EB1u,
    0xF00F9344u, 0x8708A3D2u, 0x1E01F268u, 0x6906C2FEu, 0xF762575Du, 0x806567CBu,
    0x196C3671u, 0x6E6B06E7u, 0xFED41B76u, 0x89D32BE0u, 0x10DA7A5Au, 0x67DD4ACCu,
    0xF9B9DF6Fu, 0x8EBEEFF9u, 0x17B7BE43u, 0x60B08ED5u, 0xD6D6A3E8u, 0xA1D1937Eu,
    0x38D8C2C4u, 0x4FDFF252u, 0xD1BB67F1u, 0xA6BC5767u, 0x3FB506DDu, 0x48B2364Bu,
    0xD80D2BDAu, 0xAF0A1B4Cu, 0x36034AF6u, 0x41047A60u, 0xDF60EFC3u, 0xA867DF55u,
    0x316E8EEFu, 0x4669BE79u, 0xCB61B38Cu, 0xBC66831Au, 0x256FD2A0u, 0x5268E236u,
    0xCC0C7795u, 0xBB0B4703u, 0x220216B9u, 0x5505262Fu, 0xC5BA3BBEu, 0xB2BD0B28u,
    0x2BB45A92u, 0x5CB36A04u, 0xC2D7FFA7u, 0xB5D0CF31u, 0x2CD99E8Bu, 0x5BDEAE1Du,
    0x9B64C2B0u, 0xEC63F226u, 0x756AA39Cu, 0x026D930Au, 0x9C0906A9u, 0xEB0E363Fu,
    0x72076785u, 0x05005713u, 0x95BF4A82u, 0xE2B87A14u, 0x7BB12BAEu, 0x0CB61B38u,
    0x92D28E9Bu, 0xE5D5BE0Du, 0x7CDCEFB7u, 0x0BDBDF21u, 0x86D3D2D4u, 0xF1D4E242u,
    0x68DDB3F8u, 0x1FDA836Eu, 0x81BE16CDu, 0xF6B9265Bu, 0x6FB077E1u, 0x18B74777u,
    0x88085AE6u, 0xFF0F6A70u, 0x66063BCAu, 0x11010B5Cu, 0x8F659EFFu, 0xF862AE69u,
    0x616BFFD3u, 0x166CCF45u, 0xA00AE278u, 0xD70DD2EEu, 0x4E048354u, 0x3903B3C2u,
    0xA7672661u, 0xD06016F7u, 0x4969474Du, 0x3E6E77DBu, 0xAED16A4Au, 0xD9D65ADCu,
    0x40DF0B66u, 0x37D83BF0u, 0xA9BCAE53u, 0xDEBB9EC5u, 0x47B2CF7Fu, 0x30B5FFE9u,
    0xBDBDF21Cu, 0xCABAC28Au, 0x53B39330u, 0x24B4A3A6u, 0xBAD03605u, 0xCDD70693u,
    0x54DE5729u, 0x23D967BFu, 0xB3667A2Eu, 0xC4614AB8u, 0x5D681B02u, 0x2A6F2B94u,
    0xB40BBE37u, 0xC30C8EA1u, 0x5A05DF1Bu, 0x2D02EF8Du};

static uint32_t crc_update(uint32_t crc, const uint8_t *p, size_t n) {
    size_t i;
    crc = ~crc;
    for (i = 0; i < n; i++) crc = crc_tab[(crc ^ p[i]) & 0xff] ^ (crc >> 8);
    return ~crc;
}
#define PLTX_STAGE 64
#endif

/* ---- output: count or write ---- */

typedef struct {
    pltx_rec *r;
    int writing;
    uint32_t crc;
    uint64_t len;
    uint8_t buf[PLTX_STAGE];
    size_t n;
    int failed;
} sink;

static void flush(sink *s) {
    if (s->n && !s->failed && s->r->write(s->r->user, s->buf, s->n) != 0) s->failed = 1;
    s->n = 0;
}

static void put(sink *s, const void *data, size_t n) {
    const uint8_t *p = (const uint8_t *)data;
    s->len += n;
    if (!s->writing) {
        s->crc = crc_update(s->crc, p, n);
        return;
    }
    while (n) {
        size_t k = sizeof s->buf - s->n;
        if (k > n) k = n;
        memcpy(s->buf + s->n, p, k);
        s->n += k;
        p += k;
        n -= k;
        if (s->n == sizeof s->buf) flush(s);
    }
}

static void put8(sink *s, uint8_t v) { put(s, &v, 1); }

static void put16(sink *s, uint16_t v) {
    uint8_t b[2];
    b[0] = (uint8_t)v;
    b[1] = (uint8_t)(v >> 8);
    put(s, b, 2);
}

static void put32(sink *s, uint32_t v) {
    uint8_t b[4];
    int i;
    for (i = 0; i < 4; i++) b[i] = (uint8_t)(v >> (8 * i));
    put(s, b, 4);
}

static void put64(sink *s, uint64_t v) {
    uint8_t b[8];
    int i;
    for (i = 0; i < 8; i++) b[i] = (uint8_t)(v >> (8 * i));
    put(s, b, 8);
}

static uint64_t bits(double d) {
    uint64_t u;
    memcpy(&u, &d, 8);
    return u;
}

static void putf64(sink *s, double d) { put64(s, bits(d)); }

#if PLTX_SLOT == 4
static double from_bits(uint64_t u) {
    double d;
    memcpy(&d, &u, 8);
    return d;
}

/* float32 to binary64 by bits: exact for every value, including denormals and NaN payloads, whatever the FPU's
 * flush-to-zero or fast-math settings. */
static double widen(const uint8_t *p) {
    uint32_t u;
    uint64_t sign, man;
    int exp;
    memcpy(&u, p, 4);
    sign = (uint64_t)(u >> 31) << 63;
    exp = (int)((u >> 23) & 0xFFu);
    man = u & 0x7FFFFFu;
    if (exp == 0xFF) return from_bits(sign | 0x7FF0000000000000u | (man << 29));
    if (exp == 0) {
        if (!man) return from_bits(sign);
        exp = 1;
        while (!(man & 0x800000u)) {
            man <<= 1;
            exp--;
        }
        man &= 0x7FFFFFu;
    }
    return from_bits(sign | ((uint64_t)(exp - 127 + 1023) << 52) | (man << 29));
}
#endif

/* A content generator: writes the block content into the sink. */
typedef void (*gen_fn)(sink *s, const void *ctx);

/* Count a generator's output: length and CRC. */
static uint64_t measure(pltx_rec *r, gen_fn gen, const void *ctx, uint32_t *crc) {
    sink s;
    memset(&s, 0, sizeof s);
    s.r = r;
    gen(&s, ctx);
    if (crc) *crc = s.crc;
    return s.len;
}

/* Write raw bytes produced by a generator (no checksum). */
static int emit(pltx_rec *r, gen_fn gen, const void *ctx) {
    sink s;
    memset(&s, 0, sizeof s);
    s.r = r;
    s.writing = 1;
    gen(&s, ctx);
    flush(&s);
    if (s.failed) return -1;
    r->at += s.len;
    return 0;
}

/* Write a checksummed block. Sets *at and *len (CRC included). */
static int block(pltx_rec *r, gen_fn gen, const void *ctx, uint64_t *at, uint32_t *len) {
    uint32_t crc;
    uint64_t n = measure(r, gen, ctx, &crc);
    uint8_t c[4];
    int i;
    if (n + 4 > 0xFFFFFFFFu) return -1;
    for (i = 0; i < 4; i++) c[i] = (uint8_t)(crc >> (8 * i));
    if (at) *at = r->at;
    if (len) *len = (uint32_t)(n + 4);
    if (r->write(r->user, c, 4) != 0) return -1;
    r->at += 4;
    return emit(r, gen, ctx);
}

/* ---- Zstandard frames made of raw and run-length blocks ---- */

static void frame_header(sink *s, uint64_t size) {
    put32(s, 0xFD2FB528u);
    if (size < 256) {
        put8(s, 0x20); /* single segment, 1-byte size */
        put8(s, (uint8_t)size);
    } else if (size < 65536 + 256) {
        put8(s, 0x60); /* single segment, 2-byte size */
        put16(s, (uint16_t)(size - 256));
    } else {
        put8(s, 0xA0); /* single segment, 4-byte size */
        put32(s, (uint32_t)size);
    }
}

static void block_header(sink *s, int last, int type, uint32_t size) {
    uint32_t h = (uint32_t)last | ((uint32_t)type << 1) | (size << 3);
    put8(s, (uint8_t)h);
    put8(s, (uint8_t)(h >> 8));
    put8(s, (uint8_t)(h >> 16));
}

/* ---- catalog ---- */

typedef struct {
    const pltx_channel *ch;
    uint32_t count;
    double created;
} catalog_ctx;

static void put_str(sink *s, const char *t) {
    put8(s, '"');
    for (; *t; t++) {
        uint8_t c = (uint8_t)*t;
        if (c == '"' || c == '\\') {
            put8(s, '\\');
            put8(s, c);
        } else if (c < 0x20) {
            static const char hex[] = "0123456789abcdef";
            put(s, "\\u00", 4);
            put8(s, (uint8_t)hex[c >> 4]);
            put8(s, (uint8_t)hex[c & 15]);
        } else {
            put8(s, c);
        }
    }
    put8(s, '"');
}

/* A non-negative number with up to three decimals, without printf. */
static void put_num(sink *s, double v) {
    char d[32];
    int n = 0, i;
    uint64_t ms = (uint64_t)(v * 1000.0 + 0.5);
    uint64_t whole = ms / 1000, frac = ms % 1000;
    do {
        d[n++] = (char)('0' + whole % 10);
        whole /= 10;
    } while (whole);
    for (i = n - 1; i >= 0; i--) put8(s, (uint8_t)d[i]);
    if (frac) {
        put8(s, '.');
        put8(s, (uint8_t)('0' + frac / 100));
        if (frac % 100) {
            put8(s, (uint8_t)('0' + frac / 10 % 10));
            if (frac % 10) put8(s, (uint8_t)('0' + frac % 10));
        }
    }
}

static void catalog_json(sink *s, const void *p) {
    const catalog_ctx *c = (const catalog_ctx *)p;
    uint32_t i;
    put8(s, '[');
    for (i = 0; i < c->count; i++) {
        if (i) put8(s, ',');
        put(s, "{\"name\":", 8);
        put_str(s, c->ch[i].name);
        if (c->ch[i].unit && c->ch[i].unit[0]) {
            put(s, ",\"unit\":", 8);
            put_str(s, c->ch[i].unit);
        }
        if (i == 0 && c->created >= 0) {
            put(s, ",\"created\":", 11);
            put_num(s, c->created);
        }
        put8(s, '}');
    }
    put8(s, ']');
}

typedef struct {
    const catalog_ctx *c;
    uint64_t json_len;
} catalog_frame_ctx;

static void catalog_frame(sink *s, const void *p) {
    const catalog_frame_ctx *f = (const catalog_frame_ctx *)p;
    frame_header(s, f->json_len);
    block_header(s, 1, 0, (uint32_t)f->json_len);
    catalog_json(s, f->c);
}

#ifndef PLTX_NO_HINT
/* Plain text between the catalog and the first block. Readers skip it; `head` and `strings` show it. */
static const char hint[] = "\n\nThis is a PLTX recording (revision 3): signals and CAN frames on one time axis.\n"
                           "Read it with pltx, the open-source reader and command-line tool: "
                           "https://github.com/plotune/pltx\n\n";

static void hint_text(sink *s, const void *p) {
    (void)p;
    put(s, hint, sizeof hint - 1);
}
#endif

static void header(sink *s, const void *p) {
    put(s, "PLTX", 4);
    put32(s, 3);
    put32(s, *(const uint32_t *)p);
}

/* ---- pages ---- */

typedef struct {
    const pltx_rec *r;
    int tag; /* 'C', 'R' or 'D' */
} time_ctx;

static uint8_t delta_byte(const pltx_rec *r, int plane, int i) {
    uint64_t prev = i ? bits(r->times[i - 1]) : 0;
    return (uint8_t)((bits(r->times[i]) - prev) >> (8 * plane));
}

static int run_at(const pltx_rec *r, int plane, int i, int n) {
    int k = i + 1;
    uint8_t b = delta_byte(r, plane, i);
    while (k < n && delta_byte(r, plane, k) == b) k++;
    return k - i;
}

/* Byte planes of the time deltas as a Zstandard frame: runs of 8 or more as run-length blocks, the rest raw. */
static void delta_frame(sink *s, const pltx_rec *r) {
    int n = r->fill, plane;
    frame_header(s, (uint64_t)n * 8);
    for (plane = 0; plane < 8; plane++) {
        int i = 0;
        while (i < n) {
            int run = run_at(r, plane, i, n);
            if (run >= 8) {
                block_header(s, plane == 7 && i + run == n, 1, (uint32_t)run);
                put8(s, delta_byte(r, plane, i));
                i += run;
            } else {
                int k = i, j;
                while (k < n) {
                    int rr = run_at(r, plane, k, n);
                    if (rr >= 8) break;
                    k += rr;
                }
                block_header(s, plane == 7 && k == n, 0, (uint32_t)(k - i));
                for (j = i; j < k; j++) put8(s, delta_byte(r, plane, j));
                i = k;
            }
        }
    }
}

static void time_page(sink *s, const void *p) {
    const time_ctx *c = (const time_ctx *)p;
    int i;
    put8(s, (uint8_t)c->tag);
    if (c->tag == 'C') {
        putf64(s, c->r->times[0]);
    } else if (c->tag == 'R') {
        for (i = 0; i < c->r->fill; i++) putf64(s, c->r->times[i]);
    } else {
        delta_frame(s, c->r);
    }
}

typedef struct {
    const pltx_rec *r;
    uint32_t ch;
    int tag; /* 'C', 'I' or 'R' */
    int32_t base;
    int width;
} value_ctx;

static double value(const pltx_rec *r, uint32_t ch, int i) {
    const uint8_t *p = r->values + ((size_t)i * r->channels + ch) * PLTX_SLOT;
    int16_t v;
#if PLTX_SLOT == 4
    if (r->type[ch] == PLTX_FLOAT32) return widen(p);
#endif
    memcpy(&v, p, 2);
    return (double)v;
}

static void value_page(sink *s, const void *p) {
    const value_ctx *c = (const value_ctx *)p;
    int i, n = c->r->fill;
    put8(s, (uint8_t)c->tag);
    if (c->tag == 'C') {
        putf64(s, value(c->r, c->ch, 0));
    } else if (c->tag == 'R') {
        for (i = 0; i < n; i++) putf64(s, value(c->r, c->ch, i));
    } else {
        uint32_t acc = 0;
        int used = 0;
        put32(s, (uint32_t)c->base);
        put8(s, (uint8_t)c->width);
        for (i = 0; i < n; i++) {
            acc |= (uint32_t)((int32_t)value(c->r, c->ch, i) - c->base) << used;
            used += c->width;
            while (used >= 8) {
                put8(s, (uint8_t)acc);
                acc >>= 8;
                used -= 8;
            }
        }
        if (used) put8(s, (uint8_t)acc);
    }
}

/* Write the buffered page round: one shared time page, then one value page per channel. */
static int write_round(pltx_rec *r) {
    pltx_round *rd = &r->round[r->rounds];
    time_ctx t;
    uint32_t ch;
    int i, n = r->fill, same = 1;
    t.r = r;
#if PLTX_PAGE > 1
    for (i = 1; i < n; i++)
        if (bits(r->times[i]) != bits(r->times[0])) same = 0;
#endif
    if (same) {
        t.tag = 'C';
    } else {
        t.tag = 'D';
        if (measure(r, time_page, &t, NULL) > 1 + (uint64_t)n * 8) t.tag = 'R';
    }
    if (block(r, time_page, &t, &rd->t_at, &rd->t_len)) return -1;
    rd->first = r->times[0];
    rd->last = r->times[n - 1];
    rd->count = (uint16_t)n;
    for (ch = 0; ch < r->channels; ch++) {
        value_ctx v;
        double lo = value(r, ch, 0), hi = lo;
        int equal = 1;
        v.r = r;
        v.ch = ch;
        v.base = 0;
        v.width = 0;
        for (i = 1; i < n; i++) {
            double x = value(r, ch, i);
            if (bits(x) != bits(value(r, ch, 0))) equal = 0;
            if (x < lo) lo = x;
            if (x > hi) hi = x;
        }
        if (equal) {
            v.tag = 'C';
        } else if (r->type[ch] == PLTX_INT16) {
            uint32_t span = (uint32_t)((int32_t)hi - (int32_t)lo);
            v.tag = 'I';
            v.base = (int32_t)lo;
            v.width = 1;
            while (v.width < 16 && (span >> v.width)) v.width++;
        } else {
            v.tag = 'R';
        }
        if (block(r, value_page, &v, &rd->v_at[ch], &rd->v_len[ch])) return -1;
    }
    r->rounds++;
    r->fill = 0;
    return 0;
}

/* ---- segment end: group index, directory, commit ---- */

static void index_entries(sink *s, const pltx_rec *r) {
    int k;
    uint32_t ch;
    for (k = 0; k < r->rounds; k++) {
        const pltx_round *rd = &r->round[k];
        for (ch = 0; ch < r->channels; ch++) {
            put16(s, (uint16_t)ch);
            put16(s, rd->count);
            putf64(s, rd->first);
            putf64(s, rd->last);
            put64(s, rd->t_at);
            put32(s, rd->t_len);
            put64(s, rd->v_at[ch]);
            put32(s, rd->v_len[ch]);
        }
    }
}

static void index_block(sink *s, const void *p) {
    const pltx_rec *r = (const pltx_rec *)p;
    uint32_t n = (uint32_t)r->rounds * r->channels * 44;
    frame_header(s, n);
    block_header(s, 1, 0, n);
    index_entries(s, r);
}

typedef struct {
    uint64_t at;
    uint32_t len;
} pointer;

static void directory(sink *s, const void *p) {
    const pointer *d = (const pointer *)p;
    put64(s, d->at);
    put32(s, d->len);
}

typedef struct {
    double lo, hi;
    uint64_t dir, prev;
} commit_ctx;

static void commit_block(sink *s, const void *p) {
    const commit_ctx *c = (const commit_ctx *)p;
    put(s, "CMT3", 4);
    putf64(s, c->lo);
    putf64(s, c->hi);
    put64(s, c->dir);
    put64(s, c->prev);
}

static int end_segment(pltx_rec *r) {
    pointer idx;
    commit_ctx c;
    uint64_t commit_at;
    if (!r->rounds) return 0;
    if (block(r, index_block, r, &idx.at, &idx.len)) return -1;
    c.dir = r->at;
    if (emit(r, directory, &idx)) return -1;
    c.lo = r->round[0].first;
    c.hi = r->round[r->rounds - 1].last;
    c.prev = r->prev_commit;
    commit_at = r->at;
    if (block(r, commit_block, &c, NULL, NULL)) return -1;
    r->prev_commit = commit_at;
    r->commits++;
    r->rounds = 0;
    return 0;
}

static pltx_status fail(pltx_rec *r, pltx_status e) {
    r->status = e;
    return e;
}

/* Well-formed UTF-8: no overlong forms, no surrogates, nothing above U+10FFFF. The catalog is JSON text. */
static int utf8_ok(const char *t) {
    const uint8_t *p = (const uint8_t *)t;
    while (*p) {
        uint32_t c = *p++, min;
        int more;
        if (c < 0x80) continue;
        if ((c & 0xE0) == 0xC0) {
            more = 1;
            min = 0x80;
            c &= 0x1F;
        } else if ((c & 0xF0) == 0xE0) {
            more = 2;
            min = 0x800;
            c &= 0x0F;
        } else if ((c & 0xF8) == 0xF0) {
            more = 3;
            min = 0x10000;
            c &= 0x07;
        } else {
            return 0;
        }
        while (more--) {
            if ((*p & 0xC0) != 0x80) return 0;
            c = (c << 6) | (*p++ & 0x3Fu);
        }
        if (c < min || c > 0x10FFFF || (c >= 0xD800 && c <= 0xDFFF)) return 0;
    }
    return 1;
}

/* Finite without relying on floating-point compares, which -ffast-math may remove. */
static int finite(double d) { return (bits(d) & 0x7FF0000000000000u) != 0x7FF0000000000000u; }

/* FORMAT.md allows at most this many entries in the root index. */
#define PLTX_MAX_SEGMENTS 2796202u

/* ---- public API ---- */

pltx_status pltx_rec_open(pltx_rec *r, pltx_write_fn write, void *user, const pltx_channel *channels, uint32_t count,
                          double created) {
    catalog_ctx c;
    catalog_frame_ctx f;
    uint32_t i, j, cat_len;
    if (!r) return PLTX_E_ARG;
    memset(r, 0, sizeof *r);
    if (!write || !channels || count < 1 || count > PLTX_MAX_CHANNELS) return fail(r, PLTX_E_ARG);
    /* created is Unix seconds: refuse NaN, infinities and values far beyond year 5000 (e.g. microseconds). */
    if (!finite(created) || created > 1e11) return fail(r, PLTX_E_ARG);
    r->write = write;
    r->user = user;
    r->channels = count;
    r->last_time = -1.7976931348623157e308; /* lowest finite double: every finite time passes */
    for (i = 0; i < count; i++) {
        if (!channels[i].name || !channels[i].name[0] || !utf8_ok(channels[i].name)) return fail(r, PLTX_E_ARG);
        if (channels[i].unit && !utf8_ok(channels[i].unit)) return fail(r, PLTX_E_ARG);
        if (channels[i].type != PLTX_INT16 && (channels[i].type != PLTX_FLOAT32 || PLTX_SLOT < 4))
            return fail(r, PLTX_E_ARG);
        for (j = 0; j < i; j++)
            if (strcmp(channels[i].name, channels[j].name) == 0) return fail(r, PLTX_E_ARG);
        r->type[i] = (uint8_t)channels[i].type;
    }
    c.ch = channels;
    c.count = count;
    c.created = created;
    f.c = &c;
    f.json_len = measure(r, catalog_json, &c, NULL);
    if (f.json_len > 131072) return fail(r, PLTX_E_ARG);
    cat_len = (uint32_t)measure(r, catalog_frame, &f, NULL) + 4;
    if (emit(r, header, &cat_len) || block(r, catalog_frame, &f, NULL, NULL)) return fail(r, PLTX_E_WRITE);
#ifndef PLTX_NO_HINT
    if (emit(r, hint_text, NULL)) return fail(r, PLTX_E_WRITE);
#endif
    return PLTX_OK;
}

pltx_status pltx_rec_row(pltx_rec *r, double time, const int16_t *int16_values, const float *float_values) {
    uint32_t ch;
#if PLTX_SLOT != 4
    (void)float_values;
#endif
    if (!r) return PLTX_E_ARG;
    if (r->status) return PLTX_E_STOPPED;
    if (!r->write) return PLTX_E_ARG;
    /* Stop before buffering rows that could never be committed. */
    if (r->commits >= PLTX_MAX_SEGMENTS) return fail(r, PLTX_E_FULL);
    if (!finite(time) || time < r->last_time) return PLTX_E_TIME;
    for (ch = 0; ch < r->channels; ch++) {
        uint8_t *p = r->values + ((size_t)r->fill * r->channels + ch) * PLTX_SLOT;
#if PLTX_SLOT == 4
        if (r->type[ch] == PLTX_FLOAT32) {
            if (!float_values) return PLTX_E_ARG;
            memcpy(p, &float_values[ch], 4);
            continue;
        }
#endif
        if (!int16_values) return PLTX_E_ARG;
        memcpy(p, &int16_values[ch], 2);
    }
    r->times[r->fill++] = time;
    r->last_time = time;
    if (r->fill == PLTX_PAGE) {
        if (write_round(r)) return fail(r, PLTX_E_WRITE);
        if (r->rounds == PLTX_ROUNDS && end_segment(r)) return fail(r, PLTX_E_WRITE);
    }
    return PLTX_OK;
}

pltx_status pltx_rec_commit(pltx_rec *r) {
    if (!r) return PLTX_E_ARG;
    if (r->status) return PLTX_E_STOPPED;
    if (!r->write) return PLTX_E_ARG;
    if ((r->fill || r->rounds) && r->commits >= PLTX_MAX_SEGMENTS) return fail(r, PLTX_E_FULL);
    if (r->fill && write_round(r)) return fail(r, PLTX_E_WRITE);
    if (end_segment(r)) return fail(r, PLTX_E_WRITE);
    return PLTX_OK;
}
