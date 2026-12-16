#!/usr/bin/env python3
"""Capture actual game frames, including HUD and local server. Logs stay outside Git."""
import argparse
import csv
import os
from pathlib import Path
import re
import subprocess as sp
import sys

from fixture import surf_fixture

ROOT = Path(__file__).resolve().parents[2]
CLIENT = ROOT / "target/release/carve-client"
MODES = ("shaded", "textured")


def number(text, pattern):
    m = re.search(pattern, text)
    if not m:
        raise ValueError(f"Missing log field {pattern!r}")
    return int(m[1])


def capture(file, mode, size, output, extra):
    path = Path(f"{output}.png")
    args = [str(CLIENT), "--no-config", "--no-cfg", str(file), f"--{mode}", "--size", size,
            "--render", str(path), *extra]
    proc = sp.run(args, cwd=ROOT, stdout=sp.PIPE, stderr=sp.STDOUT,
                  text=True, errors="replace", timeout=120)
    log = proc.stdout
    Path(f"{output}.log").write_text(log)
    if proc.returncode:
        raise ValueError(f"exit {proc.returncode}  {log[-420:]}")
    if not path.is_file() or path.stat().st_size < 128:
        raise ValueError("Missing or short image")
    metrics = dict(
        draws=number(log, r" (\d+) draws \("),
        triangles=number(log, r" (\d+) triangles "),
        validation=number(log, r"validation errors (\d+)"),
        overflow=number(log, r" (\d+) I/O overflows"),
        ticks=number(log, r"\n(\d+) ticks "),
        props=number(log, r" (\d+) props \("),
        models_missing=number(log, r" props \((\d+) missing"),
        models_invalid=number(log, r" missing, (\d+) invalid"),
        material_errors=number(log, r"\berrors: (\d+)"),
        texture_bytes=number(log, r" retained: (\d+)"),
        geometry_bytes=number(log, r" (\d+) geometry bytes"),
        image_bytes=number(log, r" images (\d+) B"),
        pak_hits=number(log, r"pak_hits: (\d+)"),
        vpk_hits=number(log, r"vpk_hits: (\d+)"),
        png_bytes=path.stat().st_size,
    )
    if metrics["validation"] or metrics["overflow"]:
        raise ValueError(f"Runtime failure {metrics}")
    if mode == "shaded" and any(metrics[k] for k in ("pak_hits", "vpk_hits", "texture_bytes")):
        raise ValueError("Shaded view used archive data")
    return metrics


def corpus(maps):
    for path in sorted(maps.glob("*.bsp")):
        yield path, "start", ["--settle", "0.95", "--drive"]


def views(maps):
    cameras = {
        surf_fixture(maps): ["-11168 -10656 1104 10 180", "-11900 -10656 900 20 180",
                               "-10312 -9482 1850 27 227"],
        "surf_me": ["-12782.5 -3072 -704 10 0", "-11600 -3072 -1010 22 6",
                    "-13500 -3920 -85 34 31"],
        "bhop_lego2": ["3920 -9936 224 10 180", "3310 -9936 211 12 193",
                       "4260 -9470 718 28 213"],
        "bhop_octagon": ["0 -352 116 6 90", "0 -135 187 15 73", "0 -384 532 28 130"],
    }
    for name, poses in cameras.items():
        for i, pose in enumerate(poses, 1):
            yield maps / f"{name}.bsp", f"view{i}", ["--camera", pose]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("maps", type=Path)
    parser.add_argument("--suite", choices=("corpus", "views"), default="corpus")
    parser.add_argument("--size", help="default 640x360 for corpus, 1280x720 for views")
    parser.add_argument("--name", help="output directory name under artifacts/renders")
    parser.add_argument("--mode", choices=(*MODES, "both"), default="both")
    parser.add_argument("--filter", default=".*", help="full-match regex for map names")
    opts = parser.parse_args()
    opts.size = opts.size or ("640x360" if opts.suite == "corpus" else "1280x720")
    opts.name = opts.name or opts.suite
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", opts.name):
        parser.error("Use a simple capture directory name")
    out = ROOT / "artifacts/renders" / opts.name
    out.mkdir(exist_ok=True, parents=True)
    jobs = list((corpus if opts.suite == "corpus" else views)(opts.maps.resolve()))
    modes = MODES if opts.mode == "both" else (opts.mode,)
    print(f"{os.getenv('VK_ICD_FILENAMES', 'default ICD')} {opts.size}  {out}", flush=True)
    good = 0
    failed = []
    with (out / "frames.csv").open("w", newline="") as stream:
        writer = None
        for file, view, extra in jobs:
            name = file.stem
            if not re.fullmatch(opts.filter, name):
                continue
            for mode in modes:
                key = f"{name}-{view}-{mode}"
                try:
                    row = dict(map=name, view=view, mode=mode)
                    row.update(capture(file, mode, opts.size, out / key, extra))
                    if not writer:
                        writer = csv.DictWriter(stream, fieldnames=row)
                        writer.writeheader()
                    writer.writerow(row)
                    stream.flush()
                    good += 1
                    if good % 20 == 0:
                        print(f"{good} passed, {len(failed)} failed", flush=True)
                except (ValueError, OSError, sp.TimeoutExpired) as exc:
                    failed.append(key)
                    print(f"FAILED {key} {exc}", flush=True)
    print(f"{good}/{good + len(failed)} frames passed, failures {failed}")
    if failed or not good:
        sys.exit(1)


if __name__ == "__main__":
    main()
