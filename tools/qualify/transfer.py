"""Private Wayland monitor, one Hub, 150 delayed sessions and surfaces."""
from pathlib import Path
import json
import os
import re
import shutil
import sys
import tempfile

from evidence import BASE, SCRATCH, ROOT, need, quantile, sha
from resources import network
from visual import adapter, fields

MAPS = ["bhop_eazy_v2", "bhop_strvfe02"]


def fixtures(r, lab, root):
    maps = root / "maps"
    maps.mkdir()
    hashes = {}
    for name in MAPS:
        raw = Path(os.environ["MAPS"]) / (name + ".bsp")
        path = maps / raw.name
        shutil.copyfile(raw, path)
        hashes[name] = sha(path)
        need(hashes[name] == sha(raw), "fixture copy")
        r.execute([lab, "cook-sim", path, path.with_suffix(".cvmap-sim")])
        r.execute([lab, "cook-vis", path, path.with_suffix(".cvmap-vis"), "--no-game"])
    r.trace["parameters"].update(inputs=hashes, players=150, rate=100, size="720x405",
                                 rtt_ms=50, A="clean", B="8ms before first present")


def sample(r, binary, root, env, n, delay):
    with tempfile.TemporaryDirectory(dir=root) as temp:
        path = Path(temp)
        (path / "maps").symlink_to(root / "maps", target_is_directory=True)
        (path / "server.toml").write_text("""
bind = "127.0.0.1:0"
maps_dir = "maps"
cooked_dir = "maps"
mapcycle = ["bhop_eazy_v2", "bhop_strvfe02"]
cache_enabled = false
database = "trial.sqlite"
[auth]
allow_guest = true
[hub]
enabled = true
capacity = 150
key_file = "trial.seed"
countdown_seconds = 2
""")
        out = r.execute([binary, "prepared_hub_present", "--ignored", "--nocapture", "--test-threads=1"],
                        env=dict(env, CARVE_TRIAL=str(path), CARVE_PLAYERS=str(n),
                                 CARVE_PRESENT_DELAY_MS=str(delay),
                                 VK_ICD_FILENAMES=adapter()["VK_ICD_FILENAMES"]), timeout=200)
    return out


def check(out, n, delay):
    need("RTX 2060 SUPER Vulkan 720x405" in out and "Server full" not in out, "presentation or admission")
    links, up, down, tx, rx = fields(out, r"relay links=(\d+) up=(\d+) down=(\d+) min_up_us=(\d+) min_down_us=(\d+)")
    need(links == n and min(up, down) >= n and min(tx, rx) >= 25_000, "RTT or links")
    need(fields(out, r"source frames during Prepare=(\d+)")[0] >= n, "source presentation stalled")
    event = fields(out, r"(hop prepared=.*)", str)[0]
    v = {k: int(x) for k, x in re.findall(r"(\w+)=(\d+)", event)}
    need(all(v[k] == n for k in ("prepared", "committed", "presented", "devices", "sessions")),
         "handoff incomplete")
    need(v["errors"] == 0 and v["injected_us"] == delay*1000 <= v["before_present_us"], "present boundary")
    elapsed, batch, stamps = (json.loads(fields(out, name+r"=(\[.*?\])", str)[0])
                              for name in ("elapsed_us", "batch_us", "pass_ns"))
    need(len(elapsed) == len(batch) == len(stamps) == n and min(stamps) > 0, "missing timestamp")
    need(min(elapsed) >= 50_000 and all(t <= b for t, b in zip(elapsed, batch)), "impossible handoff")
    need(len(re.findall(r"Transferred +bhop_strvfe02 +[\d.]+ ms from Commit +device_opens=1", out)) == n,
         "device reopened or missing presentation")
    need(fields(out, r"transfer traffic=.*population=(\d+) after_quit=(\d+)") == [n, 0],
         "population before and after shutdown")
    need("declined: 0" in out and "invalid: 0" in out, "wire rejection")
    pss, = fields(out, r"preloaded Pss:\s+(\d+) kB")
    peak, = fields(out, r"preloaded VmHWM:\s+(\d+) kB")
    threads, = fields(out, r"preloaded Threads:\s+(\d+)")
    need(peak >= pss > 0 and threads > n, "missing resources")
    return dict(pss_kib=pss, peak_kib=peak, threads=threads, p99_us=quantile(elapsed, .99), p50_us=quantile(elapsed, .5),
                max_us=max(elapsed), batch_p99_us=quantile(batch, .99), batch_max_us=max(batch),
                skew_us=v["skew_us"], delay_ms=delay, up=up, down=down,
                min_up_us=tx, min_down_us=rx, gpu_p99_ns=quantile(stamps, .99))


def measure(r):
    sys.path.insert(0, str(ROOT / "tools/bench"))
    from window import desktop
    binary = r.compile("client", "lib", features="qualification")
    lab = r.compile("lab")
    logs = BASE / "monitor" / r.trace["sha"]
    logs.mkdir(parents=True, exist_ok=True)
    r.trace["before"] = network()
    r.begin()
    with tempfile.TemporaryDirectory(dir=SCRATCH) as path:
        root = Path(path)
        fixtures(r, lab, root)
        with desktop(root, logs) as env:
            def arm(label, cycle):
                delay = {"A": 0, "B": 8}[label]
                row = check(sample(r, binary, root, env, 150, delay), 150, delay)
                print("transfer", cycle, label, row, flush=True)
                r.require(row["p99_us"] < 200_000, "Commit to destination present")
                return row
            pairs = r.pairs(4, arm, {"p99_us": 200_000})
    rows = [v for pair in pairs for v in pair.values()]
    r.trace["after"] = network()
    for key in ["RcvbufErrors", "SndbufErrors"]:
        r.require(r.trace["before"]["udp"][key] == r.trace["after"]["udp"][key], key)
    r.metrics.update(players=150, sessions=150*len(rows), presentations=150*len(rows),
                     worst_p99_us=max(v["p99_us"] for v in rows),
                     batch_max_us=max(v["batch_max_us"] for v in rows))
    r.measured("present", "ready", "commit", "rtt", "players", "devices")
    r.witness.update(completeness=True, perturbation=True)
