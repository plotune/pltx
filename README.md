<h1 align="center">PLTX</h1>

<p align="center">
  <b>An open file format for signal and CAN recordings.</b><br>
  Seekable, safe against power loss, and readable straight from S3.
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue"></a>
  <a href="FORMAT.md"><img alt="Format: revision 3, frozen" src="https://img.shields.io/badge/format-revision%203%20(frozen)-2ea44f"></a>
  <a href="#install"><img alt="Rust" src="https://img.shields.io/badge/Rust-reader%20%C2%B7%20writer%20%C2%B7%20CLI-b7410e"></a>
  <a href="python"><img alt="Python 3.9+" src="https://img.shields.io/badge/Python-3.9%2B-3776ab"></a>
  <a href="c"><img alt="C99 writer" src="https://img.shields.io/badge/C99-embedded%20writer-555555"></a>
</p>

PLTX stores numeric signals and raw CAN / CAN FD frames on one time axis. A data logger can write it with a few
kilobytes of RAM; an engineer, a script or an AI agent can read any time window of any channel without loading the
whole file, from disk or from object storage.

<p align="center">
  <img src="docs/layout.svg" alt="Layout of a PLTX file: header and catalog, segments that each end with a commit, then the root index, overview and footer" width="860">
</p>

## Why PLTX

- **Survives power loss.** Data is written in segments that each end with a commit. A recording cut short stays
  readable up to its last commit, and `pltx finalize` tidies it up.
- **Cheap to read remotely.** A finished file ends with a root index. Reading 10 seconds from the middle of an hour-long
  recording over HTTP ranges (S3, R2, any web server) takes 4 requests and about 340 KB ([benchmarks](BENCHMARKS.md)).
- **Plots instantly.** An optional overview stores the first, minimum, maximum and last value per time bin, so a viewer
  can draw a whole recording from one small read. Channels that
  would gain too little from it, such as those of a short recording, get none.
- **Small on embedded devices.** The C writer needs no `malloc` and no compression library: about 8 KB of state and
  4 KB of code.
- **Checked end to end.** The catalog, every page, index and commit carries a CRC32, and `pltx verify` checks all of
  them, every pointer and the time order.
- **Simple and open.** One [specification](FORMAT.md) that fits on a few pages, [conformance files](conformance) with
  the exact results a reader must return, and an Apache-2.0 license.

## Install

```sh
pip install pltxfile                 # Python package; also installs the pltx command
cargo install pltx --features cli    # the pltx command only
cargo add pltx                       # Rust library
```

To build from source: `cargo build --release --features cli`, or `maturin build` in [`python/`](python).

## Quickstart

### Command line

```sh
pltx info run.pltx                                   # channels, units, time span
pltx read run.pltx -c speed --from 10 --to 20        # CSV on stdout
pltx stats run.pltx                                  # count, min, max (and when), mean, std of every signal
pltx compare run-1.pltx run-2.pltx                   # two runs side by side, with the change of every signal
pltx compare run-1.pltx run-2.pltx --changed         # only signals that changed, largest change first
pltx notes add run.pltx --at 42 "valve open" -o n.pltx  # notes; also list, edit, remove, --in-place
pltx import data.csv -o data.pltx                    # from CSV; "speed [km/h]" headers give units
pltx export run.pltx --all -o run.parquet            # to CSV or Parquet
pltx cut run.pltx --tolerance-percent 0.1 -o s.pltx  # smaller: rounding values by at most 0.1% of the nearby range
```

Files on S3, Cloudflare R2 or MinIO open the same way; only the bytes needed are fetched:

```sh
export AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=...
export AWS_ENDPOINT_URL=https://<account>.r2.cloudflarestorage.com   # leave unset for AWS S3
pltx stats s3://recordings/bench-07/run.pltx -c speed
```

Any HTTP server with byte ranges, or a presigned URL, works too: `pltx info "https://..."`.

### Python

```python
import numpy as np, pltxfile

f = pltxfile.open("run.pltx")                 # or "s3://..." or "https://..."
t, v = f.read("speed", start=10, end=20)      # numpy arrays; seconds from the start, both inclusive
print(f.stats("speed"))
pltxfile.compare("run-1.pltx", "run-2.pltx", changed=True)   # what changed, largest change first

t = 1767225600.0 + np.arange(60_000) / 1000.0      # Unix seconds, 1 kHz
with pltxfile.Writer("out.pltx", [{"name": "speed", "unit": "km/h"}, "gear"]) as w:
    w.write("speed", t, np.sin(t) * 50 + 50)
    w.write("gear", t[::1000], np.arange(60) % 6)
```

Capturing CAN with [python-can](https://python-can.readthedocs.io)? See [the Python README](python/README.md#record-can-with-python-can).

### Rust

```rust
use pltx::{numeric_channel, LocalFile, Reader, Writer, WriterOptions};

let r = Reader::open(LocalFile::open("run.pltx")?)?;
let id = r.find("speed").unwrap();
let (start, _) = r.span().unwrap();
let (t, v) = r.read(id, start, start + 10.0)?;

let mut w = Writer::create("out.pltx", &[numeric_channel("speed", Some("km/h"))], &WriterOptions::default())?;
for (t, v) in t.iter().zip(&v) {
    w.push(0, *t, *v)?;
}
w.finish()?;
```

### C, on a data logger

```c
static pltx_rec rec;
pltx_rec_open(&rec, write_to_sd, &file, channels, 2, unix_time_now);
pltx_rec_row(&rec, t, values, NULL);   /* once per sample row */
pltx_rec_commit(&rec);                  /* before power-off */
```

The full example, memory options and build flags are in [`c/README.md`](c/README.md). The writer has run on an
ESP32-S3 board, with output byte-identical to the same recording made on a PC.

## What is in this repository

| Part | Language | What it does | Package |
| --- | --- | --- | --- |
| [`src/`](src) | Rust | Reader, writer, finalize, verify; local files, HTTP ranges and S3 | `pltx` (crates.io) |
| `pltx` command | Rust | `info`, `read`, `overview`, `stats`, `compare`, `notes`, `export`, `verify`, `finalize`, `import`, `cut`, `merge` | `pltx` with `--features cli`, or `pltxfile` |
| [`python/`](python) | Python | numpy arrays in and out, built on the Rust library | `pltxfile` (PyPI) |
| [`c/`](c) | C99 | Writer for microcontrollers | copy two files |
| [`FORMAT.md`](FORMAT.md) | | The specification, revision 3 | |
| [`conformance/`](conformance) | | Synthetic files and expected results for other implementations | |

Commands that write a new file never replace an existing one. With `--json`, every command (other than `--help` and
`--version`) prints exactly one JSON object, errors included, so scripts and agents can rely on the output. Run
`pltx --help` for the details.

## When to use something else

PLTX is built for time series of numbers and CAN frames. Other formats are better at other jobs:

| If you need | Use |
| --- | --- |
| Video, point clouds, images or arbitrary messages (robotics logs) | [MCAP](https://mcap.dev) |
| Exchange with automotive measurement and calibration tools | [ASAM MDF (MF4)](https://www.asam.net/standards/detail/mdf/) |
| CAN error frames and remote frames | BLF, readable with [python-can](https://python-can.readthedocs.io) |
| Tables for data warehouses and dataframes | [Apache Parquet](https://parquet.apache.org) (`pltx export` writes it) |
| Live data queried all the time | A time series database |

## Specification

[FORMAT.md](FORMAT.md) describes revision 3 of the format, which is frozen: files written today will read the same
way in the future. A file starts with `PLTX`, the revision and a compressed JSON catalog. Samples live in pages of up
to 2,048 values with simple codecs (constant, raw, byte-plane [Zstandard](https://facebook.github.io/zstd/), delta
times, bit-packed integers, CAN frames). Pages are grouped into segments, each ending in a commit. A finished file adds
a root index and, optionally, a directory copy and overview levels. All numbers are little-endian, and every block
except the small segment directories carries a CRC32.

Writing a reader in another language? Start with the [conformance files](conformance).

## For AI agents

[`AGENTS.md`](AGENTS.md) lists the rules an agent should follow when it reads recordings with `pltx`: start with
`info --json`, read short windows, and never compute statistics from overview rows.

## Contributing

Issues and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for the checks to run. Commits need a
[DCO](https://developercertificate.org/) sign-off (`git commit -s`), and test data must be synthetic.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

PLTX was started and is maintained by [Plotune](https://www.plotune.net). Your recordings stay readable without it:
everything here works offline, on your own files and your own storage. PLTX files also open in
[Plotune Bridge Web](https://bridge.plotune.net) and the Plotune desktop application.
