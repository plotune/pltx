# Benchmarks

All numbers come from synthetic data made by the scripts in this repository. They are measurements of one machine
and one workload, not guarantees. Reproduce them with the commands below each table.

Machine: 4-core Intel Xeon at 2.1 GHz (cloud VM), Linux x86-64, Rust release build.

## File size: one hour of 8 int16 channels at 1 kHz

28.8 million samples. "Typical" is slow triangle waves with a few counts of noise, close to what a temperature,
voltage or speed sensor produces. "Random" is uniformly random 16-bit values, which nothing can compress.

| Data | C writer (`pltx_rec`) | Rewritten by the Rust writer (`pltx cut`) |
| --- | --- | --- |
| Typical | 40.1 MB | 32.0 MB |
| Random (worst case) | 68.3 MB | 58.6 MB |

For scale: the values alone take 57.6 MB as raw int16. As float64 with one float64 time column they take 259 MB. The C writer
uses only codecs that need no compression library. The Rust writer can also use Zstandard, which is where the
difference comes from.

```sh
make -C c bench                       # writes c/build/bench/typical.pltx and random.pltx
cp c/build/bench/typical.pltx t.pltx && pltx finalize t.pltx
pltx cut t.pltx -o rewritten.pltx     # the same with random.pltx
```

## Reading from object storage

The typical file from above after `pltx finalize`, served on the same machine by a small HTTP server that answers byte
ranges (any static file server with range support will do). Reading 10 seconds of one channel from the middle of the
hour:

```sh
pltx read http://127.0.0.1:8765/t.pltx -c engine.speed --from 1800 --to 1810 --traffic > /dev/null
```

| File | Requests | Bytes transferred |
| --- | --- | --- |
| Finalized C writer output | 4 | 338 KB |
| Rewritten by the Rust writer | 5 | 310 KB |
| Not finalized (as the logger left it) | 881 | 464 KB |

A finalized file has a root index, so a reader goes from the footer straight to the segment it needs. Without it, the
reader walks back through every commit, one request each. Finalize files before you upload them.

## Speed on a local file

The finalized typical file (40.2 MB), timed with `time`:

| Command | Time |
| --- | --- |
| `pltx info` | 3 ms |
| `pltx overview -c engine.speed --bins 1024` (stored overview) | 4 ms |
| `pltx stats -c engine.speed` (all 3.6 million samples) | 0.11 s |

## C writer on a microcontroller

### ESP32-S3 board

One ESP32-S3 board (N8R8, 240 MHz), firmware built with ESP-IDF 5.5.6, recording the synthetic rows of
[`c/sim/gen.h`](c/sim/gen.h): 8 int16 channels, 1 kHz, 60 s, 60,000 rows. The board sent the file over USB serial
three times; each copy was byte-identical to the file the PC makes from the same rows (668,693 bytes), and
`pltx verify` passed (15 segments, 1,880 pages, 480,000 samples).

| | Result |
| --- | --- |
| Writer in flash | 5.0 KB (3.8 KB code, 1.2 KB constants) |
| Writer state (`sizeof(pltx_rec)`) | 8,248 bytes |
| Deepest stack, `printf` included | about 1.4 KB |
| Time per row, 8 channels (serial output not included) | 65 µs, about 15,000 rows per second |

One board and one run. Not tested on hardware: writing to an SD card, and cutting power while recording.

### Emulated Cortex-M4

Measured on an emulated Cortex-M4 (QEMU `mps2-an386`) with `arm-none-eabi-gcc -Os`, 8 int16 channels:

| | Default build | `PLTX_SMALL` |
| --- | --- | --- |
| Writer state (`sizeof(pltx_rec)`) | 8,248 bytes | 8,248 bytes |
| Deepest stack, write function included | 480 bytes | 432 bytes |
| CRC table (constant data, in flash) | 1,024 bytes | 64 bytes |
| Writer code size, Cortex-M4 | 3.3 KB | |

The emulated run records 60 s and sends the file out of a serial port; the bytes match the same recording made on the
host.

```sh
make -C c sim
make -C c sim SIM_FLAGS=-DPLTX_SMALL
```
