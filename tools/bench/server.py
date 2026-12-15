#!/usr/bin/env python3
"""Fresh process server measurements. Usage from the checkout root
   python3 tools/bench/server.py /path/to/maps
"""
import argparse
import csv
import os
import pathlib
import platform
import statistics
import subprocess
import sys
import time

SUITE = ["bhop_alos", "bhop_octagon", "bhop_lego2", "bhop_challenjour_v2",
         "surf_santorini_ksf", "surf_classics2", "surf_me", "surf_4am"]
ROOT = pathlib.Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("maps", type=pathlib.Path)
    parser.add_argument("--out", type=pathlib.Path, default=ROOT / "artifacts/bench")
    parser.add_argument("--loads", type=int, default=9)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--ticks", type=int, default=12000)
    parser.add_argument("--idle", type=int, default=12)
    opts = parser.parse_args()
    if sys.platform != "linux":
        parser.error("Linux procfs is required for process accounting")
    if min(opts.repeats, opts.loads) < 1 or opts.ticks < 10000 or opts.idle < 5:
        parser.error("Use positive sample counts, >= 10000 ticks and >= 5 seconds idle")
    out = opts.out.resolve()
    out.mkdir(exist_ok=True, parents=True)
    db = out / "measurement.sqlite"
    cache = out / "game-cache"
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    release = target / "release"
    subprocess.run(["cargo", "build", "--locked", "--release", "-p", "carve-server",
                    "--bin", "carve-server", "--example", "measure"], check=True, cwd=ROOT)
    cpu = next(s.split(":", 1)[-1].strip() for s in pathlib.Path("/proc/cpuinfo").read_text().splitlines()
               if s.startswith("model name"))
    output = [cpu, platform.platform(), subprocess.check_output(["rustc", "-V"], text=True).strip(),
              "cargo build --locked --release", "RUSTFLAGS=" + os.environ.get("RUSTFLAGS", ""),
              "process CPU affinity " + str(sorted(os.sched_getaffinity(0))),
              f"{opts.loads} load samples, {opts.repeats} active repetitions per cell, {opts.ticks} ticks after 1000 warmup"]
    print("\n".join(output), flush=True)

    def run(name, cached=False, players=0, mode="sim"):
        bsp = opts.maps / (name + ".bsp")
        result = subprocess.run([release / "examples/measure", bsp, db, str(players),
                                 str(opts.ticks if players else 0), cache if cached else "raw", mode],
                                check=True, text=True, stdout=subprocess.PIPE)
        return next(csv.DictReader(result.stdout.splitlines()))

    def save(name, rows):
        with (out / name).open("w", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=rows[0].keys())
            writer.writeheader()
            writer.writerows(rows)

    def emit(msg):
        print(msg, flush=True)
        output.append(msg)

    loads = []
    for name in SUITE:
        run(name)
        run(name, True)
        for cached in (False, True):
            rows = [run(name, cached) for _ in range(opts.loads)]
            loads.extend(rows)
            columns = []
            for key, reduce in [("map_us", statistics.median), ("ready_us", statistics.median),
                                ("rss_kib", statistics.median), ("hwm_kib", max)]:
                columns.append(f"{key}={reduce(int(r[key]) for r in rows)}")
            if any(int(r["writes"]) for r in rows):
                raise RuntimeError(f"unprimed cache for {name}")
            emit(f"{name} dt={rows[0]['dt_us']}us {rows[0]['cache']} " + " ".join(columns))
    save("server-load.csv", loads)

    active = []
    for name in ("surf_me", "bhop_lego2"):
        for players in (1, 32):
            for mode in ("sim", "wire"):
                rows = [run(name, True, players, mode) for _ in range(opts.repeats)]
                active.extend(rows)
                med = [statistics.median(float(r[k]) for r in rows)
                       for k in ("p50_us", "p95_us", "p99_us", "rss_kib", "moving_pct")]
                worst = max(float(r["p99_us"]) for r in rows)
                emit(f"{name} dt={rows[0]['dt_us']}us {players} {mode} p50/95/99 us "
                     f"{med[0]:.3f}/{med[1]:.3f}/{med[2]:.3f} worst-p99={worst:.3f} "
                     f"rss_kib={med[3]:.0f} moving={med[4]:.2f}%")
    save("server-active.csv", active)

    cmd = [release / "carve-server", "--no-config", "--no-console", opts.maps / "surf_4am.bsp", "--bind", "127.0.0.1:0",
           "--db", db, "--cache", cache, "--seconds", str(opts.idle)]
    with subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True) as p:
        lines = []
        for line in p.stdout:
            lines.append(line)
            if line.startswith("UDP "):
                break
        if not lines or not lines[-1].startswith("UDP "):
            raise RuntimeError("idle server failed to start")
        proc = pathlib.Path(f"/proc/{p.pid}")

        def cpu_ticks():
            fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
            return int(fields[11]) + int(fields[12])

        clock = os.sysconf("SC_CLK_TCK")
        cpu_start = cpu_ticks()
        started = time.monotonic()
        # The child blocks on the empty socket. Sample before its exit so
        # only the ready interval is counted, with no startup/shutdown CPU.
        try:
            p.wait(timeout=opts.idle - 1)
        except subprocess.TimeoutExpired:
            pass
        used = cpu_ticks() - cpu_start
        elapsed = time.monotonic() - started
        status = (proc / "status").read_text().splitlines()
        lines.extend(p.stdout)
        if p.wait() != 0 or not any("ticks: 0," in ln for ln in lines):
            raise RuntimeError("idle test was interrupted")
        output.extend(s.rstrip() for s in lines)
        rss = " ".join(s.strip() for s in status if s.startswith(("VmHWM:", "VmRSS:")))
        emit(f"surf_4am 15ms empty {elapsed:.3f}s measured {used} CPU ticks at {clock}Hz, "
             f"{100 * used / clock / elapsed:.3f}% of one CPU, {rss}")
    (out / "server-summary.txt").write_text("\n".join(output) + "\n")


if __name__ == "__main__":
    main()
