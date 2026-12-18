#!/usr/bin/env python3
"""Exercise the release lobby, settings, map changes and server on a private Wayland display."""
import contextlib
import json
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time
import tomllib

from window import desktop, process, seat, wait_for


def main(root, logs, maps):
    config = root / "client.toml"
    config.write_text(f"""# Hand-edited client setup
name = "pilot"
maps_dir = {json.dumps(str(maps))}
[video]
width = 960
height = 540
vsync = true
[mouse]
sensitivity = 1.25  # desk
""")
    settings = root / "server.toml"
    settings.write_text("[hub]\nenabled = true\ncountdown_seconds = 2\n")
    binary = Path("target/release").resolve()
    server = logs / "server.log"
    client = logs / "client.log"
    protocol = logs / "protocol.log"
    with contextlib.ExitStack() as stack:
        env = stack.enter_context(desktop(root, logs))
        service = stack.enter_context(process(
            [binary / "carve-server", "--config", settings, "--maps-dir", maps,
             "--bind", "127.0.0.1:0", "--name", "Carve test", "--console",
             "--mapcycle", "bhop_lego2,surf_me,bhop_octagon", "--seconds", "90"],
            env, stack.enter_context(server.open("w")), cwd=root, stdin=sp.PIPE, stderr=sp.STDOUT))
        wait_for(service, lambda: "UDP 127.0.0.1" in server.read_text())
        addr = re.search(r"UDP (127\.0\.0\.1:\d+) ready", server.read_text())[1]
        print("Service", addr, flush=True)
        app = stack.enter_context(process(
            [binary / "carve-client", "--stats"], env | {"WAYLAND_DEBUG": "client"},
            stack.enter_context(client.open("w")), cwd=root, stderr=stack.enter_context(protocol.open("w"))))

        def saved():
            return tomllib.loads(config.read_text())

        def expect(text, count=1):
            print("Waiting for", text, count, flush=True)
            wait_for(app, lambda: client.read_text().count(text) >= count)
            time.sleep(.28)

        def loaded(name, rate, count=1):
            expect(f"  {name}  {rate} Hz", count)

        expect("ready  ")
        time.sleep(.8)
        key, motion, send = stack.enter_context(seat(root))

        def tap(code):
            key(code, True)
            key(code, False)

        def type_text(text):
            codes = {" ": 57, ".": 52, ":": 39, "!": 2, "_": 12}
            for start, names in [(2, "1234567890"), (16, "qwertyuiop"),
                                 (30, "asdfghjkl"), (44, "zxcvbnm")]:
                codes.update((c, i + start) for i, c in enumerate(names))
            for c in text:
                seq = [codes[c]]
                if c in ":!_":
                    seq.insert(0, 42)
                for down, part in [(True, seq), (False, reversed(seq))]:
                    for code in part:
                        send("NotifyKeyboardKeycode", "(ub)", code, down)
                        time.sleep(.012)
            time.sleep(.06)

        def console(line, open_first=True):
            if open_first:
                tap(41)
            type_text(line)
            tap(28)

        motion(4, 4)
        tap(1)  # Dismiss the initial overview
        time.sleep(.5)
        motion(778, 438)
        tap(31)  # S, Settings
        tap(108)
        tap(28)
        type_text("1.5")
        tap(28)
        wait_for(app, lambda: saved()["mouse"]["sensitivity"] == 1.5)
        tap(48)  # B, Binds
        tap(28)
        tap(33)  # F replaces W
        wait_for(app, lambda: saved().get("binds", {}).get("f") == "+forward")
        tap(1)
        tap(1)
        print("Saved name, mouse and binds", flush=True)

        def add():
            tap(46)  # C, Direct connect
            type_text(addr)
            key(29, True)
            tap(33)  # Ctrl + F
            key(29, False)
            wait_for(app, lambda: saved().get("favorites", [{}])[0].get("address") == addr)
            tap(1)
            tap(33)  # F, Server favorites
            time.sleep(.2)

        add()
        tap(33)
        wait_for(app, lambda: not saved().get("favorites"))
        tap(1)
        add()
        tap(28)
        loaded("bhop_lego2", "100")
        assert saved()["recent"][0]["address"] == addr
        # A settings overlay keeps this session alive with neutral input.
        tap(1)
        tap(31)
        tap(108)
        tap(28)
        type_text("2.25")
        tap(28)
        wait_for(app, lambda: saved()["mouse"]["sensitivity"] == 2.25)
        tap(1)
        expect("Overlay closed")
        tap(41)
        type_text("sm_mapin")
        tap(15)  # Autocomplete to sm_mapinfo.
        tap(28)
        time.sleep(.16)
        tap(41)  # Return to play.
        console("!nominate surf_me")
        console("!rtv", False)
        tap(41)  # Keep the same play focus through both channel transfers.
        expect("Transferred  surf_me ")
        service.stdin.write(b"changelevel bhop_octagon\n")
        service.stdin.flush()
        expect("Transferred  bhop_octagon ")
        console("disconnect")
        expect("Menu  ")
        tap(41)
        type_text("map lego2")
        tap(15)  # Resolve the full local name from a substring
        tap(28)
        loaded("bhop_lego2", "100", 2)
        tap(63)  # Save a local practice position
        time.sleep(.2)
        # Local play stays frozen. Reassign forward to mouse, then swap
        # it with use on the wheel, then restore the physical W key.
        tap(1)
        tap(31)
        tap(48)
        tap(28)
        send("NotifyPointerButton", "(ib)", 274, True)
        send("NotifyPointerButton", "(ib)", 274, False)
        wait_for(app, lambda: saved()["binds"].get("mouse3") == "+forward")
        tap(28)
        send("NotifyPointerAxisDiscrete", "(ui)", 0, 1)
        tap(31)  # S confirms Swap with the existing +use binding.
        wait_for(app, lambda: saved()["binds"].get("mwheeldown") == "+forward")
        assert saved()["binds"]["mouse3"] == "+use"
        tap(28)
        tap(17)
        wait_for(app, lambda: saved()["binds"].get("w") == "+forward")
        tap(1)
        tap(1)
        expect("Overlay closed", 2)
        tap(41)
        type_text("connect ")
        tap(15)
        tap(28)
        loaded("bhop_octagon", "100")
        tap(1)
        key(29, True)
        tap(37)  # Ctrl + K, then Disconnect from the pause palette
        key(29, False)
        type_text("disconnect")
        tap(28)
        expect("Menu  ", 2)
        tap(25)  # P, Play local
        type_text("surf_me")
        tap(28)
        loaded("surf_me", "66.666")
        console("quit")
        assert app.wait(8) == 0
        service.stdin.write(b"quit\n")
        service.stdin.flush()
        assert service.wait(5) == 0
    data = client.read_text()
    stats = server.read_text()
    locks = protocol.read_text().count(".locked()")
    print(stats.splitlines()[-1])
    print("locks", locks, "ready", data.count("ready  "), "committed transfers", data.count("Transferred  "))
    assert locks >= 6
    assert "joined: 2" in stats and "transfers: 2" in stats and "invalid: 0" in stats
    assert "surf_me  Preparing" in stats and "io_overflows: 0" in stats
    assert "RTV passed  1/1  •  Changing to surf_me" in data
    # Four client sessions span six maps. Both transfers preserve their original
    # stream of input, cumulative stalls, GPU errors and one audio device.
    assert re.findall(r"^Transferred  (\w+) .*device_opens=1", data, re.M) == [
        "surf_me", "bhop_octagon"]
    assert data.count("Transferred  ") == 2 and data.count("validation errors 0") == 4
    assert data.count("0 stalls  0 I/O overflows") == 4 and "Saved location 1" in data
    assert "1.5  yaw 0.022" in data and '["F", "A", "S", "D"' in data
    assert "  •  air 1000" in data
    before = [int(i) for i in re.findall(r"Overlay opened  tick (\d+)", data)]
    after = [int(i) for i in re.findall(r"Overlay closed  tick (\d+)", data)]
    assert len(before) == 4 and len(after) == 2  # The last two disconnect and quit.
    print("ticks in settings  network", after[0] - before[0], "local", after[1] - before[1])
    assert after[0] > before[0] + 30 and after[1] == before[1]
    assert '["W", "A", "S", "D", "SPACE", "CTRL"]  sensitivity 2.25' in data
    assert len(saved()["recent"]) == 1 and len(saved()["favorites"]) == 1
    assert "# desk" in config.read_text() and "# Hand-edited" in config.read_text()
    print("PASS  local search, settings, rebind, favorites, recents, network, console, RTV, changelevel, pointer lock")


if __name__ == "__main__":
    logs = Path("artifacts/bench/lifecycle").resolve()
    logs.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=logs) as temp:
        main(Path(temp), logs, Path(sys.argv[1]).resolve())
