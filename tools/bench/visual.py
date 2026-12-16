#!/usr/bin/env python3
"""Compare raw and cooked frames on a user-supplied pair of maps."""
import argparse
import hashlib
from pathlib import Path
import re
import subprocess as sp
import tempfile

from fixture import surf_fixture

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release"


def run(log, tool, *args):
    with log.open("w") as stream:
        status = sp.call([BIN / tool, *args], stdout=stream, stderr=sp.STDOUT)
    result = log.read_text()
    if status:
        raise RuntimeError(f"{log}\n{result[-1000:]}")
    return result


def compare(game, maps, props, size, out):
    cases = [(surf_fixture(maps), "-11168 -10656 1104 10 180"),
             ("bhop_lego2", "3310 -9936 211 12 193")]
    for name, camera in cases:
        bsp = maps / f"{name}.bsp"
        hulls = props / f"{name}.cvp"
        if name == cases[0][0] and not hulls.exists():
            raise ValueError(f"{hulls} required for the proxy check")
        supplement = ["--props", hulls] if hulls.is_file() else []
        sim = out / f"{name}.cvmap-sim"
        run(sim.with_suffix(".log"), "carve-lab", "cook-sim", bsp, sim, *supplement)
        for variant, media in (("textured", ["--game", game]), ("free", ["--no-game"])):
            key = f"{name}-{variant}"
            vis = out / f"{key}.cvmap-vis"
            cooked = run(vis.with_suffix(".log"), "carve-lab", "cook-vis", bsp, vis,
                         *supplement, *media, "--check-repeat")
            if "roundtrip=exact repeat=true" not in cooked:
                raise ValueError(cooked)
            hashes = {}
            for mode in ("raw", "cooked"):
                png = out / f"{key}-{mode}.png"
                source = [bsp, *supplement] if mode == "raw" else ["--sim", sim, "--vis", vis]
                if mode == "cooked" and variant == "textured":
                    source.append(bsp)  # mount the embedded texture archive
                report = run(png.with_suffix(".log"), "carve-client", *source, *media,
                             "--no-config", "--no-cfg", "--db", png.with_suffix(".sqlite"),
                             "--render", png, "--size", size, "--camera", camera)
                if "validation errors 0" not in report or "surface errors 0" not in report:
                    raise ValueError(report)
                if variant == "free" and "resident layers 0" not in report:
                    raise ValueError(report)
                if variant == "free" and supplement and not re.search(r"\b[1-9]\d* proxies", report):
                    raise ValueError(report)
                hashes[mode] = hashlib.sha256(png.read_bytes()).hexdigest()
            print(key, hashes, flush=True)
            if hashes["raw"] != hashes["cooked"]:
                raise ValueError(f"PNG mismatch {key}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("game", type=Path)
    parser.add_argument("maps", type=Path)
    parser.add_argument("--props", type=Path, default=ROOT / "props")
    parser.add_argument("--size", default="1280x720")
    args = parser.parse_args()
    base = ROOT / "artifacts/renders"
    base.mkdir(exist_ok=True, parents=True)
    target = Path(tempfile.mkdtemp(dir=base, prefix="paired-"))
    print(target, flush=True)
    compare(args.game, args.maps, args.props, args.size, target)
