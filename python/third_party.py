"""Write THIRD_PARTY_NOTICES.txt: the licenses of every Rust crate compiled into the pltxfile wheels.

Run from python/ before a release: python third_party.py
Needs cargo and the crates downloaded (any cargo build does that). Covers all target platforms.
SPDX-License-Identifier: Apache-2.0
"""

import json
import pathlib
import subprocess
import sys

OWN = {"pltx", "pltxfile"}
PATTERNS = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")


def main() -> int:
    here = pathlib.Path(__file__).resolve().parent
    meta = json.loads(
        subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked"],
            cwd=here,
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    )
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = next(i for i, p in packages.items() if p["name"] == "pltxfile")
    # Normal (non-dev, non-build) dependencies, for every platform.
    seen, todo = set(), [root]
    while todo:
        n = todo.pop()
        if n in seen:
            continue
        seen.add(n)
        for d in nodes[n]["deps"]:
            if any(k["kind"] is None for k in d["dep_kinds"]):
                todo.append(d["pkg"])
    crates = sorted(
        (packages[i] for i in seen if packages[i]["name"] not in OWN),
        key=lambda p: (p["name"], p["version"]),
    )
    out = [
        "Third-party software in the pltxfile package",
        "",
        "The pltxfile wheels contain compiled code from the Rust crates listed below. Each is distributed under the",
        "license shown; the license texts shipped with each crate follow the list.",
        "",
    ]
    for p in crates:
        out.append(f"{p['name']} {p['version']}: {p['license'] or 'see license file'}")
    texts: dict[str, list[str]] = {}
    for p in crates:
        d = pathlib.Path(p["manifest_path"]).parent
        files = sorted(f for f in d.iterdir() if f.is_file() and f.name.upper().startswith(PATTERNS))
        for f in files:
            texts.setdefault(f.read_text(encoding="utf-8", errors="replace").strip(), []).append(
                f"{p['name']} {p['version']} ({f.name})"
            )
        if not files:
            out.append(f"note: {p['name']} {p['version']} ships no license file; its license is {p['license']}")
    for text, owners in sorted(texts.items(), key=lambda kv: kv[1][0]):
        out += ["", "=" * 100, "Used by: " + ", ".join(owners), "=" * 100, "", text]
    (here / "THIRD_PARTY_NOTICES.txt").write_text("\n".join(out) + "\n", encoding="utf-8")
    print(f"{len(crates)} crates, {len(texts)} distinct license texts")
    return 0


if __name__ == "__main__":
    sys.exit(main())
