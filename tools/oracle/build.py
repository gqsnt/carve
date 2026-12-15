#!/usr/bin/env python3
"""Build a reference-only translation unit from the locally staged SDK.

Only the original adapter lives in Git. Neither the extracted SDK bodies nor
the executable belong in releases. Fail closed if a selected definition moves.
"""
from pathlib import Path
import hashlib
import os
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
for file, lines in [("declarations.inc", declarations), ("movement.inc", definitions), ("normalize.inc", normalizers)]:
    (OUT / file).write_text("\n".join(lines)+"\n", encoding="latin1")
subprocess.run(["g++", "-std=c++20", "-O2", "-ffp-contract=off", "-fno-fast-math",
                "-I", str(SHARED), "-I", str(OUT), str(HERE / "driver.cpp"),
                "-o", str(OUT / "reference")], check=True)
print(f"compiled {len(definitions)} SDK movement definitions and {len(normalizers)} math functions")
