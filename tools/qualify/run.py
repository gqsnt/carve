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
from evidence import CASES, LEDGER, ROWS, Receipt, Invalid, clean, fetch, need, packed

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


def measurements(reports):
    """Report the paired arms, reserves and plateaus from the ledger itself."""
    out = ["", "## T1 absolute measurements", "",
           "Units follow the metric names. The reserve is twice the measured noise. "
           "Interleaved arms exercise different conditions on this revision. "
           "Only the sealed delta column compares revisions. Loopback measures local function only.",
           "", "| Case | Metric | Median A | Median B | Reserve | Headroom | Stretch |",
           "|---|---|---:|---:|---:|---:|---|"]
    for name, row in reports.items():
        if row["tier"] != "T1" or row["absolute_verdict"] == "INVALID":
            continue
        for key, v in row["metrics"].items():
            if isinstance(v, dict) and "median_a" in v:
                values = " | ".join("—" if v[k] is None else f"{v[k]:,.3f}"
                                    for k in ("median_a", "median_b", "reserve", "headroom"))
                out.append(f"| {name} | `{key}` | {values} | {v.get('stretch', '—')} |")
    for name in ("render", "transfer", "load", "durability"):
        row = reports.get(name)
        if not row or row["absolute_verdict"] == "INVALID":
            continue
        v = row["metrics"]
        if name == "render":
            out += ["", "| Hz | Frames | Worst p99.9 ms | Misses | Streak | Headroom ms | Verdict |",
                    "|---:|---:|---:|---:|---:|---:|---|"]
            for rate in ("360", "540"):
                s = v[rate]
                out.append(f"| {rate} | {s['frames']:,} | {s['max_p999_ns']/1e6:.6f} | "
                           f"{s['misses']} | {s['streak']} | {s['headroom_ns']/1e6:.6f} | {s['verdict']} |")
        elif name == "transfer":
            out += ["", f"Destination presentations {v['presentations']:,}/{v['sessions']:,}. "
                    f"Worst p99 {v['worst_p99_us']/1000:.3f} ms."]
        elif name == "load":
            out += ["", f"Local UDP inputs {v['inputs']:,}, drops {v['drops']:,}, "
                    f"durable finishes {v['durable']:,}. Late slots by arm {v['late_slots']}."]
        else:
            d = v["outage"]
            out += ["", f"Submitted runs verified after reopen · SQLite {v['sqlite_durable']:,}, "
                    f"PostgreSQL {v['pg_durable']:,}. Worst PostgreSQL lock upper p99 "
                    f"{v['pg_max']['hold_ns']/1e6:.6f} ms. Outage {d['pg_down_ns']/1e9:.3f} s, "
                    f"{d['durable']:,}/{d['admitted']:,} durable, recovery {d['recovery_ns']/1e9:.3f} s."]
            if "pg_peak_sampled_pss" in v:
                out += ["", f"Peak sampled PSS · PostgreSQL processes {v['pg_peak_sampled_pss']:,} B, "
                        f"two-Hub harness {v['harness_peak_sampled_pss']:,} B. These are separate maxima."]
    out += ["", "## T2 post-warmup samples", "",
            "| Cell | Simulated hours | Resource | Low B | Peak B | Final B | Slope B/h | 2× noise B/h |",
            "|---|---:|---|---:|---:|---:|---:|---:|"]
    for name in ("plateau", "churn"):
        row = reports.get(name)
        if not row or row["absolute_verdict"] == "INVALID":
            continue
        v = row["metrics"]
        for key in ("pss", "before_drain", "allocator", "vram"):
            if key not in v:  # Older receipts sampled only before draining.
                continue
            s = v[key]
            out.append(f"| {name} | {v['hours']:.4f} | {key} | {s['low']:,} | {s['peak']:,} | "
                       f"{s['final']:,} | {s['bytes_per_hour']:+,.1f} | {2*s['noise']:,.1f} |")
    return out


def summary():
    head = clean()
    reports = {}
    attempts = []
    for line in LEDGER.read_text().splitlines():
        row = json.loads(line)
        if row["sha"] == head:
            raw = fetch(row["raw_trace_sha256"])
            need(packed(raw["receipt"]) == packed({k: v for k, v in row.items() if k != "raw_trace_sha256"}),
                 "ledger mismatch")
            reports[row["id"]] = row
            attempts.append(row)
    out = [f"# Local evidence for `{head}`", "",
           "The first table uses the last receipt per case. Every attempt at this revision appears below.", "",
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
    for rc in attempts:
        reason = str(rc["reason"]).partition("\n")[0].replace("|", "∣")
        out.append(f"| [{rc['id']}](raw/{rc['raw_trace_sha256']}) | {rc['mode']} | "
                   f"{rc['absolute_verdict']} | {rc['delta_vs_sealed']} | {reason} |")
    out.extend(measurements(reports))
    content = "\n".join(out) + "\n"
    (LEDGER.parent / "summary.md").write_text(content)
    print(content)
    return all(reports.get(k, {}).get("absolute_verdict") == "PASS" for k in CASES)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", nargs="+", choices=[*RUNNERS, "summary"])
    opt = parser.parse_args()
    passed = True
    for name in opt.cases:
        if name == "summary":
            passed &= summary()
            continue
        action, profiles, mode = RUNNERS[name]
        passed &= Receipt(name, profiles, mode).run(action)
    return 0 if passed else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Invalid as exc:
        sys.exit(f"INVALID {exc}")
