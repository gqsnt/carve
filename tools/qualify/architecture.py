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


def client_boundaries():
    # Keep interactive state changes on the controller side of submission.
    hud = Path("crates/carve-client/src/render/hud")
    mutation = re.compile(r"&mut\s+(?:[\w:]+::)?(?:Lobby|Game|Interface|Controls)\b")
    checked = 0
    for path in sorted(hud.rglob("*.rs")):
        if path.name in ("tests.rs", "geometry.rs", "qualification.rs") or "qualification" in path.parts:
            continue
        if mutation.search(path.read_text()):
            raise ValueError(f"{path} borrows mutable client state in the renderer")
        checked += 1
    server = Path("crates/carve-server/src/lib.rs")
    if re.search(r"pub\s+use\s+carve_db::", server.read_text()):
        raise ValueError("the server facade must own local catalog summaries")
    print(f"HUD controller boundary ({checked} source files) and local catalog facade")


def check():
    manifests = sorted(Path("crates").glob("*/Cargo.toml"))
    if len(manifests) != 12:
        raise ValueError("review workspace membership")
    root = tomllib.loads(Path("Cargo.toml").read_text())
    if root["workspace"]["lints"]["rust"]["unsafe_code"] != "forbid":
        raise ValueError("workspace safety lint")
    if root["workspace"]["members"] != tomllib.loads(subprocess.check_output(
        ["git", "show", f"{BASE}:Cargo.toml"], text=True
    ))["workspace"]["members"]:
        raise ValueError("workspace member list changed")
    for path in manifests:
        package = tomllib.loads(path.read_text())
        if not package["lints"]["workspace"]:
            raise ValueError(f"{path} does not inherit workspace lints")
        original = tomllib.loads(subprocess.check_output(
            ["git", "show", f"{BASE}:{path.as_posix()}"], text=True))
        if package["dependencies"] != original["dependencies"]:
            raise ValueError(f"{path} production dependency change")
        if path.parent.name in ("carve-ext-abi", "carve-extensions"):
            source = (path.parent / "src/lib.rs").read_text()
            if not re.search(r"^#!\[no_std\]$", source, re.M):
                raise ValueError(f"{path} extension must remain no_std")
        if path.parent.name == "carve-net" and not any(
                case.get("name") == "crv19_envelope" and case.get("path") == "tests/archive/mod.rs"
                for case in package.get("test", ())):
            raise ValueError("CRV19 must run through the archive witness")
        imports = sorted(k for k in package["dependencies"] if k.startswith("carve-"))
        print(path.parent.name, "->", ", ".join(imports) or "(leaf)")
    optional_capabilities()
    client_boundaries()
    subprocess.run(["git", "diff", "--exit-code", BASE, "--", *FROZEN], check=True)


if __name__ == "__main__":
    check()
