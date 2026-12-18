"""Audit tracked text and public defaults. Private deny words stay outside Git."""
import os
from pathlib import Path
import re
import subprocess
import tomllib

from evidence import ROOT, need, sha
from exact import test

ASSETS = "bsp vpk dem rec cfg vtf vmt mdl phy wav mp3 cvp cin cgh cvmap-sim cvmap-vis txr".split()
PRIVATE = ASSETS + "db sqlite seed key ticket pem dump bak".split()
PERSONAL = re.compile(
    r"/(?:home|Users)/[^/\s]+/|[A-Z]:[\\/]Users[\\/][^\\/\s]+[\\/]"
    r"|(?<![a-z0-9])7_?6_?5_?6(?:_?\d){13}(?![a-z0-9])"
    r"|STEAM_\d:[01]:\d+|\[U:1:\d+\]", re.I)


def public(path, data, terms):
    if path.lower().endswith(tuple("." + ext for ext in PRIVATE)) or b"\0" in data:
        return False
    try:
        text = path + "\n" + data.decode("utf8")
    except UnicodeDecodeError:
        return False
    folded = text.casefold()
    return not PERSONAL.search(text) and not any(word in folded for word in terms)


def scan(terms):
    names = subprocess.check_output(
        ["git", "ls-files", "-z", "--", ".", ":(exclude).github/**"], cwd=ROOT
    ).decode().rstrip("\0").split("\0")
    need("config/client.toml" in names and "Cargo.lock" in names, "incomplete tracking")
    for name in names:
        path = ROOT / name
        need(path.is_file() and not path.is_symlink() and public(name, path.read_bytes(), terms),
             f"review tracked content in {name}")
    samples = [f"maps/local.{ext}" for ext in ASSETS]
    matches = subprocess.check_output(["git", "check-ignore", "--no-index", "--", *samples],
                                      cwd=ROOT, text=True)
    need(matches.splitlines() == samples, "asset ignores")
    config = tomllib.loads((ROOT / "config/client.toml").read_text())
    binds = dict(w="+forward", a="+moveleft", s="+back", d="+moveright", e="+use")
    need(config["mouse"]["sensitivity"] == 3.0 and binds.items() <= config["binds"].items(),
         "client defaults")
    return len(names)


def check(r):
    binary = r.compile("client", "lib")
    r.begin()
    path = Path(os.environ.get("CARVE_PRIVATE_TERMS", "scratch/private-terms.txt"))
    need(path.is_file() and not path.resolve().is_relative_to(ROOT / "crates"), "local term list")
    terms = {s.strip().casefold() for s in path.read_text().splitlines() if s.strip()}
    need(len(terms) >= 6, "incomplete private term list")
    r.trace["parameters"].update(private_terms_sha256=sha(path), private_terms=len(terms))
    count = scan(terms)
    test(r, binary, "example_is_usable_and_cli_does_not_mutate_saved_settings")
    bad = [b"\0", b"\xff", b"7656" + b"1" * 13, b"STEAM_" + b"0:1:1234",
           b"/home/" + b"private/path", *(w.upper().encode() for w in terms)]
    need(all(not public("x.md", data, terms) for data in bad)
         and all(not public(f"x.{ext.upper()}", b"", terms) for ext in PRIVATE),
         "hygiene controls")
    r.metrics.update(tracked=count, private_hits=0, assets=0, controls=len(bad) + len(PRIVATE),
                     defaults="WASD, E, 3.0")
    r.measured("tracking", "defaults")
    r.witness.update(completeness=True, perturbation=True)


if __name__ == "__main__":
    print(f"Public patterns and defaults checked across {scan(set())} tracked files.")
