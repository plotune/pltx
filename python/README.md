# pltxfile

Read and write PLTX recordings with numpy arrays. Reading works from a local file, over HTTP with byte ranges, or from S3 (AWS, Cloudflare R2,
MinIO, presigned URLs). The package also installs the `pltx` command.

```python
import pltxfile

f = pltxfile.open("run.pltx")
print(f.names, f.duration)
t, v = f.read("speed", start=10, end=20)   # seconds from the start, both inclusive
print(f.stats("speed"))                     # count, min, max, mean, std and when, from raw samples
pltxfile.compare("run-1.pltx", "run-2.pltx", changed=True)   # what changed, largest first

with pltxfile.Writer("copy.pltx", f.channels[:1]) as w:   # same name and unit
    w.write(f.names[0], t, v)
```

`Writer` never replaces an existing file unless you pass `overwrite=True`. Always close it, or use a `with` block:
`close()` writes the samples still buffered, the root index and a 1,024-bin overview for the channels that gain from
one. `File` also works in a `with`
block. Arrays returned by `read` are ordinary writable numpy arrays.

`f.meta` is the recording's free-form information (strings such as test setup, software version or result); write it
with `Writer(..., meta={"rig": "bench 2"})`. A channel entry with `"text": True` holds text such as notes: one Unicode
scalar value per sample, all with the note's time, and 0 ends a note. `f.notes()` returns `(time, text)` pairs and
`Writer.write_note(name, time, text)` appends one; `pltx notes` adds, edits or removes notes in an existing file.

`Writer(..., tolerance_percent=0.1)` makes noisy recordings much smaller: each value may change by at most 0.1% of the
usual range of its channel nearby. The limit is 1. Channels of whole numbers, text, `enum` and CAN channels stay exact. The file
records the percentage (`f.tolerance_percent`; None means exact), and every reader opens it as before. Leave it out to
keep every value exact. A copy made with `Writer(path, f.channels)` keeps the percentage, and rounding it again is
refused.

## Record CAN with python-can

Frames from any [python-can](https://python-can.readthedocs.io) interface go into a CAN channel as a structured
array of `CAN_DTYPE`:

```python
import can, numpy as np, pltxfile

with can.Bus(interface="socketcan", channel="can0") as bus:
    msgs = [bus.recv() for _ in range(1000)]
msgs = [m for m in msgs if not (m.is_remote_frame or m.is_error_frame)]  # data frames only

frames = np.zeros(len(msgs), dtype=pltxfile.CAN_DTYPE)
for f, m in zip(frames, msgs):
    f["id"], f["len"] = m.arbitration_id, len(m.data)
    f["data"][: len(m.data)] = list(m.data)
    f["flags"] = (
        (0 if m.is_rx else 1)
        | (2 if m.is_fd else 0)
        | (4 if m.is_extended_id and m.arbitration_id <= 0x7FF else 0)
        | (8 if m.bitrate_switch else 0)
        | (16 if m.error_state_indicator else 0)
    )

with pltxfile.Writer("can.pltx", [{"name": "can0", "kind": "can"}]) as w:
    w.write_can("can0", [m.timestamp for m in msgs], frames)
```

Flags, from the lowest bit: transmit, FD, extended identifier (needed only for IDs up to 0x7FF), BRS and ESI. PLTX
stores data frames only; remote and error frames are left out. CAN FD payloads must have a valid FD length (0 to 8,
12, 16, 20, 24, 32, 48 or 64 bytes); a batch with any other length is refused, so pad such frames first.

PLTX files stay readable without Plotune. The format, the command and more examples are described at
https://github.com/plotune/pltx. Started and maintained by Plotune.
