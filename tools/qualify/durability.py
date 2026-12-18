"""Private, destructive two-Hub integration test. Start only in pg-cluster.sh."""
import json
import os
from pathlib import Path
import re
import subprocess as sp
import tempfile

from evidence import SCRATCH, need
from resources import network, pg, postgres, proc


def collect(r, binary):
    host = Path(os.environ["PGHOST"]).resolve()
    need(host.parent == SCRATCH and host.name.startswith("pg-test-"), "require a private cluster")
    config = f"host={host} dbname=qualification user={os.environ['PGUSER']}"
    args = [str(binary), "seeded_hub_persistence", "--ignored", "--nocapture", "--test-threads=1"]
    trace = dict(args=args, output=[], resources=[], before=network())
    r.trace["commands"].append(trace)
    with tempfile.TemporaryFile(dir=SCRATCH) as log:
        process = sp.Popen(args, stdout=sp.PIPE, stderr=log, text=True,
                           env=dict(os.environ, CARVE_QUALIFICATION_POSTGRES=config))
        try:
            for line in process.stdout:
                trace["output"].append(line.rstrip())
                if line.startswith(("sample ", "sites ", "silent ", "seed ", "outage ")):
                    print(line.rstrip(), flush=True)
                if line.startswith(("sites ", "silent ", "sample ")) and "arm=X" not in line:
                    sample = dict(test=proc(process.pid), network=network())
                    if "backend=pg " in line:
                        sample["pg"] = postgres()
                    trace["resources"].append(sample)
            trace["code"] = process.wait(timeout=10)
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            log.seek(0)
            trace["stderr"] = log.read().decode(errors="replace")
    trace["after"] = network()
    text = "\n".join(trace["output"])
    need(trace["code"] == 0 and "test result: ok. 1 passed" in text,
         "two-Hub fixture " + trace["stderr"][-680:])
    need(len(trace["resources"]) == 20, "resource coverage")
    return text


def fields(line):
    return {k: (int(v) if v.isdigit() else v) for k, v in re.findall(r"(\w+)=(\w+)", line)}


def database_settings():
    settings = ("server_version", "shared_buffers", "max_wal_size", "wal_buffers", "wal_compression",
                "wal_init_zero", "wal_sync_method", "track_io_timing", "track_wal_io_timing",
                "log_autovacuum_min_duration", "log_checkpoints",
                "fsync", "synchronous_commit", "full_page_writes")
    values = pg("".join(f"SHOW {key};" for key in settings)).splitlines()
    need(len(values) == len(settings) and values[-3:] == ["on"] * 3, "missing durable PostgreSQL settings")
    return dict(zip(settings, values))


def measure(r):
    binary = r.compile("server", "test", "runtime", "test-support,postgres")
    r.trace["parameters"].update(players=100000, runs=1000000, maps=10, hubs=2, rate=100,
                                 outage_s=60, burst=3000, actors=500, blob_delay_ms=50,
                                 postgres=database_settings())
    r.begin()
    text = collect(r, binary)
    need(r.trace["parameters"]["postgres"] == database_settings(), "settings changed across recovery")
    r.trace["wal_io"] = json.loads(pg("SELECT json_agg(i) FROM pg_stat_io i WHERE object='wal'"))
    resources = r.trace["commands"][-1]["resources"]
    r.metrics.update(pg_peak_sampled_pss=max(v["pg"]["pss"] for v in resources if "pg" in v),
                     harness_peak_sampled_pss=max(v["test"]["pss"] for v in resources))
    fence = fields(next(t for t in text.splitlines() if t.startswith("seed_fence backend=pg ")))
    need(fence["ns"] > 0, "missing historical data checkpoint")
    r.metrics["seed_checkpoint_ns"] = fence["ns"]
    limits = {}
    observed = {}
    for backend in ("sqlite", "pg"):
        is_pg = backend == "pg"
        need(f"seed backend={backend} players=100000 attempts=1000000 PB=100000 maps=10" in text, "seed")
        need(f"silent backend={backend} epoch_delta=0 reloads=0 metadata_notes=2000 kicks=1000 "
             "unchanged_accounts=1000 remounts=1000" in text, "publication")
        data = [fields(line) for line in text.splitlines() if line.startswith(f"sample backend={backend} ")]
        need(len(data) == 9, "incomplete schedule")
        observed[backend] = data
        # The measured tick slice includes publication, notifications,
        # record receipt handling, enqueue and the normal plugin clock.
        gates = {"burst_ns": 10_000_000_000, "healthy_ns": 1_000_000_000,
                 "policy_ns": 2_000_000_000, "tick_ns": 1_000_000}
        if is_pg:
            gates.update(hold_ns=5_000_000, wait_ns=5_000_000)
        for i, row in enumerate(data):
            need(row["index"] == i and row["arm"] == "ABBAABBAX"[i] and row["refused"] == 0 and
                 row["stages"] == 5+(i == 8) and row["admitted"] == row["durable"] == (3500 if i == 8 else 3000),
                 "unverified submissions")
            need(not is_pg or (row["delay_count"] >= 4 and row["tx"] >= 750 and
                            0 < row["wait_ns"] <= row["hold_ns"]), "missing lock samples")
            for key, limit in gates.items():
                need(row[key] > 0, "empty " + key)
                r.require(row[key] < limit if key == "hold_ns" else row[key] <= limit,
                          f"{backend} {i} {key}")
        limits.update({f"{backend}_{k}": v for k, v in gates.items()})
        r.metrics[backend+"_durable"] = sum(d["durable"] for d in data)
        r.metrics[backend+"_max"] = {k: max(d[k] for d in data) for k in [*gates, "peak_tick_ns"]}
    conns = fields(next(t for t in text.splitlines() if t.startswith("sites backend=pg ")))
    need(conns["hubs"] == 2 and conns["worlds"] == 20, "site configuration")
    r.require(0 < conns["connections_one"] <= 4 and
              0 < conns["connections_two"]-conns["connections_one"] <= 4, "connection budget")
    down = fields(next(t for t in text.splitlines() if t.startswith("outage ")))
    need(down["pg_down_ns"] >= 60_000_000_000 and down["retried"] > 0 and down["ticks"] >= 5000 and
         down["admitted"] == down["durable"] == 3000 and not down["refusal"], "outage incomplete")
    r.require(down["policy_ns"] <= 2_000_000_000 and down["tick_ns"] <= 1_000_000 and
              down["recovery_ns"] <= 10_000_000_000, "recovery")
    r.metrics.update(connections=conns, outage=down, notices=0, policy_reloads=0)
    # Pair load direction, swapping primary and competing Hub with identical work.
    def sample(arm, pair):
        index = 2*pair + (arm == ("A" if pair%2 else "B"))
        return {f"{backend}_{k}": v for backend, rows in observed.items()
                for k, v in rows[index].items() if f"{backend}_{k}" in limits}
    r.pairs(4, sample, limits)
    r.measured("fsync", "commits", "readback", "policy", "lock_wait", "pg_connections")
    r.witness.update(completeness=True, perturbation=True)
