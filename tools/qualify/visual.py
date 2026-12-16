"""Client qualification. Only a physical adapter can produce an RTX receipt."""
from pathlib import Path
import os
import re
import shutil
import tempfile

from evidence import BASE, SCRATCH, digest, need, packed, sha
from resources import network


def adapter():
    env = dict(os.environ, VK_ICD_FILENAMES=os.environ.get(
        "NVIDIA", "/usr/share/vulkan/icd.d/nvidia_icd.json"))
    env.pop("CARVE_TRACE_STREAM", None)
    return env


def fields(output, pattern, convert=int):
    matches = re.findall(pattern, output)
    need(len(matches) == 1, "missing or ambiguous " + pattern)
    row = matches[0]
    return [convert(v) for v in (row if isinstance(row, tuple) else (row,))]


def cold_setup(r, client, root):
    name = "surf_4am"
    raw = Path(os.environ["MAPS"]) / (name + ".bsp")
    pair = Path(os.environ["CARVE_FLOOR_MAPS"])
    files = []
    for src in [raw, pair / (name+".cvmap-sim"), pair / (name+".cvmap-vis")]:
        dest = root / src.name
        shutil.copyfile(src, dest)
        with dest.open("rb") as f:
            os.fsync(f.fileno())
        need(sha(dest) == sha(src), "fixture copy")
        files.append(dest)
    hashes = {f.name: sha(f) for f in files}
    args = [client, "--no-config", "--no-cfg", "--game", os.environ["CSS"],
            "--db", root / "practice.sqlite", "--sim", files[1], "--vis", files[2],
            files[0], "--size", "1920x1080", "--benchmark", "360"]
    # Reuse the pre-optimization freeze across commits. Only a new fixture
    # gets a new reference. Never regenerate in response to a mismatch.
    frame = BASE / "visible" / (digest(packed(hashes)) + ".txr")
    frame.parent.mkdir(exist_ok=True)
    if not frame.exists():
        out = r.execute(args + ["--freeze-reference", frame], env=adapter())
        check_scene(out)
        need(fields(out, r"froze (\d+) texture pixels")[0] > 0, "empty freeze")
        r.trace["freeze_sha"] = r.trace["sha"]
    r.trace["files"][str(frame)] = sha(frame)
    r.trace["parameters"].update(map=name, hz="66 2/3", size="1920x1080",
                                 inputs=hashes, reference=sha(frame), frames=360)
    return args + ["--reference", frame], files


def check_scene(out):
    need("RTX 2060 SUPER Vulkan" in out and "1920x1080" in out, "wrong GPU or size")
    need("Reads { sim: 1, vis: 1, bsp: 0, cooks: 0 }" in out, "not a cooked pair")
    need("dt 15ms" in out and "surface errors 0" in out, "bad rate or texture")
    need(fields(out, r"validation errors (\d+)") == [0], "validation")
    need(fields(out, r"same-frame TIMESTAMP_QUERY  passes=360 p50_ns=(\d+)")[0] > 0,
         "same-frame timestamps")
    wrong, restored, visible = fields(out, r"material control id=\d+ matched=(\d+) "
                                    r"restored=(\d+) visible=(\d+) wrong_texture=REJECT")
    need(restored == visible and 100*wrong < 95*visible, "wrong material accepted")
    return visible


def startup(r, args):
    out = r.execute(args, env=adapter())
    visible = check_scene(out)
    textured, index, match, total, gpu, passes = fields(
        out, r"first textured frame ([\d.]+) ms  frame=(\d+) matched=(\d+) visible=(\d+) "
             r"gpu_ns=(\d+) TIMESTAMP_QUERY passes=(\d+)", float)
    controllable, = fields(out, r"first controllable frame ([\d.]+) ms", float)
    complete, frames, worst, layers = fields(
        out, r"first complete frame ([\d.]+) ms  streaming frames (\d+)  worst ([\d.]+) ms  "
             r"resident layers (\d+)", float)
    peak, = fields(out, r"exit VmHWM:\s+(\d+) kB")
    need(0 < controllable <= textured <= complete and 1 <= index <= passes == frames+1
         and gpu > 0 and layers > 1 and peak > 0, "startup boundary")
    need(visible == total and total >= match and match*100 >= 95*visible, "visible coverage")
    return dict(textured_ms=textured, peak_mib=peak/1024, playable_ms=controllable,
                worst_stream_ms=worst, complete_ms=complete, frame=index,
                gpu_ns=gpu, passes=passes, visible=visible, matched=match, layers=layers)


def cold(r):
    client = r.compile("client")
    r.trace["before"] = network()
    r.begin()
    with tempfile.TemporaryDirectory(dir=SCRATCH) as path:
        args, files = cold_setup(r, client, Path(path))
        r.trace["parameters"].update(A="fresh process, input pre-read",
                                     B="fresh process, private inputs DONTNEED, game archives unchanged")

        def arm(label, cycle):
            for f in files:
                if label == "A":
                    need(sha(f) == r.trace["parameters"]["inputs"][f.name], "warm input")
                else:
                    with f.open("rb") as stream:
                        os.posix_fadvise(stream.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
            row = startup(r, args)
            r.require(row["textured_ms"] < 500, "textured frame")
            r.require(row["peak_mib"] < 256, "peak RSS")
            print("startup", cycle, label, row, flush=True)
            return row

        pairs = r.pairs(4, arm, {"textured_ms": 500, "peak_mib": 256})
        for key, stretch in (("textured_ms", 250), ("peak_mib", 200)):
            maximum = max(obs[key] for pair in pairs for obs in pair.values())
            r.metrics[key].update(maximum=maximum, stretch_limit=stretch,
                                  stretch=("PASS" if maximum < stretch and
                                           r.metrics[key]["median_b"] + r.reserve[key] < stretch
                                           else "MEASURED_MISS"))
    r.trace["after"] = network()
    r.measured("TIMESTAMP_QUERY", "submission", "pixels", "VmHWM", "validation")
    r.witness.update(completeness=True, perturbation=True)
