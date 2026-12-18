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

from fixture import surf_fixture

ROOT = pathlib.Path(__file__).resolve().parents[2]


def suite(maps):
    return ["bhop_alos", "bhop_octagon", "bhop_lego2", "bhop_challenjour_v2",
            surf_fixture(maps), "surf_classics2", "surf_me", "surf_4am"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("maps", type=pathlib.Path)
    parser.add_argument("--out", type=pathlib.Path, default=ROOT / "artifacts/bench")
    parser.add_argument("--loads", type=int, default=9)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--ticks", type=int, default=12000)
    parser.add_argument("--idle", type=int, default=12)
    parser.add_argument("--backend", choices=("sqlite", "postgres"), default="sqlite")
    parser.add_argument("--suite", choices=("standard", "active", "memory", "hub"), default="standard",
                        help="full v0.1 set plus secure, only 32p, B03 ten-minute runs or Wave 1 Hub scaling")
    opts = parser.parse_args()
    pg = opts.backend == "postgres"
    if pg and ("CARVE_TEST_POSTGRES" not in os.environ or opts.suite == "standard"):
        parser.error("Use tools/bench/pg-cluster.sh with --suite active or memory for PostgreSQL")
    if sys.platform != "linux":
        parser.error("Linux procfs is required for process accounting")
    if min(opts.repeats, opts.loads) < 1 or opts.ticks < 10000 or opts.idle < 5:
        parser.error("Use positive sample counts, >= 10000 ticks and >= 5 seconds idle")
    out = opts.out.resolve()
    out.mkdir(exist_ok=True, parents=True)
    db = out / ("pg" if pg else "measurement.sqlite")
    cache = out / "game-cache"
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    release = target / "release"
    build = ["cargo", "build", "--locked", "--release", "-p", "carve-server",
             "--bin", "carve-server", "--example", "measure"]
    if pg:
        build.extend(["--features", "postgres"])
    subprocess.run(build, check=True, cwd=ROOT)
    cpu = next(s.split(":", 1)[-1].strip() for s in pathlib.Path("/proc/cpuinfo").read_text().splitlines()
               if s.startswith("model name"))
    output = [cpu, platform.platform(), subprocess.check_output(["rustc", "-V"], text=True).strip(),
              " ".join(build), f"backend={opts.backend} suite={opts.suite}", "RUSTFLAGS=" + os.environ.get("RUSTFLAGS", ""),
              "process CPU affinity " + str(sorted(os.sched_getaffinity(0))),
              f"{opts.loads if opts.suite == 'standard' else 0} load samples, "
              f"{opts.repeats if opts.suite != 'memory' else 1} active repetitions per cell, "
              f"{'600 s' if opts.suite == 'memory' else str(opts.ticks) + ' ticks'} after 1000 warmup"]
    print("\n".join(output), flush=True)

    def run(name, cached=False, players=0, mode="sim", ticks=opts.ticks):
        bsp = opts.maps / (name + ".bsp")
        result = subprocess.run([release / "examples/measure", bsp, db, str(players),
                                 str(ticks if players else 0), cache if cached else "raw", mode, opts.backend],
                                check=True, text=True, stdout=subprocess.PIPE)
        # Idle RSS includes a bound ServerRuntime, which announces its world before the CSV.
        lines = (s for s in result.stdout.splitlines() if not s.startswith("Hub generation "))
        row, = csv.DictReader(lines)
        return row

    def save(name, rows):
        with (out / name).open("w", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=rows[0].keys())
            writer.writeheader()
            writer.writerows(rows)

    def emit(msg):
        print(msg, flush=True)
        output.append(msg)

    loads = []
    for name in (suite(opts.maps) if opts.suite == "standard" else ()):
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
    if loads:
        save("server-load.csv", loads)

    active = []
    for name in ("surf_me", "bhop_lego2"):
        cells = [(1, "sim"), (1, "wire"), (32, "sim")] if loads else []
        if opts.suite != "memory":
            cells.append((32, "wire"))
        if opts.suite == "hub":
            cells.extend((n, "hub") for n in (32, 64, 150, 500))
        else:
            cells.append((32, "capture" if opts.suite == "memory" else "secure"))
        for players, mode in cells:
            if opts.suite == "memory":
                ticks = 40000 if name == "surf_me" else 60000
                rows = [run(name, True, players, mode, ticks)]
            else:
                rows = [run(name, True, players, mode) for _ in range(opts.repeats)]
            r = rows[0]
            if opts.suite == "memory":
                emit(f"{name} wall_ms={r['wall_ms']} warm_rss_kib={r['warm_rss_kib']} "
                     f"vm_kib={r['vm_kib']} pg_sample_peak_kib={r['pg_sample_peak_kib']} "
                     f"cin_growth={int(r['cin_bytes']) - int(r['warm_cin_bytes'])} B")
            emit(f"{r['backend']} modules={r['modules']} mix={r['command_mix']} "
                 f"extra_lines={r['extra_commands']} ticks={r['ticks']}")
            active.extend(rows)
            med = [statistics.median(float(r[k]) for r in rows)
                   for k in ("p50_us", "p95_us", "p99_us", "rss_kib", "moving_pct")]
            worst = max(float(r["p99_us"]) for r in rows)
            emit(f"{name} dt={rows[0]['dt_us']}us {players} {mode} p50/95/99 us "
                 f"{med[0]:.3f}/{med[1]:.3f}/{med[2]:.3f} worst-p99={worst:.3f} "
                 f"rss_kib={med[3]:.0f} moving={med[4]:.2f}% "
                 f"hwm_kib={max(int(r['hwm_kib']) for r in rows)} "
                 f"pg_rss_kib={statistics.median(int(r['pg_rss_kib']) for r in rows)} "
                 f"pg_pss_kib={statistics.median(int(r['pg_pss_kib']) for r in rows)} "
                 f"cin_bytes={r['cin_bytes']} "
                 f"flags_dropped/total={sum(int(r['dropped_flags']) for r in rows)}/"
                 f"{sum(int(r['flags']) for r in rows)}")
            if opts.suite == "hub":
                emit(f"UDP payload Mbps={statistics.median(float(v['udp_payload_mbps']) for v in rows):.5f} "
                     f"max_probes={max(int(v['max_probes']) for v in rows)} "
                     f"shed={sum(int(v['avatar_shed']) for v in rows)} "
                     f"held={sum(int(v['held_poses']) for v in rows)}")
            save("server-active.csv", active)

    if opts.suite != "standard":
        (out / "server-summary.txt").write_text("\n".join(output) + "\n")
        return

    cmd = [release / "carve-server", "--no-config", "--no-console", opts.maps.resolve() / "surf_4am.bsp", "--bind", "127.0.0.1:0",
           "--db", db, "--cache", cache, "--seconds", str(opts.idle)]
    # Keep the standalone runtime's signing seed beside its disposable DB.
    with subprocess.Popen(cmd, cwd=out, stdout=subprocess.PIPE, text=True) as p:
        lines = []
        for line in p.stdout:
            lines.append(line)
            if line.startswith("carve-hub UDP "):
                break
        if not lines or not lines[-1].startswith("carve-hub UDP "):
            raise RuntimeError("idle server failed to start")
        proc = pathlib.Path(f"/proc/{p.pid}")

        def cpu_ticks():
            fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
            return int(fields[11]) + int(fields[12])

        clock = os.sysconf("SC_CLK_TCK")
        cpu_start = cpu_ticks()
        started = time.monotonic()
        # The runtime parks an idle world. Sample before its exit so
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
