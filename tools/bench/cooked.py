#!/usr/bin/env python3
"""B01. Cold refers to dropping this data file alone from the OS page cache."""
import argparse
import csv
import os
from pathlib import Path
import statistics
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("cooked", type=Path)
parser.add_argument("out", type=Path)
parser.add_argument("--samples", type=int, default=11)
args = parser.parse_args()
args.out.mkdir(exist_ok=True, parents=True)
command = ["target/release/examples/measure", str(args.cooked), str(args.out/"load.sqlite"), "0", "0", "raw", "sim"]
with (args.out/"startup.csv").open("w") as log, args.cooked.open("rb") as f:
    os.fsync(f.fileno())
    subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
    writer = None
    for cache in ("cold", "warm"):
        times, ready = [], []
        for _ in range(args.samples):
            if cache == "cold":
                os.posix_fadvise(f.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
            row, = csv.DictReader(subprocess.check_output(command, text=True).splitlines())
            assert int(row["bsp_bytes"]) == args.cooked.stat().st_size
            row["cache"] = cache
            if writer is None:
                writer = csv.DictWriter(log, fieldnames=row.keys())
                writer.writeheader()
            writer.writerow(row)
            times.append(int(row["map_us"]))
            ready.append(int(row["ready_us"]))
        print(args.cooked.name, cache, "n", len(times), "map_us", statistics.median(times),
              "ready_us", statistics.median(ready), "range_map_us", min(times), max(times))
