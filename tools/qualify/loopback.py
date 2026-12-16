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
                                    except (FileNotFoundError, ProcessLookupError, KeyError):
                                        need(client.poll() is not None, "lost client sensor")
                                    else:
                                        stamps.append(dict(hub=proc(host.pid), client=participant, db=postgres()))
                                need(len(stamps) < 280, "open-loop timeout")
                        detail.update(samples=stamps, client_stdout=out, client_stderr=err, code=client.returncode)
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
    data = dict(players=players, lag_us=lag, inputs=stats["inputs"], sent=client_data["sent"],
                eligible=stats["eligible"], rows=rows, drops=drops, ticks=stats["ticks"],
                gaps=stats["gaps"], earliest=earliest, latest=latest, resumes=client_data["resumes"],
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
