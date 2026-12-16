"""Find the historical surf calibration by revision across differently named installs."""
from pathlib import Path
import struct
import sys
import zlib


def directory_id(path):
    # Same little-endian fields as carve_bsp::Header::directory_id.
    with path.open("rb") as f:
        h = f.read(1036)
    if len(h) != 1036 or h[:4] != b"VBSP":
        raise ValueError(f"{path} has no complete Source BSP directory")
    return zlib.crc32(struct.pack("<Q", path.stat().st_size) + h[4:8] + h[1032:] + h[8:1032])


def surf_fixture(maps):
    matching = [p.stem for p in maps.glob("surf_santorini*.bsp") if directory_id(p) == 0x0811EDD6]
    if len(matching) != 1:
        raise ValueError(f"Expected one Santorini BSP with directory 0811edd6 in {maps}, got {len(matching)}")
    return matching[0]


if __name__ == "__main__":
    print(surf_fixture(Path(sys.argv[1])))
