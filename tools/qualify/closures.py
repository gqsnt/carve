"""One locked feature resolution per shipped profile. Python 3.11+."""
from pathlib import Path
import argparse
import hashlib
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[2]
TRIPLES = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu",
           "x86_64-pc-windows-msvc", "aarch64-apple-darwin")
BANNED = {"alsa-sys", "aws-lc-sys", "openssl-sys", "libpq-sys", "pq-sys"}
SQL_NETWORK = {"postgres", "postgres-protocol", "postgres-types", "tokio", "tokio-postgres"}
AUDIO = {"maudio", "maudio-sys", "miniaudio", "om-fork-miniaudio", "om-fork-ep-miniaudio-sys"}
PROFILES = {
    "client": ("client", []),
    "silent": ("client", ["--no-default-features"]),
    "sqlite": ("server", []),
    "postgres": ("server", ["--features", "postgres"]),
    "lab": ("lab", []),
    "postgres-lab": ("lab", ["--features", "postgres"]),
    "abi": ("ext-abi", []),
    "extensions": ("extensions", []),
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def run(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True)


def host():
    return re.search(r"^host: (\S+)", run("rustc", "-vV"), re.M)[1]


def workspace():
    crates = list((ROOT / "crates").glob("*/Cargo.toml"))
    require(len(crates) == 12, "workspace boundary")
    root = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
    require(root["lints"]["rust"]["unsafe_code"] == "forbid", "unsafe lint missing")
    require(root["package"]["edition"] == "2024", "edition changed")
    for path in crates:
        manifest = tomllib.loads(path.read_text())
        require(manifest["lints"]["workspace"] and manifest["package"]["edition"]["workspace"], path)
        for src in path.parent.rglob("*.rs"):
            require(not re.search(r"\bunsafe\b", src.read_text(encoding="utf-8")), src)


def check(profile, graph):
    names = set(graph)
    forbidden = BANNED.copy()
    if not profile.startswith("postgres"):
        forbidden |= SQL_NETWORK
    else:
        require(SQL_NETWORK | {"rustls", "webpki-roots"} <= names, "missing PG TLS backend")
        require({"ring", "std", "tls12"} <= graph["rustls"], "missing PG TLS features")
    if profile != "client":
        forbidden |= AUDIO
    else:
        require(AUDIO & names, "no audio backend")
    if profile not in ("client", "silent"):
        forbidden |= {p for p in names if p.startswith(("wgpu", "winit", "naga", "wayland-"))}
    if profile in ("abi", "extensions"):
        allowed = {"arrayvec", "carve-ext-abi"}
        if profile == "extensions":
            allowed.add("carve-extensions")
        require(allowed == names, f"{profile}: extension boundary {names ^ allowed}")
    else:
        forbidden.add("carve-extensions")
        require(all("experimental-extensions" not in feats for feats in graph.values()),
                f"{profile}: experimental extension host")
        require("bundled" in graph["libsqlite3-sys"], "system SQLite")
        require(not graph["zstd-sys"] & {"pkg-config", "bindgen"}, "system zstd")
        require("scalar-math" in graph["glam"], "non-scalar glam")
    if profile in ("client", "silent"):
        require(graph["carve-server"].isdisjoint({"test-support", "postgres"}), "server feature leak")
        require("qualification" not in graph["carve-client"], "capture tools in shipped client")
        forbidden.add("carve-ext-abi")
    if profile in ("sqlite", "lab"):
        forbidden |= {"rustls"}
    if profile in ("sqlite", "lab") or profile.startswith("postgres"):
        forbidden |= {"ureq"}
    require(not names & forbidden, f"{profile}: forbidden packages {names & forbidden}")
    require(not any("sdk-fixtures" in v for v in graph.values()), f"{profile}: fixture physics")


def resolve(profile, target):
    package, options = PROFILES[profile]
    raw = run("cargo", "tree", "--locked", "-p", "carve-" + package, "--target", target,
              "-e", "normal,features", "--prefix", "none", "--format", "{p}|{f}", *options)
    # Omit checkout paths. Preserve exact package versions and activated features.
    packages = set()
    graph = {}
    for line in raw.splitlines():
        if "|" not in line:
            continue
        spec, features = line.removesuffix(" (*)").split("|", 1)
        name, version, *_ = spec.split()
        graph.setdefault(name, set()).update(filter(None, features.split(",")))
        packages.add(f"{name} {version}|{features}")
    check(profile, graph)
    return "\n".join(sorted(packages))


def snapshot(profiles, target):
    workspace()
    net = run("cargo", "tree", "--locked", "-p", "carve-net", "--target", target)
    require("carve-ext-abi" not in net, "carve-net must own its wire presentation types")
    client = run("cargo", "tree", "--locked", "-p", "carve-client", "--target", target,
                 "--edges", "normal", "--depth", "1")
    require("carve-db" not in client, "the practice server owns storage")
    return {p: resolve(p, target) for p in profiles}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", default=host())
    parser.add_argument("--profile", choices=PROFILES, action="append")
    args = parser.parse_args()
    for profile, data in snapshot(args.profile or PROFILES, args.target).items():
        print(args.target, profile, len(data.splitlines()), hashlib.sha256(data.encode()).hexdigest())
