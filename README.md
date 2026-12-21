# PLTX

**Your recordings stay readable without Plotune.** PLTX is an open, seekable file format for signal and CAN
recordings. This repository holds the format description, a reader and command-line tool in Rust, a Python package,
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

## Commands

| Command | What it does |
|---|---|
| `info` | Channels, units, kinds, time span, structure. `--counts` adds sample counts. |
| `read` | Raw samples of one channel in a time window. CSV without a limit, or JSON (at most 2,000 samples, with `truncated` and `total`). |
| `overview` | First, minimum, maximum and last value per time bin, for plots and for finding events. Uses the stored overview index when it matches, otherwise reads the raw data and says so. |
| `stats` | Count, minimum, maximum and mean from raw samples. |
| `export` | CSV or Parquet, for one or more channels (`--all` for every numeric channel). |
| `verify` | Checks every checksum, pointer and time order. |
| `finalize` | Drops an incomplete tail left by a recorder that stopped, and adds the root index. |

Every command takes `--json`; stdout then carries only data, and warnings go to stderr. `--from` and `--to` are
seconds from the start of the recording or ISO 8601 dates, both inclusive. `AGENTS.md` describes the rules an AI agent
should follow when it reads recordings with this tool.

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
