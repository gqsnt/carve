"""Linux process group, network and database sensors. Sample out of band."""
from pathlib import Path
import os
import time
import xml.etree.ElementTree as ET
from evidence import SCRATCH, command, need, cpu


def proc(pid):
    d = Path("/proc") / str(pid)
    def kib(name):
        return {key.rstrip(":"): int(value) for line in (d / name).read_text().splitlines()
                if line.endswith(" kB") for key, value, _ in [line.split()]}
    mem, status = kib("smaps_rollup"), kib("status")
    stat = (d / "stat").read_text().rsplit(")", 1)[1].split()
    io = {key.rstrip(":"): int(n) for key, n in map(str.split, (d / "io").read_text().splitlines())}
    return dict(pid=pid, birth=int(stat[19]), pss=mem["Pss"] * 1024, rss=mem["Rss"] * 1024,
                peak=status["VmHWM"] * 1024, threads=len(list((d / "task").iterdir())),
                fds=len(list((d / "fd").iterdir())), user=int(stat[11]), system=int(stat[12]),
                io=io, hz=os.sysconf("SC_CLK_TCK"), ns=time.monotonic_ns())


def vram(pid):
    xml = ET.fromstring(command("nvidia-smi", "-q", "-x"))
    processes = xml.findall("gpu/processes")
    need(processes and all((p.text or "").strip() != "N/A" for p in processes), "no VRAM data")
    total = 0
    for p in xml.findall("gpu/processes/process_info"):
        if int(p.findtext("pid")) == pid:
            size, unit = p.findtext("used_memory").split()
            need(unit == "MiB", "unknown VRAM unit")
            total += int(size) << 20
    return total


def network():
    stats = Path("/proc/net/snmp").read_text().splitlines()
    udp = [line.split()[1:] for line in stats if line.startswith("Udp:")]
    values = dict(zip(udp[0], map(int, udp[1]), strict=True))
    need("RcvbufErrors" in values and "SndbufErrors" in values, "UDP counters missing")
    devices = {}
    for line in Path("/proc/net/dev").read_text().splitlines()[2:]:
        name, counters = line.split(":")
        data = list(map(int, counters.split()))
        devices[name.strip()] = dict(rx=data[0], rx_drops=data[3], tx=data[8], tx_drops=data[11])
    return dict(udp=values, devices=devices, cpu=cpu(), ns=time.monotonic_ns())


def pg(sql):
    directory = Path(os.environ["PGHOST"]).resolve()
    need(directory.parent == SCRATCH and directory.name.startswith("pg-"), "require a private test cluster")
    return command("psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-c", sql)


def postgres():
    # Exclude only the independent observer. Include checkpointer, WAL
    # writer, backend and launcher processes in the hardware cost.
    count = int(pg("SELECT count(*) FROM pg_stat_activity WHERE backend_type='client backend' "
                   "AND pid<>pg_backend_pid()"))
    master = int((Path(os.environ["PGHOST"]) / "data/postmaster.pid").read_text().splitlines()[0])
    children = Path(f"/proc/{master}/task/{master}/children").read_text().split()
    group = [proc(master)]
    for child in children:
        try:
            group.append(proc(int(child)))
        except (FileNotFoundError, ProcessLookupError):
            if child in Path(f"/proc/{master}/task/{master}/children").read_text().split():
                raise
    return dict(connections=count, pss=sum(p["pss"] for p in group), group=group)
