"""Diagnostics. Never subtract floors from a production tail."""
from pathlib import Path
import os
import re
import shutil
import sys
import tempfile

from evidence import BASE, ROOT, SCRATCH, need
from exact import test, floors_loc
from resources import network


def floors(r):
    sys.path.insert(0, str(ROOT / "tools/bench"))
    from window import desktop
    udp, cvmap = (r.compile("lab", "example", "floor_" + s) for s in ["udp", "cvmap"])
    present = r.compile("client", "example", "floor_present")
    hub = r.compile("server", "test", "runtime", "test-support")
    pair = Path(os.environ["CARVE_FLOOR_MAPS"])
    tmp = BASE / "floor_present"
    tmp.mkdir(parents=True, exist_ok=True)
    r.metrics["loc"] = floors_loc()
    r.begin()
    with tempfile.TemporaryDirectory(dir=SCRATCH) as path:
        root = Path(path)
        # Issue cache advice only on private copies. Preserve the originals.
        files = []
        for ext in ["sim", "vis"]:
            name = "surf_4am.cvmap-" + ext
            dest = root / name
            shutil.copyfile(pair / name, dest)
            with dest.open("rb") as f:
                os.fsync(f.fileno())
                os.posix_fadvise(f.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
            files.append(dest)
        results = [r.execute([cvmap, *files, *flags]) for flags in ([], [], ["--null"])]
        hashes = [re.findall(r"sha256=([0-9a-f]{64})", t) for t in results]
        need(len(hashes[0]) == 2 and hashes[0] == hashes[1] and hashes[2] != hashes[0], "decode/hash")
        sizes = [list(map(int, re.findall(r"decoded=(\d+)", t))) for t in results]
        need(min(sizes[0]) > 0 and sizes[0] == sizes[1] and sizes[2] == [0, 0], "null decode")
        r.measured("inflate")
        r.metrics["decoded"] = sizes[0]
        with tempfile.TemporaryDirectory(dir=SCRATCH) as display, desktop(Path(display), tmp) as env:
            out = r.execute([present], env=env, timeout=15)
            need("floor_present" in out and "fence_ns=" in out, "present")
            r.measured("TIMESTAMP_QUERY")
        text = test(r, hub, "floor_hub", ignored=True)
        need("ticks=64" in text and "pss_kib=" in text, "empty world process")
        r.measured("smaps_rollup")
        durable = r.execute(["tools/bench/pg-cluster.sh", sys.executable, "tools/qualify/floor_fsync.py"])
        need('diagnostic {"rows": 32' in durable, "independent reopen")
        r.measured("readback")
        r.metrics["commits_per_backend"] = 32
        before = network()
        packets = 0
        for n in (32, 150, 500):
            for rate in (66, 100, 128):
                for flag in ([], ["--null"]):
                    text = r.execute([udp, n, rate, *flag])
                    need(f"packets={n*64} " in text and "receive=" in text and "send=" in text,
                         "packet count")
                    packets += n*64 if not flag else 0
        after = network()
        r.trace.update(network=[before, after])
        r.metrics.update(echoes=packets, rcv_errors=after["udp"]["RcvbufErrors"]-before["udp"]["RcvbufErrors"])
        r.measured("getsockopt")
        r.witness.update(completeness=packets == 130944, perturbation=sizes[-1] == [0, 0])
