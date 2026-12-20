"""Private paired endpoint driver. Local functional evidence only."""
import ast
import json
import os
from pathlib import Path
import re
import subprocess as sp
import tempfile
import time

from evidence import SCRATCH, need, reconciliation
from resources import pg, proc, postgres, network


def confirm_client_exit(client):
    # Linux can release the address space before waitpid reports the exit.
    # Never discard a sample from a process that still has an address space.
    code = client.poll()
    if code is None:
        status = Path(f"/proc/{client.pid}/status").read_text()
        need("State:" in status and "VmSize:" not in status, "lost client sensor")
        code = client.wait(timeout=.25)
    need(code == 0, "loadgen failed during sensor read")


def load_once(r, binary, lab, players, workers=4):
    detail = dict(players=players, workers=workers)
    r.trace.setdefault("local_load", []).append(detail)
    with tempfile.TemporaryFile(dir=SCRATCH) as log:
        with sp.Popen([binary, str(players)], text=True, stdin=sp.PIPE, stdout=sp.PIPE, stderr=log) as host:
            try:
                pre = []
                for line in host.stdout:
                    pre.append(line)
                    if line.startswith("READY "):
                        break
                else:
                    log.seek(0)
                    raise RuntimeError("no Hub admission " + log.read().decode()[-500:])
                _, addr, root = pre[-1].strip().split(" ", 2)
                root = Path(root)
                need(root.is_relative_to(SCRATCH), "fixture location")
                detail["start"] = "".join(pre)
                sizes = re.search(r"^SOCKET requested=(\d+) rcvbuf=(\d+) sndbuf=(\d+) valid=1$",detail["start"],re.M)
                need(sizes, "missing effective UDP sizes")
                requested, rcv, snd = map(int,sizes.groups())
                limits = [int(Path(f"/proc/sys/net/core/{n}mem_max").read_text()) for n in ("r", "w")]
                need(min(limits)>=requested and min(rcv,snd)>=2*requested, "UDP socket clamped")
                detail.update(buffers=dict(requested=requested, effective=[rcv,snd],sysctl=limits))
                checkpoint = int(pg("SELECT coalesce(max(id),0) FROM carve.runs"))
                detail["before"] = network()
                detail["hub_before"] = proc(host.pid)
                detail["db_before"] = postgres()
                args = [lab, "replay-load", addr, root / "test.cvmap-sim", root / "golden.cin",
                        root, str(players), str(workers)]
                with sp.Popen(args, text=True, stdout=sp.PIPE, stderr=sp.PIPE) as client:
                    try:
                        stamps = []
                        while True:
                            try:
                                out, err = client.communicate(timeout=.25)
                                break
                            except sp.TimeoutExpired:
                                if client.poll() is None:
                                    try:
                                        participant = proc(client.pid)
                                    except (FileNotFoundError, ProcessLookupError, PermissionError, KeyError) as exc:
                                        confirm_client_exit(client)
                                        detail["sensor_at_exit"] = type(exc).__name__
                                    else:
                                        stamps.append(dict(hub=proc(host.pid), client=participant, db=postgres()))
                                need(len(stamps) < 280, "open-loop timeout")
                        detail.update(samples=stamps, client_stdout=out, client_stderr=err, code=client.returncode)
                        need(stamps, "missing client samples")
                    finally:
                        if client.poll() is None:
                            client.kill()
                time.sleep(.20)
                detail["hub_after"] = proc(host.pid)
                detail["after"] = network()
                detail["db_after"] = postgres()
                rest = host.communicate("quit\n", timeout=40)[0]
                detail["final"] = rest
            finally:
                if host.poll() is None:
                    host.terminate()
                    host.wait(timeout=10)
                log.seek(0)
                detail["server_stderr"] = log.read().decode(errors="replace")
    need(host.returncode == 0, "server failure " + detail["server_stderr"][-700:])
    need(out.strip(), "no client data " + err[-500:])
    client_data = json.loads(out.strip().splitlines()[-1])
    need(client_data["tick_ns"] == 10_000_000 and client_data["applied"] == 462 and
         client_data["players"] == players and client_data["workers"] == workers,
         "unexpected replay rate, length, roster or generator")
    summary = re.search("^END (.+)", rest, re.M)
    need(summary, "no server readback")
    stats = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", summary[1])}
    hist = ast.literal_eval(re.search(r"^HDR \d+ (.+)", rest, re.M)[1])
    details = pg(f"""SELECT count(*), count(distinct player), min(elapsed_ns), max(elapsed_ns)
                     FROM carve.runs WHERE id>{checkpoint} AND status='active' AND stage=0""")
    rows, distinct, earliest, latest = map(int, details.split("|"))
    detail.update(readback=details, server=stats, histogram=hist)
    before, after = detail["before"], detail["after"]
    drops = after["udp"]["RcvbufErrors"] - before["udp"]["RcvbufErrors"]
    lag = client_data["lag"]["p99_ns"] / 1000
    need(client_data["poll_spacing"]["n"] and client_data["jitter"]["n"], "missing observer")
    rank = (stats["ticks"] * 999 + 999)//1000
    peak = None
    for upper, count in hist:
        rank -= count
        if rank <= 0:
            peak = upper
            break
    need(peak and stats["bytes"], "missing scheduled timing or egress")
    data = dict(players=players, lag_us=lag, bytes=stats["bytes"], tick_p999_us=peak/1000,
                poll_spacing_us=client_data["poll_spacing"]["p99_ns"]/1000, inputs=stats["inputs"], sent=client_data["sent"],
                eligible=stats["eligible"], rows=rows, drops=drops, ticks=stats["ticks"],
                gaps=stats["gaps"], earliest=earliest, latest=latest, resumes=client_data["resumes"],
                late=stats["late_resets"], over=stats["over_budget"], streak=stats["streak"],
                buffer=detail["buffers"], drain_yields=stats["drain_yields"],deadline_yields=stats["deadline_yields"],
                jitter_us=client_data["jitter"]["p99_ns"]/1000)
    print("LOCAL FUNCTIONAL", data, flush=True)
    reconciliation(client_data["sent"], stats["inputs"], drops, stats["eligible"], rows,
                   lag, client_data["scheduled"] == client_data["sent"])
    need(client.returncode == 0, "loadgen failure " + err[-500:])
    need(drops == 0 and stats["send_errors"] == stats["errors"] == stats["io"] == 0,
         "unexpected drops or worker failures")
    need(players == distinct == rows == client_data["finished"], "incomplete roster")
    need(sum(c for _, c in hist) == stats["ticks"] > 0 and client_data["resumes"] > 0, "coverage")
    return data


def measure(r):
    """Repeat the same traffic at opposite roster-order, never a VPS comparison."""
    host = r.compile("server", "example", "replay_host", "postgres")
    lab = r.compile("lab")
    unit = r.compile("server", "lib")
    runtime = r.compile("server", "test", "runtime", "test-support")
    r.begin()
    r.trace["parameters"].update(players=[150, 500], workers=[4, 6], rate=100, pairs=4,
                                 recorded=462, tail=32, resume_stride=32, profile="css_bhop_v2")
    from exact import test
    need("INVALID" in test(r, unit, "readback_rejects_small_kernel_buffer"), "no buffer perturbation")
    need("overrun=4 late_resets=4" in test(r, runtime, "socket_limits_and_fair_scheduled_release", ignored=True),
         "missing scheduling perturbation")

    def run(arm, _):
        result = {}
        for n in ((150, 500) if arm == "A" else (500, 150)):
            data = load_once(r, host, lab, n, 4 if n == 150 else 6)
            need(data["sent"] == n * 494 and data["resumes"] == (n+31)//32, "input or churn coverage")
            for key in ("lag_us", "tick_p999_us", "jitter_us", "poll_spacing_us", "bytes"):
                result[f"p{n}_{key}"] = data[key]
        return result

    r.pairs(4, run, {f"p{n}_{k}": 1000 if k == "lag_us" else None for n in (150, 500)
                     for k in ("lag_us", "tick_p999_us", "jitter_us", "poll_spacing_us", "bytes")})
    data = r.trace["local_load"]
    r.metrics.update(scope="loopback correctness, no VPS capacity claim",
                     buffers=[d["buffers"] for d in data[:2]],
                     inputs=sum(d["server"]["inputs"] for d in data),
                     durable=sum(int(d["readback"].split("|")[0]) for d in data),
                     late_slots=[d["server"]["late_resets"] for d in data],
                     max_streak=max(d["server"]["streak"] for d in data),
                     drops=0, hub_peak=max(d["hub_after"]["peak"] for d in data),
                     pg_pss_max=max(s["db"]["pss"] for d in data for s in d["samples"]))
    r.measured("getsockopt", "scheduled", "lag", "snmp", "packets", "readback", "smaps_rollup")
    r.witness.update(completeness=True, perturbation=True)
