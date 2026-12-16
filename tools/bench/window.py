"""Optional Linux integration test on a new, private GNOME Shell 50 virtual monitor.

Uses PyGObject, dbus-daemon, gnome-shell and a software Vulkan ICD.
No connection to the user's display, session or system bus. Run at repo root.
"""
import contextlib
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time

from gi.repository import Gio, GLib


@contextlib.contextmanager
def process(args, env, log, **kwargs):
    child = sp.Popen(args, env=env, stdin=kwargs.pop("stdin", sp.DEVNULL), stdout=log, **kwargs)
    try:
        yield child
    finally:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(3)
            except sp.TimeoutExpired:
                child.kill()
                child.wait()


def wait_for(child, ready):
    deadline = time.monotonic() + 10
    while not ready():
        if child.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f"startup failed for {child.args[0]}, check artifacts/bench/window")
        time.sleep(0.05)


@contextlib.contextmanager
def seat(root):
    # The test creates a one-off seat on this particular virtual monitor.
    # Never look up or inherit an ambient bus address.
    bus = Gio.DBusConnection.new_for_address_sync(
        f"unix:path={root}/bus",
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None, None)
    service = "org.gnome.Mutter.RemoteDesktop"
    path = "/org/gnome/Mutter/RemoteDesktop"
    iface = service

    def send(method, signature=None, *args):
        data = GLib.Variant(signature, args) if signature else None
        return bus.call_sync(service, path, iface, method, data, None,
                             Gio.DBusCallFlags.NONE, 1500, None).unpack()

    def key(code, pressed):
        send("NotifyKeyboardKeycode", "(ub)", code, pressed)
        time.sleep(0.05)

    def motion(dx, dy):
        send("NotifyPointerMotionRelative", "(dd)", dx, dy)
        time.sleep(0.12)

    path = send("CreateSession")[0]
    iface += ".Session"
    send("Start")
    try:
        yield key, motion, send
    finally:
        send("Stop")
        bus.close_sync(None)


def exercise(root):
    with seat(root) as (key, motion, _):
        motion(4, 4)
        key(1, True)  # Dismiss the initial GNOME overview
        key(1, False)
        time.sleep(0.5)
        motion(778, 438)  # Enter the centered window. Must not turn the camera.
        time.sleep(0.3)
        motion(-150, 50)
        key(63, True)  # F5 save
        key(63, False)
        motion(200, -100)
        motion(250, 150)
        key(17, True)  # W forward
        time.sleep(0.18)
        key(17, False)
        time.sleep(0.28)
        key(1, True)
        key(1, False)
        key(16, True)  # Q on the pause panel
        key(16, False)


@contextlib.contextmanager
def desktop(root, logs):
    address = f"unix:path={root}/bus"
    display = "carve-test"
    env = dict(PATH=os.environ["PATH"], LANG="C.UTF-8", HOME=str(root), TMPDIR=str(root),
               XDG_RUNTIME_DIR=str(root), XDG_SESSION_TYPE="wayland", WAYLAND_DISPLAY=display,
               GSETTINGS_BACKEND="memory", XDG_CURRENT_DESKTOP="ubuntu:GNOME",
               DBUS_SESSION_BUS_ADDRESS=address,
               DBUS_SYSTEM_BUS_ADDRESS=address, LIBGL_ALWAYS_SOFTWARE="1", GSK_RENDERER="cairo",
               VK_ICD_FILENAMES="/usr/share/vulkan/icd.d/lvp_icd.json")
    config = root / "bus.conf"
    config.write_text(f"""<busconfig><type>session</type><listen>{address}</listen>
        <policy context="default"><allow send_destination="*"/><allow receive_sender="*"/>
        <allow own="*"/></policy></busconfig>""")
    with contextlib.ExitStack() as stack:
        log = stack.enter_context((logs / "desktop.log").open("w"))
        bus = stack.enter_context(process(["dbus-daemon", f"--config-file={config}", "--nofork"],
                                          env, log, stderr=sp.STDOUT))
        wait_for(bus, (root / "bus").is_socket)
        desk = stack.enter_context(process(["gnome-shell", "--headless", "--wayland", "--no-x11",
                                            "--virtual-monitor=1600x900@120", f"--wayland-display={display}"],
                                           env, log, stderr=sp.STDOUT))
        wait_for(desk, (root / display).is_socket)
        yield env


def run(root, logs, map_file):
    client = logs / "client.log"
    protocol = logs / "protocol.log"
    with contextlib.ExitStack() as stack:
        env = stack.enter_context(desktop(root, logs))
        out = stack.enter_context(client.open("w"))
        trace = stack.enter_context(protocol.open("w"))
        window = stack.enter_context(process(["target/release/carve-client", str(map_file),
                                              "--size", "960x540", "--db", str(root / "test.sqlite"),
                                              "--frames", "600", "--vsync", "--no-cache", "--no-config",
                                              "--no-cfg", "--sensitivity", "1.25"],
                                             env | {"WAYLAND_DEBUG": "client"}, out, stderr=trace))
        wait_for(window, lambda: "ready  " in client.read_text())
        time.sleep(1.0)
        exercise(root)
        assert window.wait(5) == 0
    data = client.read_text()
    print(data)
    assert ".locked()" in protocol.read_text()
    assert "pitch: 2.75, yaw: 171.75," in data
    assert "Saved location 1" in data and "validation errors 0" in data
    assert re.search(r"[1-9]\d+ ticks  0 stalls  0 I/O overflows", data)
    eye = re.search(r"eye: Vec3\(([0-9.]+), (-?[0-9.]+),", data)
    assert eye and 3700.0 < float(eye[1]) < 3910.0 and -9936.0 < float(eye[2]) < -9900.0
    assert "600 frames" not in data


if __name__ == "__main__":
    logs = Path("artifacts/bench/window").resolve()
    logs.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=logs) as temp:
        run(Path(temp), logs, Path(sys.argv[1]) / "bhop_lego2.bsp")
