"""Read and write PLTX recordings with numpy arrays.

    import pltxfile
    f = pltxfile.open("run.pltx")          # or https://... or s3://bucket/key
    t, v = f.read("speed", start=10, end=20)

    with pltxfile.Writer("out.pltx", [{"name": "speed", "unit": "km/h"}]) as w:
        w.write("speed", t, v)

Times passed in (start, end) are seconds from the start of the recording, both
inclusive. Returned times are the times stored in the file.
"""

from __future__ import annotations

import json
import warnings

import numpy as np

from . import _pltxfile

__all__ = ["open", "File", "Writer", "compare", "verify", "finalize", "CAN_DTYPE"]
__version__ = "0.5.0"

#: Layout of one CAN or CAN FD frame returned by File.read for CAN channels.
#: flags: bit 0 transmit, 1 FD, 2 extended identifier, 3 BRS, 4 ESI. data holds
#: `len` payload bytes followed by zero padding.
CAN_DTYPE = np.dtype(
    [("id", "<u4"), ("bus", "<u2"), ("flags", "u1"), ("len", "u1"), ("data", "u1", (64,))]
)


class _Closed:
    def __getattr__(self, name):
        raise ValueError("the file is closed")


class File:
    """An open PLTX file: a local path, an http(s):// URL with range support, or s3://bucket/key.

    Use it in a with block, or call close(), to release the file handle right away.
    """

    def __init__(self, location: str):
        self._f = _pltxfile.File(str(location))

    def close(self) -> None:
        self._f = _Closed()

    def __enter__(self) -> "File":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    @property
    def channels(self) -> list[dict]:
        """Catalog entries: name, kind ("numeric" or "can"), unit, description, source, enum, and text (True for
        a text channel such as recording notes, whose samples are Unicode code points). In a rounded file the first
        entry also has tolerance_percent, so that a Writer given this list keeps it."""
        return self._f.channels()

    @property
    def meta(self) -> dict[str, str]:
        """Free-form information about the recording, such as test setup, software version or result."""
        return dict(self._f.meta())

    @property
    def tolerance_percent(self) -> float | None:
        """The percentage the values were rounded with (see Writer), or None when they are exact."""
        return self._f.tolerance_percent()

    def notes(self, channel: str | None = None) -> list[tuple[float, str]]:
        """(time, text) of each note in a text channel, in file order. channel defaults to the file's only
        text channel; a file without one has no notes."""
        if channel is None:
            texts = [c["name"] for c in self._f.channels() if c["text"]]
            if not texts:
                return []
            if len(texts) > 1:
                raise ValueError(f"the file has several text channels ({', '.join(texts)}); choose one")
            channel = texts[0]
        return self._f.notes(channel)

    @property
    def names(self) -> list[str]:
        return [c["name"] for c in self._f.channels()]

    @property
    def span(self) -> tuple[float, float] | None:
        """First and last time stored in the file, or None when it holds no data yet."""
        return self._f.span()

    @property
    def start(self) -> float | None:
        s = self._f.span()
        return None if s is None else s[0]

    @property
    def duration(self) -> float:
        s = self._f.span()
        return 0.0 if s is None else s[1] - s[0]

    @property
    def finalized(self) -> bool:
        return self._f.finalized()

    def read(self, name: str, start: float | None = None, end: float | None = None):
        """Raw samples of one channel between start and end (seconds from the start, inclusive).

        Numeric channels give (times, values) as float64 arrays. CAN channels give
        (times, frames) where frames is a structured array of CAN_DTYPE.
        """
        t, v, kind = self._f.read_raw(name, start, end)
        times = np.frombuffer(t, dtype="<f8")
        if kind == "can":
            return times, np.frombuffer(v, dtype=CAN_DTYPE)
        return times, np.frombuffer(v, dtype="<f8")

    def count(self, name: str, start: float | None = None, end: float | None = None) -> int:
        return self._f.count(name, start, end)

    def stats(self, name: str, start: float | None = None, end: float | None = None) -> dict:
        """count, non_finite, min, max, mean and std, computed from raw samples.

        min_at and max_at are the first times of the minimum and maximum, in seconds from the start of the recording.
        """
        return self._f.stats(name, start, end)

    def overview(self, name: str, bins: int = 1024, start: float | None = None, end: float | None = None) -> dict:
        """First, min, max and last value per bin, for display and search only.

        Returns {"source": "index" or "scan", "start", "end", "first", "min", "max", "last"} with arrays.
        Compute means and other statistics from raw samples (read or stats), never from an overview.
        """
        source, rows = self._f.overview(name, bins, start, end)
        a = np.array(rows, dtype="<f8").reshape(-1, 6)
        out = {"source": source}
        for i, k in enumerate(["start", "end", "first", "min", "max", "last"]):
            out[k] = a[:, i]
        return out

    @property
    def traffic(self) -> tuple[int, int] | None:
        """(requests, bytes) used so far for a remote file."""
        return self._f.traffic()

    def __repr__(self) -> str:
        return f"<pltxfile.File {len(self.channels)} channels, {self.duration:.3f} s>"


def open(location: str) -> File:  # noqa: A001 - mirrors the builtin on purpose
    """Open a PLTX file: a path, an http(s):// URL or s3://bucket/key."""
    return File(location)


def compare(a, b, channels=None, start: float | None = None, end: float | None = None, changed=None) -> dict:
    """Statistics of two recordings side by side, as `pltx compare --json` gives them.

    a and b are open files or locations; start and end count from each file's own start. channels limits the names.
    With changed=True only channels that changed by 10 percent or more are returned, largest change first, and
    "possible" names those that slow noise can explain, or a fault in part of the run. A number sets another limit, and
    0 returns every difference. Numbers have 6 significant digits; File.stats has all of them.
    """
    if changed is None or isinstance(changed, (bool, np.bool_)):
        changed = 10.0 if changed else None
    elif not 0 <= changed < float("inf"):
        raise ValueError("changed must be a percentage of 0 or more")
    names = [channels] if isinstance(channels, str) else [] if channels is None else [str(c) for c in channels]
    if channels is not None and not names:
        raise ValueError("channels is empty; leave it out to compare every channel")
    files = [x if isinstance(x, File) else File(x) for x in (a, b)]
    for f in files:
        first, last = start or 0.0, f.duration if end is None else end  # duration refuses a closed file
        if f.span is not None and not first <= last:
            raise ValueError("the window is empty: start is after its end or after the end of a recording")
    return json.loads(_pltxfile.compare(files[0]._f, files[1]._f, names, start, end, changed))


def verify(location: str) -> dict:
    """Check every checksum, pointer and time order. Returns {"ok", "problems", "notes", ...}."""
    return _pltxfile.verify(str(location))


def finalize(path, dry_run: bool = False, overview=(1024,), force: bool = False) -> dict:
    """Drop an incomplete tail, add the root index and overview levels to a local file.

    overview lists bin counts (1024, 4096 or 16384); pass () for none. Channels that would gain too little
    from an overview get none. Never use on a file still being written.
    A tail that holds intact commits means the file is damaged; it is kept (an error is raised) unless force is true.
    """
    return _pltxfile.finalize(str(path), dry_run, list(overview), force)


class Writer:
    """Write a new PLTX file.

    channels is a list of names (numeric channels) or dicts with "name" and optionally "unit",
    "description", "source", "enum", "kind" ("numeric" or "can") and "text".
    meta is a dict of strings stored with the recording, such as test setup, software version or result.

    tolerance_percent makes the file smaller by rounding: 0.1 lets each value change by at most 0.1% of the usual
    range of its channel nearby. It must be a number above 0 and at most 1. Channels of whole numbers, text, "enum"
    and CAN channels stay exact. The file records the percentage. None (the default) keeps every value exact.

    Samples go to the file in segments; each ends with a commit, so a file cut short stays readable
    up to its last commit. Times must not decrease within a channel, and after a commit no channel
    may go back before the latest committed time. close() writes the root index and, by default,
    a 1,024-bin overview for the channels that gain from one; using the writer in a with block closes it.
    An existing file is not replaced unless overwrite is true.
    """

    def __init__(
        self,
        path,
        channels,
        created: float | None = None,
        segment_samples: int = 1 << 20,
        overwrite: bool = False,
        meta: dict[str, str] | None = None,
        tolerance_percent: float | None = None,
    ):
        if isinstance(channels, (str, bytes, dict)):
            raise TypeError("channels must be a list of names or dicts")
        if isinstance(tolerance_percent, (str, bytes, bool, np.bool_)):
            raise TypeError("tolerance_percent must be a number, such as 0.1 for 0.1%")
        # Entries from File.channels carry None, [] and text=False for absent fields; leave those out of the catalog.
        cat = [
            {k: v for k, v in c.items() if v is not None and v != [] and not (k == "text" and v is False)}
            if isinstance(c, dict)
            else {"name": str(c)}
            for c in channels
        ]
        # The mark of values that were rounded before belongs on the first entry, whatever the order of the channels.
        marks = [c.pop("tolerance_percent") for c in cat if "tolerance_percent" in c]
        if marks:
            cat[0]["tolerance_percent"] = max(marks)
        if meta and cat:
            cat[0]["meta"] = dict(meta)
        self._kinds = {c["name"]: c.get("kind", "numeric") for c in cat}
        self._w = _pltxfile.Writer(str(path), json.dumps(cat), created, segment_samples, overwrite, tolerance_percent)

    def write(self, name: str, times, values) -> None:
        """Append samples to a numeric channel. times and values are sequences or arrays of equal length."""
        t = np.ascontiguousarray(times, dtype="<f8")
        v = np.ascontiguousarray(values, dtype="<f8")
        if t.shape != v.shape or t.ndim != 1:
            raise ValueError("times and values must be one-dimensional and of equal length")
        self._w.write(name, t.tobytes(), v.tobytes())

    def write_note(self, name: str, time: float, text: str) -> None:
        """Append one note to a text channel (an entry with "text": True): its code points and a closing 0,
        all at time."""
        if not text or "\0" in text:
            raise ValueError("a note must not be empty or contain U+0000")
        values = [float(ord(c)) for c in text] + [0.0]
        self.write(name, [float(time)] * len(values), values)

    def write_can(self, name: str, times, frames) -> None:
        """Append CAN frames: frames is a structured array of CAN_DTYPE, one per time."""
        t = np.ascontiguousarray(times, dtype="<f8")
        f = np.ascontiguousarray(frames, dtype=CAN_DTYPE)
        if t.ndim != 1 or f.shape != t.shape:
            raise ValueError("times and frames must be one-dimensional and of equal length")
        self._w.write_can(name, t.tobytes(), f.tobytes())

    def commit(self) -> None:
        """Write everything buffered now, followed by a commit."""
        self._w.commit()

    def close(self, overview=(1024,)) -> int:
        """Finish the file: commit what is buffered, add the root index and the overview. Returns its size in bytes.

        Always close a writer (or use a with block): samples still buffered are only written here.
        """
        self._closed = True
        return self._w.close(list(overview))

    def __enter__(self) -> "Writer":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    def __del__(self):
        # A writer dropped without close() would lose everything still buffered: finish it, and say so.
        if hasattr(self, "_w") and not getattr(self, "_closed", False):
            warnings.warn("pltxfile.Writer was not closed; closing it now", ResourceWarning, stacklevel=2)
            try:
                self.close()
            except Exception:
                pass
