#!/usr/bin/env python3
"""Check an actual bhop_starlight door with a short temporary timing course."""
import argparse
import math
from pathlib import Path
import re
import subprocess as sp
import tempfile

from lifts import dedicated
from sessions import BIN, ROOT, require

OUT = ROOT / "artifacts/renders/doors"
MAP = "bhop_starlight"
COURSE = """0 start 0 -1872 12 -161 -1816 59 -120 350 -1840 35 -159.96875 0 180
0 end 0 -2080 6 -162 -2025 67 -78 0
"""


def run(temp, maps, game):
    db = temp / "door.sqlite"
    course = temp / "door.zones"
    course.write_text(COURSE)
    sp.run([BIN / "carve-lab", "import-zones", maps / (MAP + ".bsp"), course,
            db, "--replace"], cwd=temp, check=True)
    client = [BIN / "carve-client", "--no-config", "--no-cfg", "--no-props",
              "--maps", maps, "--game", game, "--size", "800x450",
              "--camera", "-1840 35 -100 0 180", "--no-hud"]

    def capture(name, seconds, expected, online=None, watch=False):
        args = ["--connect", online] if online else [MAP, "--db", db]
        args += ["--command", "!spec"] if watch else ["--jump-after", "10"]
        log = OUT / (name + ".log")
        png = OUT / (name + ".png")
        with log.open("w") as stream:
            sp.run([*client, *args, "--render", png, "--settle", str(seconds)],
                   cwd=temp, stdout=stream, stderr=sp.STDOUT, check=True, timeout=30)
        text = require(log, "validation errors 0", "0 stalls  0 I/O overflows",
                       "dt 10ms  Css", "saved ")
        if online:
            require(log, "invalid: 0", "NetworkStats { inputs:")
        if watch:
            require(log, "watching: Some(Watching { world: true")
        elif seconds > 1.6:
            require(log, "phase: Finished", "wr_ns: Some(984030473)")
        m = re.search(r"hinge  30  Vec3\(([-e.\d]+), ([-e.\d]+), 0.0\)", text)
        angle = math.degrees(math.atan2(float(m[2]), float(m[1]))) if m else 0
        # In this line the first full degree occurs on recorded frame 7.
        # Check the displayed fractional pose against the last received
        # clock. Network delay changes which frame we see, never its angle.
        if online and watch:
            frame = int(re.search(r"elapsed_ns: (\d+)", text)[1]) / 10_000_000
            fraction = float(re.search(r"spectator fraction  ([\d.]+)", text)[1])
            expected = -(frame - 7 + fraction)
            if not -55 <= expected <= -37:
                raise RuntimeError(f"{name} outside the target arc")
        if abs(angle - expected) > .001:
            raise RuntimeError(f"{name} expected {expected} degrees, got {angle}")
        print(f"{name} {angle:.5f} degrees", flush=True)
        return png.read_bytes()

    shut = capture("shut", .18, 0)
    swing = capture("swing", .85, -46)
    opened = capture("open", 1.75, -90)
    if len({shut, swing, opened}) != 3 or capture("return", 6.48, 0) != shut:
        raise RuntimeError("Door must visibly move and return to its original pose")
    if capture("watch", .53, -46, watch=True) != swing:
        raise RuntimeError("First-person replay failed to restore door angle")
    with dedicated(temp, maps, MAP, db, OUT, 2) as addr:
        if capture("online", 1.75, -90, online=addr) != opened:
            raise RuntimeError("Local and online doors differ")
        capture("online-watch", .53, -46, online=addr, watch=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("maps", type=Path)
    parser.add_argument("--game", type=Path)
    args = parser.parse_args()
    maps = args.maps.resolve()
    game = args.game.resolve() if args.game else next(
        p.parent for p in maps.parents if p.name.lower() == "cstrike")
    OUT.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=OUT) as work:
        run(Path(work), maps, game)
    print("Door checks passed", OUT)
