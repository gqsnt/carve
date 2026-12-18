"""Simultaneous admitted seeks in front of an equally due 32-runner world."""
import ast
import os
import re
from evidence import need
from resources import network

RATES = {"66.666": 15_000_000, "100": 10_000_000, "128": 7_812_500}


def measure(r):
    binary = r.compile("server", "test", "runtime", "test-support")
    r.trace["parameters"].update(viewers=[50, 500], sibling=32, intervals_ns=RATES,
                                 minimum_ticks=1000, pairs=4)
    r.trace["before"] = network()
    r.begin()

    def arm(label, cycle):
        n = {"A": 50, "B": 500}[label]
        row = dict(viewers=n, sibling=32, seeks=0, pss=0)
        for rate, interval in RATES.items():
            env = dict(os.environ, CARVE_SEEK_VIEWERS=str(n), CARVE_SEEK_RATE=rate)
            output = r.execute([binary, "paced_concurrent_seek", "--ignored", "--nocapture",
                                "--test-threads=1"], env=env, timeout=70)
            r.trace["commands"][-1]["fixture"] = dict(rate=rate, viewers=n, cycle=cycle)
            control = re.search(r"seek control delay_ns=2000000 sibling_ns=(\d+)", output)
            need(control and int(control[1]) >= 2_000_000, "sibling perturbation")
            pss = re.search(r"seek resident_kib=(\d+)", output)
            need(pss and int(pss[1]) > 0, "missing PSS")
            row["pss"] = max(row["pss"], int(pss[1])*1024)
            lines = re.findall(r"seek viewers=(.+?) hist=(\[.*?\])", output)
            need(len(lines) == 2, "two scheduled worlds")
            for i, (fields, raw) in enumerate(lines):
                v = {k: int(x) for k, x in re.findall(r"(\w+)=(\d+)", "viewers="+fields)}
                ticks = v["ticks"]
                hist = ast.literal_eval(raw)
                need(v["interval"] == interval and v["world"] == i and v["viewers"] == n, "bad fixture")
                need(v["preparations"] == 1 and v["seeks"] == n*ticks, "cold work or seeks missing")
                need(ticks >= 1000 and sum(count for _, count in hist) == ticks, "incomplete histogram")
                rank = (ticks*999 + 999)//1000
                for upper, count in hist:
                    rank -= count
                    if rank <= 0:
                        need(upper == v["p999"], "quantile mismatch")
                        break
                key = rate + ("_sibling_ns" if i else "_viewers_ns")
                row[key] = v["p999"]
                row[key+"_max"] = v["max"]
                row[key+"_missed"] = max(v["misses"], v["late"])
                r.require(2*v["p999"] <= interval, key + " p99.9")
                r.require(row[key+"_missed"] * 100000 <= ticks, key + " missed deadline")
                r.require(v["streak"] <= (2 if n == 500 else 1), key + " streak")
                if i == 0:
                    row["seeks"] += v["seeks"]
            print("seek", cycle, label, rate, row[rate+"_viewers_ns"], row[rate+"_sibling_ns"], flush=True)
        return row

    rows = r.pairs(4, arm, {rate+k: t//2 for rate, t in RATES.items()
                            for k in ("_viewers_ns", "_sibling_ns")})
    samples = [v for pair in rows for v in pair.values()]
    r.metrics.update(seeks=sum(v["seeks"] for v in samples),
                     max_pss=max(v["pss"] for v in samples),
                     missed={rate: sum(v[rate+"_sibling_ns_missed"] for v in samples)
                             for rate in RATES})
    r.trace["after"] = network()
    r.measured("scheduled", "seeks", "smaps_rollup")
    r.witness.update(completeness=True, perturbation=True)
