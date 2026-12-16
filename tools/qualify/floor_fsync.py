"""Row 9. Use only a scratch database in a disposable local PG cluster."""
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess as sp
import tempfile
from time import perf_counter_ns as stamp


def pg(script):
    host = Path(os.environ["PGHOST"]).resolve()
    if host.parent != Path("scratch").resolve() or not host.name.startswith("pg-"):
        raise ValueError("use tools/bench/pg-cluster.sh")
    return sp.check_output(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"], input=script, text=True)


def sync(path):
    fd = os.open(path, os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def measure(root, n):
    sql = root / "test.sqlite"
    db = sqlite3.connect(sql)
    if db.execute("pragma journal_mode=WAL").fetchone()[0] != "wal":
        raise RuntimeError("no WAL")
    db.execute("pragma synchronous=FULL")
    if db.execute("pragma synchronous").fetchone()[0] != 2:
        raise RuntimeError("SQLite FULL required")
    db.execute("create table t (k integer primary key)")
    shard = root / "blobs" / "ab"
    shard.mkdir(parents=True)
    sqlite_ns, blob_ns = [], []
    for i in range(n):
        payload = i.to_bytes(4096, "little")
        temp = shard / "part"
        start = stamp()
        sync(root)
        sync(shard.parent)
        with temp.open("xb") as file:
            file.write(payload)
            file.flush()
            os.fsync(file.fileno())
        temp.rename(shard / str(i))
        sync(shard)
        blob_ns.append(stamp() - start)
        if (shard / str(i)).read_bytes() != payload:
            raise RuntimeError("blob readback")
        db.execute("insert into t values (?)", (i,))
        start = stamp()
        db.commit()
        sqlite_ns.append(stamp() - start)
    db.close()
    with sqlite3.connect(sql) as reader:
        if reader.execute("select k from t order by k").fetchall() != [(i,) for i in range(n)]:
            raise RuntimeError("SQLite rows")
    reader.close()
    table = "probe_" + os.urandom(8).hex()
    if pg("show fsync; show synchronous_commit;").splitlines() != ["on", "on"]:
        raise RuntimeError("PG durability")
    pg(f"create table {table}(k integer primary key);")
    try:
        script = "".join(f"begin; insert into {table} values({i});\n\\timing on\ncommit;\n\\timing off\n"
                         for i in range(n))
        times = re.findall(r"Time: ([\d.]+) ms", pg(script))
        if len(times) != n or list(map(int, pg(f"select k from {table} order by k;").split())) != list(range(n)):
            raise RuntimeError("PG readback")
    finally:
        pg(f"drop table {table};")
    return dict(rows=n, sqlite_commit_ns=sqlite_ns, four_sync_ns=blob_ns, pg_commit_ms=list(map(float, times)))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="scratch") as directory:
        print("floor_fsync diagnostic", json.dumps(measure(Path(directory), 32)))
