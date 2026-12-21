# pltx_rec: a C99 writer for data loggers

`pltx_rec.c` and `pltx_rec.h` write PLTX files on a microcontroller: no `malloc`, no compression library,
append-only, with int16 and float32 channels sampled together. Copy the two files into your firmware and give the
writer a function that stores bytes (an SD card, flash, a serial port).

It has been tested on the host, on 32-bit ARM, on a big-endian CPU, on an emulated Cortex-M4 and on a real ESP32-S3
board, where the file it sent over USB serial was byte-identical to the one made on a PC (see
[BENCHMARKS.md](../BENCHMARKS.md)). Power loss has been tested by cutting files at every byte on the host, not yet by
cutting power to a board writing to an SD card.

## Example

[`example.c`](example.c) records two int16 channels at 1 kHz for 10 seconds:

```c
#include <stdio.h>

#include "pltx_rec.h"

static int write_file(void *user, const void *data, size_t len) {
    return fwrite(data, 1, len, (FILE *)user) == len ? 0 : -1;
}

static pltx_rec rec; /* about 8 KB with the default macros; keep it out of the stack */

int main(void) {
    static const pltx_channel channels[2] = {
        {"battery.voltage", "mV", PLTX_INT16},
        {"motor.current", "mA", PLTX_INT16},
    };
    const double start = 1766300000.0; /* Unix seconds, from your clock */
    FILE *f = fopen("example.pltx", "wb");
    long i;
    if (!f || pltx_rec_open(&rec, write_file, f, channels, 2, start) != PLTX_OK) return 1;
    for (i = 0; i < 10000; i++) {
        int16_t values[2];
        values[0] = (int16_t)(12000 + i % 100); /* read your ADC here */
        values[1] = (int16_t)(i % 500);
        if (pltx_rec_row(&rec, start + (double)i / 1000.0, values, NULL) != PLTX_OK) return 1;
    }
    if (pltx_rec_commit(&rec) != PLTX_OK) return 1;
    return fclose(f) == 0 ? 0 : 1;
}
```

## Power loss and finishing

Data reaches the file in commits: every 4,096 rows with the default macros, and at `pltx_rec_commit`. The `commits`
field of `pltx_rec` grows with each one; sync (flush) your storage when it does, not inside the write callback, which
gets small pieces. After a power loss everything up to the last synced commit stays readable. Without syncs, a
write-back cache may store a commit before the pages it points to; readers then fall back to an older commit.

Run `pltx finalize` on the file before uploading it. It removes an incomplete tail and adds the root index and an
overview. An unfinished file has no root index, so a remote reader walks the commit chain with one request per segment.

When a page fills, `pltx_rec_row` writes it (a time page and one value page per channel), and every `PLTX_ROUNDS`
pages also the segment index and commit. Call it from your main loop, not from an interrupt handler.

## Memory and build options

The compiler must have a 64-bit `double`. Most 32-bit microcontroller toolchains do. 8-bit AVR toolchains, such as the
one shipped with the Arduino IDE, do not, and the build stops with an error.

| Macro | Default | Effect |
| --- | --- | --- |
| `PLTX_MAX_CHANNELS` | 8 | Channels per recording |
| `PLTX_PAGE` | 256 | Rows per page |
| `PLTX_ROUNDS` | 16 | Pages per segment (rows per commit = `PLTX_PAGE` × `PLTX_ROUNDS`) |
| `PLTX_SLOT` | 2 | Bytes buffered per value: 2 allows int16 channels only, 4 also allows `PLTX_FLOAT32` |
| `PLTX_SMALL` | off | 64-byte CRC table instead of 1 KiB of flash, slower checksums |
| `PLTX_NO_HINT` | off | Leave out the plain-text note after the catalog |

The writer state takes 8,248 bytes with the defaults. With `PLTX_MAX_CHANNELS=2`, `PLTX_PAGE=32` and `PLTX_ROUNDS=4`
it takes 664 bytes. float32 values are widened to binary64 bit by bit, so `-ffast-math` and flush-to-zero FPU modes do
not change them. Measurements are in [BENCHMARKS.md](../BENCHMARKS.md).

## Checks

```sh
make -C c test    # unit tests, a mixed-type build, a small-memory build, a one-row-page build and the example
make -C c sim     # emulated Cortex-M4 (needs arm-none-eabi-gcc and qemu-system-arm)
make -C c bench   # file sizes for one hour of 8 channels at 1 kHz
```

`make sim` runs the writer on an emulated Cortex-M4 (QEMU `mps2-an386`). It records 60 s, sends the file out of a
serial port, and checks that the bytes match the same recording made on the host.
