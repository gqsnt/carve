"""Wave 2.7 baseline. Run at the repository root with Python 3.11+."""
from pathlib import Path
import re
import subprocess
import tomllib

BASE = "26c32b0d7378ee9d8eeb436915c2114300bc9cce"
FROZEN = (
    "Cargo.lock", ".github", "crates/carve-db/tests/schema.rs",
    *(f"crates/carve-net/tests/{name}.rs" for name in
      ("enum_wire_ids", "crv19_envelope", "crv20_envelope")),
)


def optional_capabilities():
    # The compiler checks the public observer examples in rustdoc. Keep
    # built-in modules on their own ports even inside the same Rust crate.
    src = Path("crates/carve-plugins/src")
    privileged = re.compile(r"\b(Runner|Services|Shared|Store|Host|RecordSink|AdminPort|Backend)\b")
    for name in ("practice", "replays", "mapvote", "extensions"):
        paths = [src / f"{name}.rs", *sorted((src / name).rglob("*.rs"))]
        for path in paths:
            for n, line in enumerate(path.read_text().splitlines(), 1):
                match = privileged.search(line.partition("//")[0])
                if match:
                    raise ValueError(f"{path}:{n} imports core capability {match[0]}")
        print(f"{name} uses scoped ports ({len(paths)} source files)")


def check():
    manifests = sorted(Path("crates").glob("*/Cargo.toml"))
    if len(manifests) != 12:
        raise ValueError("review workspace membership")
    root = tomllib.loads(Path("Cargo.toml").read_text())
    if root["workspace"]["lints"]["rust"]["unsafe_code"] != "forbid":
        raise ValueError("workspace safety lint")
    for path in manifests:
        package = tomllib.loads(path.read_text())
        if not package["lints"]["workspace"]:
            raise ValueError(f"{path} does not inherit workspace lints")
        original = tomllib.loads(subprocess.check_output(
            ["git", "show", f"{BASE}:{path.as_posix()}"], text=True))
        if package["dependencies"] != original["dependencies"]:
            raise ValueError(f"{path} production dependency change")
        imports = sorted(k for k in package["dependencies"] if k.startswith("carve-"))
        print(path.parent.name, "->", ", ".join(imports) or "(leaf)")
    optional_capabilities()
    subprocess.run(["git", "diff", "--exit-code", BASE, "--", *FROZEN], check=True)


if __name__ == "__main__":
    check()
