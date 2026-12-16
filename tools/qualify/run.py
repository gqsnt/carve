#!/usr/bin/env python3
"""Run committed qualification cases, or regenerate the local nine-row table."""
import argparse
import json
import sys
sys.dont_write_bytecode = True

import closures
import exact
import hygiene
import durability
import memory
import seek
import transfer
import visual
import loopback
import probes
from evidence import BASE, LEDGER, ROWS, Receipt, Invalid, clean, fetch, need, packed

RUNNERS = {
    "hygiene": (hygiene.check, ["client"], "LOCAL"),
    "exact": (exact.exact, closures.PROFILES, "LOCAL"),
    "storage": (exact.storage, ["sqlite", "postgres", "postgres-lab"], "LOCAL"),
    "capture": (exact.capture, ["sqlite"], "LOCAL"),
    "authority": (exact.authority, ["sqlite", "postgres"], "LOCAL"),
    "durability": (durability.measure, ["sqlite", "postgres"], "LOCAL"),
    "protocol": (exact.protocol, ["client", "sqlite"], "LOCAL"),
    "wire": (exact.wire, ["sqlite"], "LOCAL"),
    "seek": (seek.measure, ["sqlite"], "LOCAL FUNCTIONAL"),
    "cold": (visual.cold, ["client"], "RTX 2060 SUPER"),
    "transfer": (transfer.measure, ["client", "sqlite", "lab"], "LOCAL FUNCTIONAL"),
    "visual": (visual.exact, ["client"], "RTX 2060 SUPER"),
    "render": (visual.render, ["client"], "RTX 2060 SUPER"),
    "load": (loopback.measure, ["lab", "postgres"], "LOCAL FUNCTIONAL"),
    "oracle": (exact.oracle, ["lab"], "LOCAL"),
    "controls": (exact.controls, ["client", "sqlite", "lab"], "LOCAL"),
    "floors": (probes.floors, ["client", "sqlite", "lab"], "DIAGNOSTIC"),
    "plateau": (memory.measure, ["sqlite"], "LOCAL"),
    "churn": (memory.measure, ["postgres"], "LOCAL"),
}


def summary():
    head = clean()
    reports = {}
    for line in LEDGER.read_text().splitlines():
        row = json.loads(line)
        if row["sha"] == head:
            raw = fetch(row["raw_trace_sha256"])
            need(packed(raw["receipt"]) == packed({k: v for k, v in row.items() if k != "raw_trace_sha256"}),
                 "ledger mismatch")
            reports[row["id"]] = row
    from evidence import CASES
    out = [f"# Local evidence for `{head}`", "",
           "| Row | Domain | Receipts |", "|---|---|---|"]
    for i, label in ROWS.items():
        cells = []
        for key, (_, rows, _) in CASES.items():
            if i not in rows:
                continue
            if key not in reports:
                cells.append(f"{key} UNMEASURED")
                continue
            rc = reports[key]
            cells.append(f"[{key}](raw/{rc['raw_trace_sha256']}) {rc['absolute_verdict']}")
        if i in (1, 2):
            cells.append("VPS OWNER_DEFERRED")
        out.append(f"| {i} | {label} | {' · '.join(cells)} |")
    out += ["", "## Absolute gates and sealed deltas", "",
            "| Case | Mode | Absolute | Delta | Reason |", "|---|---|---|---|---|"]
    for rc in reports.values():
        out.append(f"| {rc['id']} | {rc['mode']} | {rc['absolute_verdict']} | "
                   f"{rc['delta_vs_sealed']} | {str(rc['reason']).splitlines()[:1] or ''} |")
    content = "\n".join(out) + "\n"
    (BASE / "summary.md").write_text(content)
    print(content)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", nargs="+", choices=[*RUNNERS, "summary"])
    opt = parser.parse_args()
    passed = True
    for name in opt.cases:
        if name == "summary":
            summary()
            continue
        action, profiles, mode = RUNNERS[name]
        passed &= Receipt(name, profiles, mode).run(action)
    return 0 if passed else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Invalid as exc:
        sys.exit(f"INVALID {exc}")
