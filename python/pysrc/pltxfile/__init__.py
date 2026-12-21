"""Read PLTX recordings into numpy arrays.

    import pltxfile
    f = pltxfile.open("run.pltx")          # or https://... or s3://bucket/key
    t, v = f.read("speed", start=10, end=20)

Times passed in (start, end) are seconds from the start of the recording, both
inclusive. Returned times are the times stored in the file.
"""

from __future__ import annotations

import numpy as np

from . import _pltxfile

__all__ = ["open", "File", "verify", "finalize", "CAN_DTYPE"]
__version__ = "0.1.0"

#: Layout of one CAN or CAN FD frame returned by File.read for CAN channels.
#: flags: bit 0 transmit, 1 FD, 2 extended identifier, 3 BRS, 4 ESI. data holds
#: `len` payload bytes followed by zero padding.
CAN_DTYPE = np.dtype(
    [("id", "<u4"), ("bus", "<u2"), ("flags", "u1"), ("len", "u1"), ("data", "u1", (64,))]
)


class File:
    """An open PLTX file: a local path, an http(s):// URL with range support, or s3://bucket/key."""

    def __init__(self, location: str):
        self._f = _pltxfile.File(str(location))

    @property
    def channels(self) -> list[dict]:
        """Catalog entries: name, kind ("numeric" or "can"), unit, description, source, enum."""
        return self._f.channels()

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
        """count, non_finite, min, max and mean, computed from raw samples."""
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


def verify(location: str) -> dict:
    """Check every checksum, pointer and time order. Returns {"ok", "problems", "notes", ...}."""
    return _pltxfile.verify(str(location))


def finalize(path, dry_run: bool = False) -> dict:
    """Drop an incomplete tail and add the root index to a local file. Never use on a file still being written."""
    return _pltxfile.finalize(str(path), dry_run)
