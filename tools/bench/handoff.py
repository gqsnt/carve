"""Wave 1 native Hub handoff on the private GNOME monitor in window.py.

Run from the repository root with release binaries and the local map directory.
The initial join pins two local caches. Neither may affect the next map.
"""
import contextlib
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

from window import desktop, process, seat, wait_for


def run(root, logs, maps):
    config = root / "server.toml"
    template = Path("config/server.toml").read_text()
    config.write_text(template.replace('"127.0.0.1:27025"', '"127.0.0.1:0"')
                      + "\n[hub]\nenabled = true\ncountdown_seconds = 2\n")
    source = maps / "bhop_lego2.bsp"
    sim = root / "bhop_lego2.cvmap-sim"
    vis = root / "bhop_lego2.cvmap-vis"
    sp.run(["target/release/carve-lab", "cook-sim", source, sim], check=True)
    sp.run(["target/release/carve-lab", "cook-vis", source, vis, "--no-game"], check=True)
    client_log, hub_log = logs / "client.log", logs / "hub.log"
    with contextlib.ExitStack() as stack:
        env = stack.enter_context(desktop(root, logs))
        out = stack.enter_context(hub_log.open("w"))
        hub = stack.enter_context(process(
            ["target/release/carve-server", "--hub", "--config", config, "--maps-dir", maps,
             "--mapcycle", "bhop_lego2,surf_me", "--map", "bhop_lego2",
             "--console", "--seconds", "40", "--no-cache"],
            env, out, stdin=sp.PIPE, text=True, stderr=sp.STDOUT))

        def stop():
            if hub.poll() is None:
                hub.stdin.write("quit\n")
                hub.stdin.flush()
                hub.wait(5)

        stack.callback(stop)
        wait_for(hub, lambda: "carve-hub UDP" in hub_log.read_text())
        address = re.search(r"carve-hub UDP (\S+)", hub_log.read_text()).group(1)
        out = stack.enter_context(client_log.open("w"))
        client = stack.enter_context(process(
            ["target/release/carve-client", "--no-config", "--no-cfg", "--no-game",
             "--name", "Atlas", "--maps-dir", maps, "--connect", address, "--no-props",
             "--size", "960x540", "--fps", "40", "--vsync", "--frames", "360",
             "--no-cache", "--sim", sim, "--vis", vis],
            env, out, stderr=sp.STDOUT))
        wait_for(client, lambda: "ready  " in client_log.read_text())
        # Dismiss the initial overview on the private monitor. An unfocused
        # window correctly throttles to 10 Hz regardless of the --fps value.
        key, motion, _ = stack.enter_context(seat(root))
        motion(4, 4)
        key(1, True)
        key(1, False)
        motion(778, 438)
        for name in ("surf_me", "bhop_lego2"):
            hub.stdin.write(f"changelevel {name}\n")
            hub.stdin.flush()
            wait_for(client, lambda: f"Transferred  {name} " in client_log.read_text())
            hub.stdin.write("metrics\n")
            hub.stdin.flush()
        assert client.wait(28) == 0
    data = client_log.read_text()
    server = hub_log.read_text()
    times = re.findall(r"^Transferred +(\w+) +([\d.]+) ms from Commit", data, re.M)
    for line in data.splitlines():
        if line.startswith(("ready ", "Map ready ", "Transferred ", "view ")):
            print(line)
    print(server.splitlines()[-1])
    assert [name for name, _ in times] == ["surf_me", "bhop_lego2"]
    assert all(float(ms) < 200 for _, ms in times)
    assert "validation errors 0" in data and "360 frames" in data
    assert hub.returncode == 0 and server.count("Applied  ") == 2
    assert all(f"{key}: 0" in server for key in ["invalid", "send_errors", "plugin_errors", "io_overflows"])


if __name__ == "__main__":
    dest = Path("artifacts/wave1/handoff")
    dest.mkdir(parents=True, exist_ok=True)
    logs = Path(tempfile.mkdtemp(dir=dest))
    print(logs, flush=True)
    Path("scratch").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir="scratch", prefix="transfer-") as temp:
        run(Path(temp).resolve(), logs, Path(sys.argv[1]).resolve())
