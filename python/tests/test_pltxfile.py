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


def test_compare_and_stats(tmp_path):
    t = np.arange(1000) / 100.0
    rng = np.random.default_rng(1)
    paths = []
    for run in range(2):
        temp, level = rng.normal(65, 1, 1000), rng.normal(5, 1, 1000)
        if run:
            temp += 4
            level[700] = -40
        paths.append(tmp_path / f"{run}.pltx")
        with pltxfile.Writer(paths[-1], ["temp", "level", "same"], created=0.0) as w:
            for name, v in (("temp", temp), ("level", level), ("same", np.ones(1000))):
                w.write(name, 1000.0 + t, v)
    s = pltxfile.open(paths[1]).stats("level")
    assert (s["min"], s["min_at"]) == (-40, 7.0)
    assert s["std"] == pytest.approx(np.std(level))
    c = pltxfile.compare(paths[0], pltxfile.open(paths[1]), changed=True)
    assert [(x["name"], x["changed"]) for x in c["channels"]] == [("level", "min"), ("temp", "mean")]
    assert c["channels"][0]["b"]["min_at"] == 7.0 and c["hidden"] == 1
    assert c["b"]["file"] == str(paths[1])
    c = pltxfile.compare(paths[0], paths[1], "level", start=0, end=5)
    assert c["channels"][0]["b"]["count"] == 501 and "hidden" not in c
    assert len(pltxfile.compare(paths[0], paths[1], np.array(["temp", "same"]))["channels"]) == 2
    for bad in (dict(changed=-1), dict(channels=["nothing"]), dict(channels=[]), dict(start=50), dict(start=5, end=1), dict(end=float("nan"))):
        with pytest.raises(ValueError):
            pltxfile.compare(paths[0], paths[1], **bad)
    f = pltxfile.open(paths[0])
    f.close()
    with pytest.raises(ValueError, match="closed"):
        pltxfile.compare(f, paths[1])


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


def test_writer_round_trip(tmp_path):
    path = tmp_path / "w.pltx"
    t = 1767225600.0 + np.arange(50_000) / 100.0
    speed = np.sin(np.arange(50_000) * 0.01) * 50
    frames = np.zeros(10, dtype=pltxfile.CAN_DTYPE)
    frames["id"] = np.arange(10) + 0x100
    frames["len"] = 3
    frames["data"][:, :3] = 7
    with pltxfile.Writer(path, [{"name": "speed", "unit": "km/h"}, "gear", {"name": "can0", "kind": "can"}],
                         created=1767225600.0, segment_samples=1000) as w:
        w.write("speed", t, speed)
        w.write("gear", t[::100], np.arange(500) % 6)
        w.write_can("can0", t[:10], frames)
    f = pltxfile.open(path)
    assert f.finalized
    assert f.channels[0]["unit"] == "km/h"
    rt, rv = f.read("speed")
    assert np.array_equal(rt, t) and np.array_equal(rv, speed)
    ct, cf = f.read("can0")
    assert np.array_equal(cf, frames)
    assert f.overview("speed", bins=1024)["source"] == "index"
    assert pltxfile.verify(path)["ok"]


def test_writer_refuses_time_going_back(tmp_path):
    w = pltxfile.Writer(tmp_path / "bad.pltx", ["a"])
    w.write("a", [1.0, 2.0], [0.0, 0.0])
    with pytest.raises(ValueError):
        w.write("a", [1.5], [0.0])
    with pytest.raises(KeyError):
        w.write("b", [3.0], [0.0])
    w.close()


def test_writer_does_not_replace_a_file_unless_asked(tmp_path):
    path = tmp_path / "keep.pltx"
    path.write_bytes(b"precious")
    with pytest.raises(FileExistsError):
        pltxfile.Writer(path, ["a"])
    assert path.read_bytes() == b"precious"
    with pytest.raises(ValueError):
        pltxfile.Writer(path, ["a", "a"], overwrite=True)
    assert path.read_bytes() == b"precious"
    with pltxfile.Writer(path, ["a"], overwrite=True) as w:
        w.write("a", [0.0, 1.0], [1.0, 2.0])
    assert pltxfile.verify(path)["ok"]


def test_second_review_python_behaviour(tmp_path):
    import gc
    import warnings

    with pytest.raises(FileNotFoundError):
        pltxfile.open(tmp_path / "missing.pltx")
    with pytest.raises(TypeError):
        pltxfile.Writer(tmp_path / "s.pltx", "speed")
    # A writer dropped without close() still writes its samples, with a warning.
    path = tmp_path / "dropped.pltx"
    w = pltxfile.Writer(path, ["x"])
    w.write("x", np.arange(1000.0), np.arange(1000.0))
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        del w
        gc.collect()
    assert any(issubclass(c.category, ResourceWarning) for c in caught)
    with pltxfile.open(path) as f:
        t, v = f.read("x")
        assert len(t) == 1000
        v *= 2  # arrays are writable
    with pytest.raises(ValueError):
        f.read("x")
    assert "overview_levels" in pltxfile.verify(path)


def test_meta_and_text_channels(tmp_path):
    path = tmp_path / "m.pltx"
    note = np.array([ord(c) for c in "çok iyi 🚗"] + [0], dtype=float)
    with pltxfile.Writer(path, ["speed", {"name": "Notes", "text": True}],
                         meta={"rig": "bench 2", "software": "fw 1.4"}) as w:
        w.write("speed", np.arange(10.0), np.arange(10.0))
        w.write("Notes", np.full(len(note), 3.0), note)
        w.write_note("Notes", 4.0, "ikinci")
    f = pltxfile.open(path)
    assert f.notes() == [(3.0, "çok iyi 🚗"), (4.0, "ikinci")]
    assert f.meta == {"rig": "bench 2", "software": "fw 1.4"}
    assert [c["text"] for c in f.channels] == [False, True]
    t, v = f.read("Notes")
    assert len(t) == len("çok iyi 🚗") + 1 + len("ikinci") + 1
    # Channel entries read back can be written again as they are.
    copy = tmp_path / "copy.pltx"
    with pltxfile.Writer(copy, f.channels, meta=f.meta) as w:
        w.write("Notes", t, v)
    assert pltxfile.open(copy).meta == f.meta
    with pytest.raises(ValueError):
        pltxfile.Writer(tmp_path / "bad.pltx", ["a"], meta={"rig": 2})


def test_notes_command_changes_a_copy_or_the_file(tmp_path):
    path = tmp_path / "n.pltx"
    with pltxfile.Writer(path, ["speed"]) as w:
        w.write("speed", np.arange(10.0), np.arange(10.0))
    pltx = [str(pathlib.Path(sys.executable).parent / "pltx")]
    out = tmp_path / "with-note.pltx"
    subprocess.run(pltx + ["notes", "add", str(path), "--at", "2", "start", "-o", str(out)], check=True)
    assert pltxfile.open(path).notes() == []
    assert pltxfile.open(out).notes() == [(2.0, "start")]
    subprocess.run(pltx + ["notes", "edit", str(out), "0", "başla", "--in-place"], check=True)
    assert pltxfile.open(out).notes() == [(2.0, "başla")]


def test_tolerance_percent(tmp_path):
    rng = np.random.default_rng(1)
    t = np.arange(5000) / 1000
    v = 65 + rng.uniform(0, 1, t.size)
    sizes = {}
    for p in (None, 0.1, 1):
        path = tmp_path / f"{p}.pltx"
        with pltxfile.Writer(path, ["temp"], tolerance_percent=p) as w:
            w.write("temp", t, v)
        with pltxfile.open(path) as f:
            assert f.tolerance_percent == p
            assert np.abs(f.read("temp")[1] - v).max() <= (p or 0) / 100
        sizes[p] = path.stat().st_size
    assert sizes[1] < sizes[0.1] < sizes[None]
    for bad in ("0.1%", "0.1", True):
        with pytest.raises(TypeError):
            pltxfile.Writer(tmp_path / "bad.pltx", ["temp"], tolerance_percent=bad)
    for bad in (0, -1, 1.5, float("nan")):
        with pytest.raises(ValueError):
            pltxfile.Writer(tmp_path / "bad.pltx", ["temp"], tolerance_percent=bad)
    assert not (tmp_path / "bad.pltx").exists()
    # A copy keeps the mark in any channel order, and rounded values are not rounded again.
    two = tmp_path / "two.pltx"
    with pltxfile.Writer(two, ["temp", "b"], tolerance_percent=0.1) as w:
        w.write("temp", t, v)
    channels = pltxfile.open(two).channels
    copy = tmp_path / "copy.pltx"
    with pltxfile.Writer(copy, channels[::-1]) as w:
        w.write("temp", t, v)
    assert pltxfile.open(copy).tolerance_percent == 0.1
    with pytest.raises(ValueError, match="already rounded"):
        pltxfile.Writer(tmp_path / "bad.pltx", channels, tolerance_percent=1)
    assert not (tmp_path / "bad.pltx").exists()
