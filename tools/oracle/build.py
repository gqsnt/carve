#!/usr/bin/env python3
"""Build a reference-only translation unit from the locally staged SDK.

Only the original adapter lives in Git. Neither the extracted SDK bodies nor
the executable belong in releases. Fail closed if a selected definition moves.
"""
from pathlib import Path
import hashlib
import os
import platform
import re
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "scratch/oracle"
SDK = ROOT / "scratch/ref_sdk"
SHARED = SDK / "hl2sdk-css/game/shared"
OUT.mkdir(parents=True, exist_ok=True)
os.environ["TMPDIR"] = str(OUT)
MOVEMENT = (SHARED / "gamemovement.cpp").read_bytes()
sha = hashlib.sha256(MOVEMENT).hexdigest()
print(f"hl2sdk-css gamemovement.cpp {sha}", flush=True)
if sha != 'd192edad0dda43e7be8761f113450300d5d313a6cdbf42044f4d6019e5ff5b20':
    raise SystemExit("SDK revision changed. Check adapter compatibility before updating its digest.")
source = MOVEMENT.decode("latin1")
vector = (SDK / "source-sdk-2013/src/public/mathlib/vector.h").read_text(encoding="latin1")
methods = """
CheckParameters ReduceTimers CheckVelocity StartGravity FinishGravity
CanAccelerate Accelerate AirAccelerate AirMove WalkMove FullWalkMove
CheckJumpButton Friction TryPlayerMove ClipVelocity StepMove StayOnGround
CategorizePosition TryTouchGroundInQuadrants SetGroundEntity
HandleDuckingSpeedCrop Duck FinishDuck CanUnduck FinishUnDuck
SetDuckedEyeOffset FixPlayerCrouchStuck UpdateDuckJumpEyeOffset
GetPlayerMins GetPlayerMaxs GetPlayerViewOffset
FullNoClipMove WaterMove WaterJump CheckWaterJump CheckWater
FullLadderMove LadderMove PlayerMove
""".split()
definitions = []
declarations = []
for name in methods:
    matches = list(re.finditer(
        rf"(?m)^(?:inline )?(?:int|float|void|bool|Vector) CGameMovement::{name}\s*\([^\n]*\n\{{", source
    ))
    if len(matches) != (2 if name in ("GetPlayerMins", "GetPlayerMaxs") else 1):
        raise SystemExit(f"cannot uniquely select {name}")
    for m in matches:
        body = source[m.start():source.index("\n}", m.end())+2]
        signature = body.split("\n", 1)[0].replace("CGameMovement::", "")
        if name == "TryPlayerMove":
            signature = "int TryPlayerMove(Vector * = nullptr, trace_t * = nullptr, float = 0.f)"
        if name == "ClipVelocity":
            signature = "int ClipVelocity(Vector&, Vector&, Vector&, float, float = 0.f)"
        declarations.append(signature + ";")
        line = source.count("\n", 0, m.start()) + 1
        definitions.append(f'#line {line} "hl2sdk-css/gamemovement.cpp"\n{body}')
normalizers = []
for fn in ("_SSE_RSqrtInline", "VectorNormalize"):
    start = vector.index("FORCEINLINE " + ("void " if fn.startswith("_") else "float ") + fn + "( ", vector.index("FORCEINLINE void _SSE_RSqrtInline"))
    normalizers.append(vector[start:vector.index("\n}", start)+2])
for file, lines in [("declarations.inc", declarations), ("movement.inc", definitions), ("normalize.inc", ["#ifdef CARVE_SDK_INTEL", normalizers[0], "#endif", normalizers[1]])]:
    (OUT / file).write_text("\n".join(lines)+"\n", encoding="latin1")
def build(name, flags):
    for math in ("portable", "intel"):
        if math == "intel" and platform.machine() not in ("AMD64", "x86_64"):
            continue
        binary = name if math == "portable" else name + "-intel"
        defines = [] if math == "portable" else ["-DCARVE_SDK_INTEL"]
        subprocess.run(["g++", "-std=c++20", "-O2", "-ffp-contract=off", "-fno-fast-math",
                        *flags, *defines, "-I", str(SHARED), "-I", str(OUT), str(HERE / "driver.cpp"),
                        "-o", str(OUT / binary)], check=True)

build("reference", [])
print(f"compiled {len(definitions)} SDK movement definitions and {len(normalizers)} math functions")

# A second executable retains CGameMovement's PlayerMove and gravity, but
# dispatches the original four Momentum methods via virtual calls.
MOM = SDK / "momentum-mod"
prefix = "mp/src/game/shared/momentum/"
rev = "a299840b8571927efa275f5110a1a0192242016d"
def staged(name):
    # The sparse checkout contains the movement cpp. Read the other two
    # tracked files from the same commit, without materializing or fetching.
    return subprocess.check_output(
        ["git", "-C", str(MOM), "show", f"{rev}:{prefix}{name}"],
        env=dict(os.environ, GIT_NO_LAZY_FETCH="1")
    ).decode("latin1")

mom = staged("mom_gamemovement.cpp")
mode = staged("mom_system_gamemode.cpp")
header = staged("mom_system_gamemode.h")
overrides = ("HandleDuckingSpeedCrop", "CanUnduck", "FinishUnDuck", "FinishDuck")
virtuals = [("virtual " if any(f" {n}(" in d for n in (*overrides, "ClipVelocity")) else "") + d for d in declarations]
def definition(s, prefix):
    start = s.index(prefix)
    return s[start:s.index("\n}", start)+2]

def first(s, prefix):
    return next(line for line in s.splitlines() if line.strip().startswith(prefix))

functions = [first(mom, "#define DUCK_SPEED_MULTIPLIER "),
             definition(mode, "float CGameModeBase::GetJumpFactor(")]
for name in overrides:
    kind = "bool" if name == "CanUnduck" else "void"
    functions.append(definition(mom, f"{kind} CMomentumGameMovement::{name}("))
for file, lines in [("virtual.inc", virtuals), ("mom.inc", functions),
                    ("view.inc", [first(header, "float GetViewScale() override")])]:
    (OUT / file).write_text("\n".join(lines)+"\n", encoding="latin1")
build("reference-css", ["-DCARVE_MOM_BODY"])
print(f"compiled CS:S body fixture with 4 Momentum duck overrides and 2 game mode methods at {rev}")
