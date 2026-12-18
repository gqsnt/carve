#!/usr/bin/env python3
"""Exercise the release lobby, two live servers, timed comparisons and bot views.

Pass the CS:S maps directory. A short purpose-built timing course uses an
ordinary starting corridor in bhop_lego2. These times are fixture results.
No existing records, zone data, server configs or favorites are changed.
"""
import argparse
from contextlib import ExitStack
from pathlib import Path
import re
import subprocess as sp
import tempfile
import time

from fixture import surf_fixture

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release"
OUT = ROOT / "artifacts/renders/sessions"

SPRINT = """0 start 0 3864 -10132 56 3960 -9830 256 350 3920 -9936 160 0 180
0 cp    1 3734 -10132 64 3750 -9830 300 0
0 end   0 3624 -10132 64 3656 -9830 300 0
"""


def require(log, *expected):
    text = log.read_text()
    for part in expected:
        if part not in text:
            raise RuntimeError(f"{log} missing {part!r}\n{text[-1100:]}")
    return text


def check_frame(name, *expected):
    image = OUT / (name + ".png")
    if image.stat().st_size < 128:
        raise RuntimeError(f"Short image {image}")
    log = OUT / (name + ".log")
    text = require(log, "validation errors 0", "saved ", *expected)
    if "lobby " in text:
        print(next(line for line in text.splitlines() if line.startswith("lobby ")), flush=True)
    else:
        require(log, "0 stalls  0 I/O overflows")
        draws = re.search(r" (\d+) draws \(", text)[1]
        phase = re.search(r"phase: (\w+)", text)[1]
        print(f"{name}  {phase}  {draws} draws", flush=True)


def stop(p):
    if p.poll() is None:
        p.terminate()
        try:
            p.wait(5)
        except sp.TimeoutExpired:
            p.kill()
            p.wait()


def wait_for(p, log, pattern):
    start = time.monotonic()
    while not (m := re.search(pattern, log.read_text())):
        if p.poll() is not None or time.monotonic() - start > 20:
            raise RuntimeError(f"Waiting for {pattern} in {log}\n{log.read_text()[-700:]}")
        time.sleep(.02)
    return m


def exercise(temp, maps, game):
    command = [BIN / "carve-client", "--no-cfg", "--maps", maps,
               "--game", game, "--size", "1280x720"]

    def capture(name, *args, expected=(), config=None):
        profile = ["--config", config] if config else ["--no-config"]
        with (OUT / (name + ".log")).open("w") as log:
            sp.run([*command, *profile, "--render", OUT / (name + ".png"), *args],
                   cwd=temp, stdout=log, stderr=sp.STDOUT, check=True, timeout=60)
        check_frame(name, *expected)

    for page in ("home", "maps", "connect", "settings", "binds"):
        capture(page, "--panel", page)
    for panel in ("menu", "settings", "binds"):
        capture("pause-" + panel, "bhop_lego2", "--drive", "--settle", "1.37",
                "--panel", panel, expected=("phase: Running",))
    capture("surf", "surf_me", "--settle", "2.75", "--drive",
            expected=("dt 15ms  Css  air 150  auto false", "phase: Running"))
    capture("stage", surf_fixture(maps), "--settle", "2.27", "--drive", "--command", "sm_s2",
            expected=("phase: Running", "stage: 2, stages: 8, checkpoint: 0, checkpoints: 0, single_stage: true"))
    capture("bonus", surf_fixture(maps), "--settle", "2.9", "--drive", "--command", "!b3",
            expected=("phase: Running, track: 3",))
    capture("jump", "bhop_lego2", "--settle", "1.24", "--drive", "--command", "!mapinfo",
            expected=("dt 10ms  Css  air 1000  auto true", "phase: Running", ", jumps: 1,", "  •  air 1000"))
    capture("sw", "bhop_octagon", "--settle", "1", "--drive", "--command", "sm_sw",
            expected=("Style SW",))
    vote = ["--command", "!nominate surf_me", "--command", "!rtv", "--drive"]
    switched = ("dt 10ms  Css  air 1000  auto true", "Loading local map  surf_me",
                "dt 15ms  Css  air 150  auto false", "phase: Running")
    capture("local-vote", "bhop_lego2", *vote, "--settle", "2.72",
            expected=(*switched, "180 ticks"))

    zones = temp / "sprint.zones"
    db = temp / "bhop.sqlite"
    zones.write_text(SPRINT)
    sp.run([BIN / "carve-lab", "import-zones", maps / "bhop_lego2.bsp", zones,
            db, "--replace"], cwd=temp, check=True)
    course = ["bhop_lego2", "--db", db]
    for name, jump, final, delta in [
        ("prior", ".32", "732617886", "gate: Finish, speed: 24023, personal: None, world: None"),
        ("green", ".51", "677241881", "millis: -55, speed: Some(1977)"),
        ("red", ".32", "732617886", "millis: 55, speed: Some(-1977)"),
    ]:
        capture(name, *course, "--jump-after", jump, "--settle", "1.59",
                expected=("phase: Finished", "elapsed_ns: " + final, delta))
    capture("cp", *course, "--jump-after", ".32", "--settle", "1.24",
            expected=("phase: Running", "gate: Checkpoint(1)", "millis: 26"))
    for name, cmd, world in [("watch", "!spec", "true"), ("pr", "!bot pr", "false")]:
        capture(name, *course, "--settle", ".38", "--command", cmd,
                expected=("watching: Some(Watching { world: " + world, "actors  0 runners"))

    with ExitStack() as stack:
        def spawn(name, args):
            path = OUT / (name + ".log")
            output = stack.enter_context(path.open("w"))
            child = sp.Popen(args, cwd=temp, stdin=sp.PIPE, stdout=output, stderr=sp.STDOUT)
            stack.callback(stop, child)
            return child, path

        servers = {}
        profile = temp / "client.toml"
        with profile.open("w") as cfg:
            for mode in ("surf", "bhop"):
                # Keep the generated signing key alongside the disposable config.
                settings = temp / (mode + ".toml")
                settings.write_text((ROOT / "config" / settings.name).read_text()
                                    + f'\n[hub]\nkey_file = "{mode}.key"\n')
                service, log = spawn("server-" + mode, [
                    BIN / "carve-server", "--config", settings,
                    "--maps", maps, "--bind", "127.0.0.1:0", "--props-dir", temp,
                    "--cache", temp / "cache", "--db", temp / (mode + ".sqlite"),
                    "--console", "--seconds", "60"])
                address = wait_for(service, log, r"UDP (127\.0\.0\.1:\d+) ready")[1]
                servers[mode] = service, log, address
                cfg.write(f'[[favorites]]\naddress = "{address}"\nname = "{mode}"\n')

        connect = ["--connect", servers["bhop"][2]]
        pilot, pilot_log = spawn("pilot", [
            *command, "--no-config", *connect, "--name", "Taylor", "--drive",
            "--settle", "9", "--command", "!mapinfo", "--render", OUT / "pilot.png"])
        wait_for(pilot, pilot_log, r"ready [\d.]+ ms")
        capture("favorites", "--panel", "favorites", config=profile,
                expected=("2 favorites  2 replies", "Carve • Surf  surf_me  surf 66.666 Hz  0/32",
                          "Carve • Bhop  bhop_lego2  bhop 100 Hz  1/32"))
        for line in (OUT / "favorites.log").read_text().splitlines():
            if line.startswith("favorite  "):
                print(line, flush=True)
        for name, action, n in [("pair", "!ghost wr", 2), ("hidden", "!hide", 0)]:
            capture(name, *connect, "--name", "Lee", "--command", "!noclip",
                    "--command", action, "--command", "say Local UDP play",
                    "--settle", ".9", "--camera", "3810 -10080 192 22 107",
                    expected=(f"actors  {n} runners", "Lee  ›  Local UDP play", "invalid: 0"))
        capture("scores", *connect, "--name", "runner", "--panel", "scores",
                "--drive", "--settle", "1.21",
                expected=("scoreboard  2 players  2 pings", "invalid: 0"))
        capture("online-bot", *connect, "--name", "Jules", "--command", "!replay",
                "--settle", ".38", expected=("watching: Some(Watching { world: true",))
        if pilot.wait(15):
            raise RuntimeError(pilot_log.read_text()[-700:])
        check_frame("pilot", "Carve • Bhop", "NetworkStats { inputs:", "invalid: 0")
        capture("online-zones", *connect, "--name", "Jules", "--zones",
                "--settle", ".46", "--camera", "3810 -10080 192 22 107",
                expected=("actors  0 runners  3 zones", "invalid: 0"))
        for mode, (service, log, _) in servers.items():
            service.stdin.write(b"quit\n")
            service.stdin.flush()
            if service.wait(10):
                raise RuntimeError(log.read_text()[-700:])
            text = require(log, "invalid: 0", "send_errors: 0", "io_overflows: 0",
                           "plugin_errors: 0", "joined: " + ("0" if mode == "surf" else "6"),
                           "course_updates: " + ("0" if mode == "surf" else "6"))
            if mode == "surf":
                require(log, "ticks: 0", "queries: 1")
            print(mode, text.splitlines()[-1], flush=True)

        settings = temp / "mixed.toml"
        settings.write_text('[hub]\ncountdown_seconds = 2\nkey_file = "mixed.key"\n')
        mixed, log = spawn("server-auto", [
            BIN / "carve-server", "--config", settings, "--maps", maps,
            "--map", "bhop_lego2", "--mapcycle", "bhop_lego2,surf_me",
            "--db", temp / "mixed.sqlite", "--bind", "127.0.0.1:0",
            "--cache", temp / "cache", "--console", "--seconds", "30"])
        address = wait_for(mixed, log, r"UDP (127\.0\.0\.1:\d+) ready")[1]
        # A timed attempt stays in Overtime. Enter practice on the outgoing
        # map, then hold forward through the signed Commit into ordinary play.
        capture("online-vote", "--connect", address, "--command", "!noclip",
                *vote, "--settle", "4.92",
                expected=(switched[0], "Activated  surf_me  66.666 Hz", *switched[2:],
                          "NetworkStats { inputs:", "invalid: 0"))
        # Reconstruct a real sloping finish from the local collision world
        # on each side of the handshake. No course coordinates in this test
        # are imported into the server or written into the user's database.
        camera = ["--zones", "--no-hud", "--no-props", "--settle", "1.2",
                  "--camera", "-7908 13580 -260 30 190"]
        capture("gate-local", "surf_me", *camera, expected=("actors  0 runners  1 zones",))
        capture("gate-online", "--connect", address, *camera,
                expected=("actors  0 runners  1 zones", "invalid: 0"))
        if (OUT / "gate-local.png").read_bytes() != (OUT / "gate-online.png").read_bytes():
            raise RuntimeError("The remote finish differs from the local course")
        mixed.stdin.write(b"quit\n")
        mixed.stdin.flush()
        if mixed.wait(10):
            raise RuntimeError(log.read_text()[-700:])
        text = require(log, "surf_me  Preparing", "invalid: 0", "send_errors: 0",
                       "io_overflows: 0", "plugin_errors: 0", "joined: 2", "transfers: 1", "course_updates: 3")
        print("auto", text.splitlines()[-1], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("maps", type=Path)
    parser.add_argument("--game", type=Path, help="directory containing cstrike")
    opts = parser.parse_args()
    maps = opts.maps.resolve()
    game = opts.game.resolve() if opts.game else next(
        p.parent for p in maps.parents if p.name.lower() == "cstrike")
    OUT.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=OUT) as work:
        exercise(Path(work), maps, game)
    print("Session checks passed", OUT)
