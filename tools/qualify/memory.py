"""One fixed-clock restart cell and one paced connect/drain cell."""
import os
from pathlib import Path
import math
import statistics
import subprocess as sp
import tempfile

from evidence import SCRATCH, need
from resources import proc, postgres, network, vram, pg as query


def trend(values, hours, quantum):
    """OLS across equally spaced observations. Bound absolute long-term drift
    and compare slope to twice the larger of measurement resolution and SE."""
    n = len(values)
    xs = [(i - (n-1)/2) * hours / (n-1) for i in range(n)]
    mean = statistics.mean(values)
    denom = sum(x*x for x in xs)
    slope = sum(x*(y-mean) for x, y in zip(xs, values)) / denom
    residual = sum((y-mean-x*slope)**2 for x, y in zip(xs, values))
    noise = max(quantum/hours, math.sqrt(residual/(n-2)/denom))
    return dict(bytes_per_hour=slope, noise=noise, low=min(values), peak=max(values),
                final=values[-1], flat=abs(slope) <= min(2*noise, 1 << 20))


def observe(r, binary, mode):
    args = [str(binary), mode]
    samples = []
    r.trace["observations"] = samples
    r.trace["before"] = network()
    with tempfile.TemporaryFile(dir=SCRATCH) as log:
        with sp.Popen(args, text=True, stdin=sp.PIPE, stdout=sp.PIPE, stderr=log) as process:
            try:
                header = process.stdout.readline().strip().split()
                need(header and header[0] == "allocator", "allocator perturbation")
                before, during, after = map(int, header[1:])
                need(during == before + (2 << 20) and before == after, "live counter")
                r.trace["allocator_control"] = header
                for n in range(22 if mode == "churn" else 17):
                    line = process.stdout.readline().split()
                    need(len(line) == 9 and line[0] == "sample", f"incomplete cell {n}")
                    index, ticks, resets, churn, live, capture, players, active = map(int, line[1:])
                    need(index == n and players == 32 and min(active, live) >= capture > 0, "work counters")
                    p = proc(process.pid)
                    pg = postgres()
                    if mode == "churn":
                        pg["flags"] = int(query("SELECT count(*) FROM carve.anticheat_flags"))
                    p.update(index=index, ticks=ticks, restarts=resets, churn=churn,
                             allocator=live, before_drain=active, capture=capture, players=players,
                             vram=vram(process.pid), pg=pg, connections=pg["connections"])
                    samples.append(p)
                    print(mode, index, "ticks", ticks, "live", live, "PSS", p["pss"], flush=True)
                    process.stdin.write("\n")
                    process.stdin.flush()
                need(process.wait(timeout=20) == 0, "memory process")
            finally:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=10)
                log.seek(0)
                r.trace["commands"].append(dict(args=args, code=process.returncode,
                                                 stderr=log.read().decode(errors="replace")))
    r.trace["after"] = network()
    return samples


def measure(r):
    paced = r.case == "churn"
    binary = r.compile("server", "example", "plateau", "postgres" if paced else None)
    r.trace["parameters"].update(players=32, rate=128, intervals=16,
                                 interval_s=30 if paced else 1800,
                                 warmup_s=180 if paced else 1800,
                                 rejoins_per_s=8 if paced else 0,
                                 fifo_drain=paced, backend="postgres" if paced else "sqlite")
    r.begin()
    all_samples = observe(r, binary, r.case)
    # First warm cycle spans one full queue at the measured flag rate.
    # Retain every observation, including the rising working set.
    samples = all_samples[5:] if paced else all_samples
    if paced:
        flags = [samples[i]["pg"]["flags"] for i in (0,-1)]
        need(flags[1] > flags[0] >= 1024, "incomplete FIFO warmup/flag pressure")
        r.metrics["flags"] = flags
    r.metrics["warmup_s"] = samples[0]["ticks"]/128
    hours = (samples[-1]["ticks"]-samples[0]["ticks"]) / (128*3600)
    wall = (samples[-1]["ns"]-samples[0]["ns"]) / 1e9
    need(hours == (480/3600 if paced else 8), "cell duration")
    need(not paced or wall >= 479, "unpaced churn")
    need(samples[-1]["restarts"] >= samples[-1]["ticks"], "restart pressure")
    need(samples[0]["churn"] == (1440 if paced else 0), "warmup rejoins")
    need(samples[-1]["churn"]-samples[0]["churn"] == (3840 if paced else 0), "rejoins")
    need(all(s["connections"] > 0 if paced else s["connections"] == 0 for s in samples), "connection sensor")
    r.metrics.update(players=32, hours=hours, wall_s=wall, ticks=samples[-1]["ticks"],
                     restarts=samples[-1]["restarts"], joins=samples[-1]["churn"],
                     pg_peak_pss=max(s["pg"]["pss"] for s in all_samples),
                     peak=max(s["peak"] for s in all_samples), max_capture=max(s["capture"] for s in samples))
    # Keep the pre-drain allocator gate. Also require a plateau after all
    # writes, including the test fence and encoder scratch in the live bytes.
    for k, quantum in [("pss", os.sysconf("SC_PAGE_SIZE")), ("before_drain", 1),
                       ("allocator", 1), ("vram", 1 << 20)]:
        summary = trend([s[k] for s in samples], hours, quantum)
        r.metrics[k] = summary
        r.noise[k] = summary["noise"]
        r.reserve[k] = 2*summary["noise"]
        r.require(summary["flat"], k + " slope")
    for k in ("fds", "threads", "connections"):
        r.metrics[k] = [samples[0][k], max(s[k] for s in samples), samples[-1][k]]
        r.require(samples[-1][k] <= samples[0][k], k + " growth")
    r.measured("smaps_rollup", "allocator", "fd", "threads", "pg_connections", "vram", "cycles")
    r.witness.update(completeness=True, perturbation=True)
