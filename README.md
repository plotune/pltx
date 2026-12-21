# PLTX

**Your recordings stay readable without Plotune.** PLTX is an open, seekable file format for signal and CAN
recordings. This repository holds the format description, a reader, writer and command-line tool in Rust, a Python package,
and a small C writer for embedded data loggers. No account, no telemetry, no server: everything here works offline,
on your own files and your own storage.

Started and maintained by Plotune. Licensed under Apache-2.0.

## 60-second start

Install the command (either one):

```sh
pip install pltxfile          # Python package, includes the pltx command
cargo install pltx --features cli
```

Look inside a recording and read ten seconds of one channel:

```sh
pltx info run.pltx
pltx read run.pltx -c speed --from 10 --to 20            # CSV on stdout
pltx read run.pltx -c speed --from 10 --to 20 --json     # at most 2,000 samples
```

Read straight from S3, Cloudflare R2 or MinIO, fetching only the bytes needed:

```sh
export AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=...
export AWS_ENDPOINT_URL=https://<account>.r2.cloudflarestorage.com   # leave unset for AWS S3
pltx stats s3://recordings/bench-07/run.pltx -c speed -c temperature
```

A presigned URL or any HTTP server that supports byte ranges works the same way: `pltx info "https://..."`.

From Python, samples come back as numpy arrays:

```python
import pltxfile

f = pltxfile.open("run.pltx")                 # or "s3://..." or "https://..."
t, v = f.read("speed", start=10, end=20)      # seconds from the start, both inclusive
print(f.stats("speed"))                        # count, min, max, mean
```

Write a file from Python, or turn a CSV file into one:

```python
import numpy as np, pltxfile

t = 1767225600.0 + np.arange(60_000) / 1000.0      # Unix seconds, 1 kHz
with pltxfile.Writer("out.pltx", [{"name": "speed", "unit": "km/h"}, "gear"]) as w:
    w.write("speed", t, np.sin(t) * 50 + 50)
    w.write("gear", t[::1000], np.arange(60) % 6)
```

```sh
pltx import data.csv -o data.pltx        # time,value / channel,time,value / CAN / wide tables
```

## Commands

| Command | What it does |
|---|---|
| `info` | Channels, units, kinds, time span, structure. `--counts` adds sample counts. |
| `read` | Raw samples of one channel in a time window. CSV without a limit, or JSON (at most 2,000 samples, with `truncated` and `total`). |
| `overview` | First, minimum, maximum and last value per time bin, for plots and for finding events. Uses the stored overview index when it matches, otherwise reads the raw data and says so. |
| `stats` | Count, minimum, maximum and mean from raw samples. |
| `export` | CSV or Parquet, for one or more channels (`--all` for every numeric channel). |
| `verify` | Checks every checksum, pointer and time order. |
| `finalize` | Drops an incomplete tail left by a recorder that stopped, adds the root index and a 1,024-bin overview (`--bins`, `--no-overview`). |
| `import` | Makes a PLTX file from CSV: the layouts `read` and `export` write, or a wide table with a time column and one column per channel. |
| `cut` | Copies a time window, and optionally some channels, into a new file. |
| `merge` | Combines files into one; channels with the same name are joined in time order (samples present in both files are kept twice). |

Commands that write a file never replace an existing one. Every command takes `--json`; stdout then carries only data, and warnings go to stderr. `--from` and `--to` are
seconds from the start of the recording or ISO 8601 dates, both inclusive. `AGENTS.md` describes the rules an AI agent
should follow when it reads recordings with this tool.

## Recording from C (experimental)

[`c/pltx_rec.c`](c/pltx_rec.c) is a C99 writer for data loggers: no `malloc`, no compression library, append-only,
int16 and float32 channels sampled together. It has not yet run on real hardware, so treat it as experimental. Copy
`pltx_rec.c` and `pltx_rec.h` into your firmware and give it a write function:

```c
/* Record two int16 channels at 1 kHz for 10 seconds into example.pltx. SPDX-License-Identifier: Apache-2.0 */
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

Data reaches the file in commits (every 4,096 rows with the default macros, and at `pltx_rec_commit`). After a power
loss everything up to the last commit stays readable; `pltx finalize` removes the incomplete tail and adds the root
index that makes remote reads cheap. Finalize before uploading: an unfinished file has no root index, so a remote
reader walks the commit chain with one request per segment.

Measured with 8 int16 channels at 1 kHz (synthetic data):

| | Result |
| --- | --- |
| File size for one hour, slow signals with a few counts of noise (x86-64) | 40.9 MB |
| File size for one hour, random 16-bit values (worst case, x86-64) | 68.3 MB |
| RAM on an emulated Cortex-M4: writer state + deepest stack, write function included (CRC table is constant data in flash) | 8,248 + at most 480 bytes |
| The same with `PLTX_SMALL` (64-byte CRC table instead of 1 KiB) | 8,248 + at most 432 bytes |
| Writer code size, Cortex-M4 / ESP32-S3 (`-Os`) | 3.3 KB / 3.4 KB |
| Reading 10 s of one channel from a local S3-compatible server after `pltx finalize` | 4 requests, 343 KB |

The emulated run (`make -C c sim`, QEMU `mps2-an386`) records 60 s, sends the file out of a serial port, and checks that
the bytes match the same recording made on the host. The tests also produce identical files on 32-bit ARM and on a
big-endian CPU. None of this replaces a run on a real board.

The compiler must have a 64-bit `double` (most 32-bit microcontroller toolchains do; 8-bit AVR toolchains such as the
one shipped with the Arduino IDE do not, and the build stops with an error). For very small RAM, define `PLTX_SMALL`
(64-byte CRC table) and lower `PLTX_PAGE` and `PLTX_ROUNDS`: 2 channels with `PLTX_PAGE=32 PLTX_ROUNDS=4` take 664 bytes
of writer state on x86-64.

`make -C c test` builds the tests, a small-memory build and this example.

## Where PLTX fits

- **Embedded data loggers.** The C writer appends fixed blocks without `malloc` or a compression library. A recorder
  that loses power leaves a file whose committed part stays readable.
- **Test analysis with AI agents.** Agents list channels, read short windows and compute statistics through `--json`
  without loading whole files.
- **Field and fleet recordings in S3.** Readers fetch the catalog, the index and the pages they need with byte-range
  requests instead of downloading the file.
- **Long endurance tests.** Data is cut into segments with a root index, so in a finalized file a window in hour 40
  costs the same as one in minute 1.
- **Hardware test evidence.** Every block carries a CRC32, and `pltx verify` checks all of them.
- **Signals and raw CAN in one file.** Numeric channels and CAN or CAN FD data frames share one time axis.

Poor fits, and what to use instead:

- Video, lidar and other large messages: MCAP.
- Exchange between automotive measurement tools: MF4 (ASAM MDF).
- CAN error frames and remote frames: BLF.
- Live data queried all the time: a time series database.

## The format in short

A file starts with `PLTX`, the revision (3) and a compressed JSON catalog of channels. Samples are stored in pages of
up to 2,048 samples, one page for times and one for values, each with its own codec (constant, raw, byte-plane
Zstandard, delta times, bit-packed integers, CAN frames). Pages are grouped into segments; each segment has a
directory and ends with a commit block, so a reader can stop at any commit. A finished file ends with a root index of
all segments and, optionally, a directory copy and overview levels for fast plotting. All numbers are little-endian and
every block has a CRC32.

The full description is [FORMAT.md](FORMAT.md). The [conformance](conformance) folder has small synthetic files and
the exact results a reader must return.

## Plotune

PLTX files open in [Plotune Bridge Web](https://bridge.plotune.net) and the Plotune desktop application. Documentation:
https://www.plotune.net/docs

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Contributions need a DCO sign-off (`git commit -s`).
