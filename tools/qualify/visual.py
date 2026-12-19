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
    client = r.compile("client", features="qualification")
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


def controls(out, n):
    need("movement NVIDIA GeForce RTX 2060 SUPER Vulkan 1920x1080 surf_me" in out,
         "wrong render target")
    matches = re.findall(r"control changed=(\d+) restored=1 passes=2 injected_us=4000 observed_ns=(\d+)", out)
    need(len(matches) == n and all(int(w) > 20736 and int(t) >= 4_000_000 for w, t in matches),
         "view change, restoration or fence control")


def exact(r):
    from exact import test
    vis = r.compile("vis", "lib")
    bin_test = r.compile("client", "lib", features="qualification")
    client = r.compile("client", features="qualification")
    r.begin()
    local = test(r, bin_test, "private_pair_first_play_rejoin_and_changed_sources")
    need("LocalCache cooks=1 rejoin_bsp=0 repair=1 checked_sha=2 missing=1 mismatched=2 public=0"
         in local, "cache paths")
    net = test(r, bin_test, "visual_pair_with_no_bsp_checks_rights_before_activation")
    need("FastDL activation sim_decodes=1 visual_decodes=1" in net, "paired decodes")
    yaw = test(r, vis, "wrapped_yaw_reuses_the_visibility_plan")
    need("yaw crossings=4 rebuilds=0 large_turn=1" in yaw, "yaw continuity")
    test(r, bin_test, "frozen_pixels_reject_occlusion_black_and_partial_publication")
    help_dir = BASE / "help" / r.trace["sha"]
    help_out = r.execute([bin_test, "map_help_render", "--ignored", "--nocapture"],
                         env=dict(adapter(), CARVE_MAP_HELP_DIR=str(help_dir)))
    need("Map help renders=2 errors=0" in help_out, "interactive help")
    r.metrics["help"] = {name: sha(help_dir / (name+".png")) for name in ("missing", "mismatch")}
    with tempfile.TemporaryDirectory(dir=SCRATCH) as path:
        args, _ = cold_setup(r, client, Path(path))
        observed = startup(r, args)
        r.metrics.update(visible=observed["visible"], matched=observed["matched"],
                         decodes=2, recooks_on_hit=0, wraps=4, rebuilds=0)
    out = r.execute([bin_test, "steady_render_exact", "--ignored", "--nocapture"], env=adapter())
    controls(out, 2)
    rows = []
    for line in re.findall("steady ghosts=.*", out):
        v = {k: int(x) for k, x in re.findall(r"(\w+)=(\d+)", line)}
        need(v["frames"] == v["passes"] == v["calls"] == 60 and v["errors"] == 0,
             "instanced ghost draw or timestamp missing")
        need(v["allocations"] == 0 and v["all"] == v["wgpu"] and v["writes"] >= 180 and v["bytes"] > 0,
             "steady render allocations or missing uploads")
        rows.append(v)
    need([v["ghosts"] for v in rows] == [1, 31] and rows[1]["bytes"] > rows[0]["bytes"], "ghost work")
    r.metrics.update(steady=rows, draws_per_frame=1)
    r.measured("TIMESTAMP_QUERY", "pixels", "decodes", "draws", "allocations")
    r.witness.update(completeness=True, perturbation=True)


def movement(out, rate):
    import json
    from evidence import quantile
    controls(out, 1)
    v = {k: float(x) for k, x in re.findall(r"(\w+)=([\d.]+)", fields(out, r"(motion rate=.*)", str)[0])}
    frames = rate * 3
    need(v["frames"] == v["calls"] == frames and v["rate"] == rate and v["steps"] == 200 and
         v["instances"] == 31 and v["world"] > 0 and v["total"] == v["world"] + 2 and
         v["moved"] > 10 and v["validation"] == 0, "incomplete movement, grid or HUD work")
    need(v["opens"] == 1 and v["samples"] > 2*48000*2 and v["sounding"] > 0, "audio callback")
    series = {}
    for key in ("fence", "pass", "wake"):
        data = json.loads(fields(out, key+r"_ns=(\[.*?\])", str)[0])
        need(len(data) == frames and min(data) >= (0 if key == "wake" else 1), key + " measurements")
        series[key] = data
    limit = {360: 2_778_000, 540: 1_852_000}[rate]
    missed = streak = longest = 0
    for t in series["fence"]:
        late = t > limit
        missed += int(late)
        streak = streak+1 if late else 0
        longest = max(longest, streak)
    row = dict(rate=rate, frames=frames, instances=31, samples=v["samples"],
               misses=missed, streak=longest, worst_ns=max(series["fence"]))
    for key, data in series.items():
        for label, p in (("p50", .50), ("p99", .99), ("p999", .999)):
            row[f"{key}_{label}_ns"] = quantile(data, p)
    row["compliant"] = (row["fence_p999_ns"] <= limit and missed*1000 <= frames and longest <= 2)
    return row


def render(r):
    bin_test = r.compile("client", "lib", features="qualification")
    r.trace["parameters"].update(map="surf_me", hz="66 2/3", size="1920x1080", ghosts=31,
                                 seconds=3, audio="48 kHz stereo null output", A=360, B=540)
    r.trace["before"] = network()
    r.begin()

    def arm(label, cycle):
        rate = 360 if label == "A" else 540
        env = dict(adapter(), CARVE_PACING=str(rate))
        out = r.execute([bin_test, "same_frame_movement", "--ignored", "--nocapture"], env=env)
        row = movement(out, rate)
        if rate == 360:
            r.require(row["compliant"], "360 Hz deadline, misses or streak")
        print("render", cycle, label, row, flush=True)
        return row

    key = "fence_p999_ns"
    pairs = r.pairs(6, arm, {key: None})
    for label, limit in (("A", 2_778_000), ("B", 1_852_000)):
        rows = [p[label] for p in pairs]
        headroom = limit - r.metrics[key]["median_"+label.lower()] - r.reserve[key]
        ok = headroom >= 0 and all(v["compliant"] for v in rows)
        rate = rows[0]["rate"]
        if rate == 360:
            r.require(headroom >= 0, "360 Hz reserve")
        r.metrics[str(rate)] = dict(headroom_ns=headroom, max_p999_ns=max(v[key] for v in rows),
                                    frames=sum(v["frames"] for v in rows),
                                    misses=sum(v["misses"] for v in rows),
                                    streak=max(v["streak"] for v in rows),
                                    verdict="PASS" if ok else ("FAIL" if rate == 360 else "MEASURED_MISS"))
    r.trace["after"] = network()
    r.measured("TIMESTAMP_QUERY", "submission", "draws", "pixels", "audio", "validation")
    r.witness.update(completeness=True, perturbation=True)
