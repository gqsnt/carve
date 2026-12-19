"""Post-commit qualification. Raw content is stored outside the measured tree."""
from datetime import datetime, timezone
from pathlib import Path
import hashlib
import json
import math
import os
import platform
import re
import statistics
import subprocess as sp
import sys
import shutil
import time
import traceback

import closures

ROOT = closures.ROOT
BASE = ROOT / "artifacts/wave1_5"
LEDGER = Path(os.environ.get("CARVE_RECEIPTS_OUT", BASE / "receipts.jsonl")).resolve()
SCRATCH = ROOT / "scratch"
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
ROWS = {
    1: "Scheduled world deadlines and fairness",
    2: "Whole process CPU and egress",
    3: "Resource plateau and churn",
    4: "Durability, visibility and moderation",
    5: "1080p input to GPU fence",
    6: "Qualifying first frame and preloaded transfer",
    7: "Determinism, trajectory and audio",
    8: "Hot path allocations and release firewalls",
    9: "Diagnostics only",
}
# Tiers and mandatory sensor sets are selected by the runner, never by the workload.
CASES = {
    "exact": ("T0", [7, 8], ["tests", "FP", "closures", "allocations", "goldens"]),
    "oracle": ("T0", [7], ["cpp", "demo", "trajectory"]),
    "controls": ("T0", [7, 8], ["negative_controls"]),
    "floors": ("T0", [9], ["smaps_rollup", "TIMESTAMP_QUERY", "getsockopt", "readback", "inflate"]),
    "storage": ("T0", [4], ["sqlite", "postgres", "reopen", "evidence"]),
    "capture": ("T0", [3, 7, 8], ["streams", "allocations", "live", "proof"]),
    "authority": ("T0", [1, 4], ["retry", "ACK", "transitions", "publication", "zones", "pressure"]),
    "protocol": ("T0", [1, 2, 6], ["packets", "recovery", "device"]),
    "wire": ("T0", [1, 2, 8], ["getsockopt", "scheduled", "packets", "recovery"]),
    "visual": ("T0", [6, 8], ["TIMESTAMP_QUERY", "pixels", "decodes", "draws", "allocations"]),
    "hygiene": ("T0", [8], ["tracking", "defaults"]),
    "load": ("T1", [1, 2], ["getsockopt", "scheduled", "lag", "snmp", "packets", "readback", "smaps_rollup"]),
    "durability": ("T1", [4], ["fsync", "commits", "readback", "policy", "lock_wait", "pg_connections"]),
    "seek": ("T1", [1, 3], ["scheduled", "seeks", "smaps_rollup"]),
    "render": ("T1", [5, 8], ["TIMESTAMP_QUERY", "submission", "draws", "pixels", "audio", "validation"]),
    "cold": ("T1", [6], ["TIMESTAMP_QUERY", "submission", "pixels", "VmHWM", "validation"]),
    "transfer": ("T1", [6], ["present", "ready", "commit", "rtt", "players", "devices"]),
    "plateau": ("T2", [3], ["smaps_rollup", "allocator", "fd", "threads", "pg_connections", "vram", "cycles"]),
    "churn": ("T2", [3], ["smaps_rollup", "allocator", "fd", "threads", "pg_connections", "vram", "cycles"]),
}
class Invalid(Exception):
    """The evidence cannot be used."""


def need(test, why):
    if not test:
        raise Invalid(why)


def packed(data):
    return json.dumps(data, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def sha(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def now():
    return datetime.now(timezone.utc).isoformat()


def command(*args):
    return sp.check_output(args, cwd=ROOT, text=True, stderr=sp.STDOUT).strip()


def clean():
    status = command("git", "status", "--porcelain", "--untracked-files=all")
    need(not status, "dirty checkout " + status[:400])
    return command("git", "rev-parse", "HEAD")


def raw_path(key):
    need(re.fullmatch("[a-f0-9]{64}", key), "invalid trace key")
    return LEDGER.parent / "raw" / key


def fetch(key):
    data = raw_path(key).read_bytes()
    need(digest(data) == key, "trace hash mismatch")
    return json.loads(data)


def oracle_guard(sealed, observed, changed):
    for path in changed:
        need(not any(part in (".github", "carve-oracles") for part in Path(path).parts)
             and path not in sealed["tracked"], "protected path touched")
    for group in ("tracked", "local"):
        need(len(observed[group]) >= len(sealed[group]), "fewer oracle fixtures")
        for key, value in sealed[group].items():
            need(observed[group].get(key) == value, f"fixture changed {key}")


def seal():
    with LEDGER.open() as ledger:
        baseline = json.loads(next(ledger))
    need(baseline["id"] == "sealed-v04" and not baseline["dirty"], "unsealed baseline")
    source = fetch(baseline["raw_trace_sha256"])
    fixtures = source["fixtures"]
    need(digest(packed(fixtures)) == baseline["oracle_root_sha256"] and
         source["sha"] == baseline["sha"], "oracle seal mismatch")
    need(sum(k.endswith(".cin.hex") for k in fixtures["tracked"]) >= 3 and
         sum(k.endswith(".dem") for k in fixtures["local"]) >= 3, "missing fixtures")
    dirs = (ROOT / "tools/oracle", ROOT / "crates/carve-server/tests/golden")
    files = command("git", "ls-files", *dirs).splitlines()
    demos = ROOT / "scratch/ref_demos"
    maps = Path(os.environ["MAPS"])
    observed = {"tracked": {p: sha(ROOT / p) for p in files}, "local": {}}
    for path in demos.glob("*.dem"):
        observed["local"][str(path.relative_to(ROOT))] = sha(path)
    for k in fixtures["local"]:
        if Path(k).name == k and k.endswith(".bsp"):
            observed["local"][k] = sha(maps / k)
    changed = command("git", "log", "--name-only", "--format=", baseline["sha"] + "..HEAD").splitlines()
    oracle_guard(fixtures, observed, changed)
    return baseline


def cpu():
    data = Path("/proc/stat").read_text().splitlines()[0].split()
    need(data[0] == "cpu" and len(data) >= 9, "no steal sensor")
    ticks = list(map(int, data[1:9]))  # guest ticks are included in user/nice
    return {"ticks": sum(ticks), "steal": ticks[7], "softirq": ticks[6]}


def steal(before, after):
    total = after["ticks"] - before["ticks"]
    need(total > 0, "empty steal interval")
    return 100 * (after["steal"] - before["steal"]) / total


def hardware():
    gpu = command("nvidia-smi", "--query-gpu=name,driver_version", "--format=csv,noheader")
    return dict(cpu=re.search(r"model name\s+: (.+)", Path("/proc/cpuinfo").read_text())[1],
                host=" ".join(platform.uname()[i] for i in [0, 2, 4]),
                mem=Path("/proc/meminfo").read_text().splitlines()[0], gpu=gpu)


def valid(case, sensors, witnesses, stolen, mode):
    need(math.isfinite(stolen) and 0 <= stolen <= 2, "excessive or invalid steal")
    for k in ["release_profile", *CASES[case][2]]:
        need(sensors.get(k) is True, "missing mandatory sensor " + k)
    for key in ("completeness", "perturbation"):
        need(witnesses.get(key) is True, key + " witness failed")
    if case in ("cold", "render"):
        need(mode == "RTX 2060 SUPER", "incorrect GPU")
    if case in ("transfer", "load", "seek"):
        need(mode == "LOCAL FUNCTIONAL", "loopback cannot certify capacity")
    need("VPS" not in mode, "external qualification deferred")


def quantile(values, q):
    need(values and 0 < q <= 1, "empty observations")
    return sorted(values)[math.ceil(len(values) * q) - 1]


def paired(rows, key, threshold=None):
    """Lower is better. Use matched deltas and a conservative scaled MAD."""
    need(4 <= len(rows) <= 15, "invalid pair count")
    for i, row in enumerate(rows):
        need(list(row) == list("BA" if i % 2 else "AB"), "missing interleave")
    a, b = ([r[arm][key] for r in rows] for arm in "AB")
    need(all(math.isfinite(t) and t >= 0 for t in a + b), "invalid duration")
    med = statistics.median
    diff = [y - x for x, y in zip(a, b)]
    noise = max(1.4826 * med([abs(v - med(x)) for v in x]) for x in [a, b, diff])
    bound = 2 * noise
    delta = med(diff)
    result = "REGRESSED" if delta > bound else "IMPROVED" if delta < -bound else "NO_CHANGE"
    return dict(median_a=med(a), median_b=med(b), delta=delta, noise=noise, reserve=bound,
                comparison=result, headroom=None if threshold is None else threshold - med(b) - bound)


def reconciliation(sent, delivered, drops, eligible, stored, lag_us, paced):
    need(paced and 0 <= lag_us <= 1000, "unpaced or late generation")
    need(sent > 0 and drops >= 0 and delivered > 0 and sent == delivered + drops, "packet mismatch")
    need(eligible > 0 and eligible == stored, "finish mismatch")


class Receipt:
    def __init__(self, case, profiles, mode="LOCAL", **parameters):
        self.case = case
        self.tier, self.rows, _ = CASES[case]
        self.mode = mode
        self.profiles = tuple(profiles)
        self.trace = dict(parameters=parameters, started=now(), commands=[], files={})
        self.sensors = {}
        self.witness = dict(completeness=False, perturbation=False)
        self.metrics = {}
        self.noise = {}
        self.reserve = {}
        self.delta = "INVALID"  # legacy boundaries are not comparable
        self.failures = []
        self.reference = None
        self.compiled = {}
        self.start = None

    def execute(self, args, *, env=None, ok=(0,), timeout=300, stdin=None):
        args = list(map(str, args))
        proc = sp.run(args, cwd=ROOT, capture_output=True, input=stdin, env=env, timeout=timeout)
        out = proc.stdout.decode(errors="replace")
        err = proc.stderr.decode(errors="replace")
        self.trace["commands"].append(dict(args=args, code=proc.returncode, stdout=out, stderr=err))
        need(proc.returncode in ok, f"{args[:6]} returned {proc.returncode}\n{out[-900:]}\n{err[-900:]}")
        if self.case in ("visual", "render", "cold", "transfer"):
            # The Vulkan layer can report errors that wgpu filters (wgpu#7696).
            for log in (out, err):
                need("Validation Error:" not in log, "Vulkan validation error in raw trace")
        return out

    def compile(self, package, kind="bin", name=None, features=None, default=True):
        key = (package, kind, name, features, default)
        if key in self.compiled:
            return self.compiled[key]
        # Cargo's binary unit tests and the application share a target
        # name and kind. Keep their executables distinct in the cache.
        testing = kind in ("lib", "test", "bin-test")
        if kind == "bin-test":
            kind = "bin"
        args = ["cargo", "test" if testing else "build", "--release", "--locked",
                "--message-format=json", "-p", "carve-" + package, "--" + kind]
        if kind != "lib":
            args.append(name or "carve-" + package)
        if testing:
            args.append("--no-run")
        if features:
            args.extend(["--features", features])
        if not default:
            args.append("--no-default-features")
        lines = self.execute(args, timeout=1200)
        objects = [json.loads(v) for v in lines.splitlines()]
        candidates = [v for v in objects if v.get("executable") and kind in v["target"]["kind"]]
        need(len(candidates) == 1, f"ambiguous artifact {key}")
        obj = candidates[0]
        self.trace["commands"][-1]["stdout"] = packed(obj).decode()
        profile = obj["profile"]
        path = Path(obj["executable"]).resolve()
        need(profile["test"] == testing, "unexpected test harness")
        need(path.is_relative_to(TARGET / "release") and profile["opt_level"] == "3" and
             not profile["debug_assertions"], "release artifact required")
        if kind == "example":
            # Distinct feature builds of the same example share a cargo alias.
            copy = SCRATCH / "qualified" / sha(path) / path.name
            copy.parent.mkdir(parents=True, exist_ok=True)
            if not copy.exists():
                shutil.copy2(path, copy)
            need(sha(copy) == sha(path), "example snapshot")
            path = copy
        self.trace["files"][str(path)] = sha(path)
        self.sensors["release_profile"] = True
        self.compiled[key] = path
        return path

    def begin(self):
        need(self.start is None, "duplicate start")
        self.trace["cpu_before"] = cpu()
        self.start = time.monotonic()

    def require(self, condition, name):
        if not condition:
            self.failures.append(name)

    def measured(self, *keys):
        self.sensors.update(dict.fromkeys(keys, True))

    def pairs(self, count, measure, limits):
        pairs = []
        self.trace["pairs"] = pairs
        for i in range(count):
            row = {}
            pairs.append(row)
            for arm in ("BA" if i % 2 else "AB"):
                row[arm] = measure(arm, i)
        for key, threshold in limits.items():
            summary = paired(pairs, key, threshold)
            self.metrics[key] = summary
            self.noise[key], self.reserve[key] = summary["noise"], summary["reserve"]
            if threshold is not None:
                self.require(summary["headroom"] >= 0, key + " reserve")
        # A matched internal repeat estimates noise even when the sealed
        # legacy process had no usable sensor. Never invent a baseline delta.
        return pairs

    def run(self, action):
        need(Path.cwd().resolve() == ROOT, "run from repository root")
        head = clean()
        need(LEDGER.is_relative_to(BASE), "ledger must be in ignored qualification artifacts")
        baseline = seal()
        triple = closures.host()
        self.trace.update(sha=head, target=triple, toolchain=command("rustc", "-vV") + "\n" +
                          command("cargo", "-V"), hw_profile=hardware(), mode=self.mode,
                          rustflags=os.getenv("RUSTFLAGS", ""), oracle=baseline["raw_trace_sha256"])
        self.trace["closures"] = closures.snapshot(self.profiles, triple)
        verdict, error, stolen = "INVALID", None, None
        try:
            action(self)
            need(self.start is not None, "missing timing boundary")
            self.trace["duration"] = time.monotonic() - self.start
            self.trace["cpu_after"] = cpu()
            stolen = steal(self.trace["cpu_before"], self.trace["cpu_after"])
            if self.tier != "T2":
                need(self.trace["duration"] < {"T0": 60, "T1": 1800}[self.tier], "tier expired")
            valid(self.case, self.sensors, self.witness, stolen, self.mode)
            need(self.tier != "T1" or self.noise, "unpaired T1")
            need(self.metrics, "no metrics")
            verdict = "FAIL" if self.failures else "PASS"
        except Exception as exc:
            self.trace["exception"] = traceback.format_exc()
            error = str(exc)
        need(head == clean(), "checkout changed during measurement")
        need(seal() == baseline, "oracle seal changed")
        for path, checksum in self.trace["files"].items():
            need(sha(path) == checksum, "measured artifact changed")
        workload = dict(case=self.case, mode=self.mode, parameters=self.trace["parameters"],
                        profiles=self.profiles)
        record = dict(sha=head, dirty=False, toolchain=self.trace["toolchain"], target=triple,
                      features=self.profiles, closure_sha256=digest(packed(self.trace["closures"])),
                      hw_profile=self.trace["hw_profile"], steal_pct=stolen, tier=self.tier,
                      id=self.case, rows=self.rows, workload_sha256=digest(packed(workload)),
                      oracle_root_sha256=baseline["oracle_root_sha256"], sensors=self.sensors,
                      witnesses=self.witness, metrics=self.metrics, noise=self.noise,
                      reserve=self.reserve, absolute_verdict=verdict,
                      delta_vs_sealed=self.delta if verdict != "INVALID" else "INVALID",
                      mode=self.mode, utc=now(), reason=error or ", ".join(self.failures))
        self.trace.update(receipt=record, workload=workload)
        data = packed(self.trace)
        key = digest(data)
        raw = raw_path(key)
        raw.parent.mkdir(parents=True, exist_ok=True)
        if not raw.exists():
            with raw.open("xb") as f:
                f.write(data)
                f.flush()
                os.fsync(f.fileno())
        need(sha(raw) == key, "raw capture mismatch")
        with LEDGER.open("ab", buffering=0) as f:
            f.write(packed(dict(record, raw_trace_sha256=key)) + b"\n")
            os.fsync(f.fileno())
        print(self.case, head[:12], verdict, key, record["reason"], flush=True)
        if verdict == "INVALID":
            print(self.trace.get("exception", "")[-1400:], file=sys.stderr)
        return verdict == "PASS"
