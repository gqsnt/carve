#!/usr/bin/env python3
"""Check rendering, collision, UDP and first-person seeking on a real mover.

This uses a temporary vertical timing course on one lift in surf_nebula.
The runner boards automatically. No forward motion or artificial velocities.
"""
import argparse
from contextlib import ExitStack, contextmanager
from pathlib import Path
import re
import subprocess as sp
import tempfile

from sessions import BIN, ROOT, require, stop, wait_for

OUT = ROOT / "artifacts/renders/lifts"
MAP = "surf_nebula"
ZONES = """0 start 0 -9592 -8 -3010 -9420 216 -2970 0 -9504 104 -3008.46875 70 0
0 end 0 -9592 -8 -2740 -9420 216 -2630 0
"""


@contextmanager
def dedicated(temp, maps, name, db, out, joins):
    with ExitStack() as stack:
        path = out / "server.log"
        log = stack.enter_context(path.open("w"))
        server = sp.Popen([BIN / "carve-server", "--no-config", "--maps", maps, "--map",
                            name, "--db", db, "--no-cache", "--bind", "127.0.0.1:0",
                            "--console", "--seconds", "32"], cwd=temp,
                           stdin=sp.PIPE, stdout=log, stderr=sp.STDOUT)
        stack.callback(stop, server)
        addr = wait_for(server, path, r"UDP (127\.0\.0\.1:\d+) ready")[1]
        yield addr
        server.stdin.write(b"quit\n")
        server.stdin.flush()
        if server.wait(10):
            raise RuntimeError(path.read_text()[-700:])
        print(require(path, "invalid: 0", "io_overflows: 0", f"joined: {joins}",
                      "send_errors: 0", "plugin_errors: 0").splitlines()[-1])


def run(temp, maps, game):
    db = temp / "lift.sqlite"
    course = temp / "ride.zones"
    course.write_text(ZONES)
    sp.run([BIN / "carve-lab", "import-zones", maps / (MAP + ".bsp"), course,
            db, "--replace"], cwd=temp, check=True)
    camera = ["--camera", "-9504 104 -2640 88 0", "--no-hud"]
    client = [BIN / "carve-client", "--no-config", "--no-cfg", "--no-props",
              "--maps", maps, "--game", game, "--size", "960x540"]

    def capture(name, seconds, overhead=False, online=None, watch=False):
        args = ["--connect", online] if online else [MAP, "--db", db]
        if overhead:
            args += camera
        if watch:
            args += ["--command", "!spec"]
        log = OUT / (name + ".log")
        png = OUT / (name + ".png")
        with log.open("w") as stream:
            sp.run([*client, *args, "--render", png, "--settle", str(seconds)],
                   cwd=temp, stdout=stream, stderr=sp.STDOUT, check=True, timeout=30)
        text = require(log, "validation errors 0", "0 stalls  0 I/O overflows",
                       "dt 15ms  Css", "saved ")
        if online:
            require(log, "invalid: 0", "NetworkStats { inputs:")
        if watch:
            require(log, "watching: Some(Watching { world: true")
        m = re.search(r"moved  510  Vec3\(0.0, 0.0, ([\d.]+)\)", text)
        rise = float(m[1]) if m else 0.
        if not overhead:
            eye = float(re.search(r"eye: Vec3\(-9504.0, 104.0, ([-\d.]+)\)", text)[1])
            error = abs(eye - (-3008.46875 + 64 + rise))
            print(name, "travel", rise, "eye", eye, "height error", f"{error:.6f}", flush=True)
            if error > .002 or not 0 < rise < 248:
                raise RuntimeError(f"{name} lost contact with the moving platform")
        else:
            print(name, "travel", rise, flush=True)
        return rise, png.read_bytes()

    shots = set()
    for name, seconds, expected in [("bottom", .5, 0), ("middle", 2.3, 127.5), ("top", 4.12, 248)]:
        rise, png = capture(name, seconds, True)
        if rise != expected or png in shots:
            raise RuntimeError(f"{name} lift image or translation mismatch")
        shots.add(png)
    require(OUT / "top.log", "phase: Finished", "elapsed_ns: 1680000000")
    capture("riding", 1.24)
    capture("watch", 1.54, watch=True)
    with dedicated(temp, maps, MAP, db, OUT, 3) as addr:
        capture("online", 2.1, online=addr)
        capture("online-watch", .9, online=addr, watch=True)
        rise, top = capture("online-top", 4.12, True, online=addr)
        if rise != 248 or top != (OUT / "top.png").read_bytes():
            raise RuntimeError("local and remote final lift poses differ")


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
    print("Lift checks passed", OUT)
