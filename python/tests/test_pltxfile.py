import json
import pathlib
import subprocess
import sys

import numpy as np
import pytest

import pltxfile

CONF = pathlib.Path(__file__).resolve().parents[2] / "conformance"


def expected(name):
    return json.loads((CONF / name.replace(".pltx", ".json")).read_text())


@pytest.mark.parametrize("name", ["numeric.pltx", "unfinished.pltx", "overview.pltx"])
def test_numeric_matches_conformance(name):
    f = pltxfile.open(CONF / name)
    want = expected(name)
    assert [c["name"] for c in want["channels"]] == f.names
    for ch, rows in want["samples"].items():
        t, v = f.read(ch)
        assert t.dtype == np.float64 and v.dtype == np.float64
        w = np.array(rows, dtype=float).reshape(-1, 2)
        assert np.array_equal(t, w[:, 0])
        assert np.array_equal(v, w[:, 1])


def test_can_frames():
    f = pltxfile.open(CONF / "can.pltx")
    t, frames = f.read("bus")
    rows = expected("can.pltx")["samples"]["bus"]
    assert len(frames) == len(rows)
    for (tt, fid, bus, flags, data), x, ft in zip(rows, frames, t):
        assert ft == tt and x["id"] == fid and x["bus"] == bus and x["flags"] == flags
        assert bytes(x["data"][: x["len"]]).hex() == data


def test_window_stats_and_overview():
    f = pltxfile.open(CONF / "overview.pltx")
    t, v = f.read("wave", start=1, end=2)
    assert t[0] == 1.0 and t[-1] == 2.0 and len(t) == 41
    s = f.stats("wave")
    assert s["count"] == 1200 and s["max"] == 100.0
    o = f.overview("wave", bins=256)
    assert o["source"] == "index"
    assert o["max"].max() == 100.0


def test_unknown_channel_and_bad_files():
    f = pltxfile.open(CONF / "numeric.pltx")
    with pytest.raises(KeyError, match="closest"):
        f.read("temp")
    with pytest.raises(ValueError, match="revision 2"):
        pltxfile.open(CONF / "invalid-revision-2.pltx")
    assert pltxfile.verify(CONF / "invalid-checksum.pltx")["ok"] is False
    assert pltxfile.verify(CONF / "numeric.pltx")["ok"] is True


def test_finalize(tmp_path):
    p = tmp_path / "u.pltx"
    p.write_bytes((CONF / "unfinished.pltx").read_bytes())
    r = pltxfile.finalize(p)
    assert r["dropped_bytes"] == 5
    assert pltxfile.open(p).finalized


def test_command_is_installed():
    exe = pathlib.Path(sys.executable).parent / "pltx"
    out = subprocess.run([str(exe), "info", str(CONF / "numeric.pltx"), "--json"], capture_output=True, text=True, check=True)
    assert json.loads(out.stdout)["channels"][0]["name"] == "temperature"
