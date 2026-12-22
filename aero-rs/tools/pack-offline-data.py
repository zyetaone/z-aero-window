#!/usr/bin/env python3
"""
Packs the complete 9-city offline dataset referenced by `aero-rs` into a compact
`dist/offline-data.tar.gz` (~209 MiB, vs 4.8 GB of raw `aero-2` world tiles) so:
  1. `tools/provision-sd-card.sh` embeds the entire 9-city world directly onto the
     512 MB FAT32 `bootfs` partition — enabling 100% standalone 60 FPS flight on
     first boot without needing a second `--sync-data` step from a Mac!
  2. `tools/pi-deploy.sh --sync-data` transfers 209 MiB instead of 4.8 GB over WiFi.

Includes every file opened by `aero-rs` across both `scenic_place` and `--look aero3`:
  - `aero-2/data/tiles/terrarium` (z8 far & z10 near elevation DEMs for all 9 cities)
  - `aero-2/data/tiles/viirs`     (z8 night-radiance maps for all 9 cities)
  - `data/tiles/sentinel2`        (z7..z14 Copernicus Sentinel-2 base imagery)
  - `data/tiles/usgs_naip`        (z11..z15 leaf-on 3.7 m/px USGS NAIP aerial imagery for all 5 US cities)
  - `aero-3/data/buildings`       (40k OSM 3D building packs)
  - `data/buildings_usa`          (48k multi-tier 3D US downtown skyline packs)
  - `data/roads` & `data/roads_usa` (OSM road vector networks & 338k street lamps)
  - `aero-2/static/models`        (Boeing 737-800 wing & navigation strobe GLB)
"""

import math
import os
import sys
import tarfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
AERO_RS_DIR = HERE.parent
SPIKE_ROOT = AERO_RS_DIR.parent
WIN_ROOT = SPIKE_ROOT.parent / "z-aero-window"

# Every `(place, lat, lon, focus_offset_m, is_usa)` coordinate pair used by
# `flight::scenic_place` + `flight::scenic_focus_offset` AND `flight::place` (`--look aero3`).
COORDS = [
    ("hyderabad",      17.4435,   78.3772, (-400.0, -400.0),   False),
    ("hyderabad",      17.4435,   78.3772, (0.0, 0.0),         False),
    ("mumbai",         19.0760,   72.8777, (-2800.0, -1000.0), False),
    ("mumbai",         19.0760,   72.8777, (0.0, 0.0),         False),
    ("dubai",          25.1500,   55.1900, (2100.0, -2200.0),  False),
    ("dubai",          25.1500,   55.1900, (0.0, 0.0),         False),
    ("himalayas",      27.9881,   86.9250, (0.0, 0.0),         False),
    # Scenic US downtown pins
    ("denver",         39.7441, -104.9920, (0.0, 0.0),         True),
    ("chicago_midway", 41.8818,  -87.6324, (0.0, 0.0),         True),
    ("dallas",         32.7835,  -96.7985, (0.0, 0.0),         True),
    ("las_vegas",      36.1215, -115.1715, (0.0, 0.0),         True),
    ("phoenix",        33.4520, -112.0680, (0.0, 0.0),         True),
    # Benchmark `--look aero3` original US pins
    ("denver",         39.8561, -104.6737, (0.0, 0.0),         True),
    ("chicago_midway", 41.7868,  -87.7522, (0.0, 0.0),         True),
    ("dallas",         32.7767,  -96.7970, (0.0, 0.0),         True),
    ("las_vegas",      36.1699, -115.1398, (0.0, 0.0),         True),
    ("phoenix",        33.4352, -112.0101, (0.0, 0.0),         True),
]


def merc_x(lon: float) -> float:
    return (lon + 180.0) / 360.0


def merc_y(lat: float) -> float:
    return (1.0 - math.asinh(math.tan(math.radians(lat))) / math.pi) / 2.0


def grid_tiles(gx: float, gy: float, gw: float, z: int):
    f = float(1 << z)
    x0, x1 = math.floor(gx * f), math.ceil((gx + gw) * f)
    y0, y1 = math.floor(gy * f), math.ceil((gy + gw) * f)
    for y in range(y0, y1):
        for x in range(x0, x1):
            yield z, x, y


def resolve_file(rel: str) -> Path | None:
    for root in (SPIKE_ROOT, WIN_ROOT):
        cand = root / rel
        if cand.is_file():
            return cand
    return None


def collect_files() -> dict[str, Path]:
    files: dict[str, Path] = {}

    def add(rel: str):
        if rel in files:
            return
        src = resolve_file(rel)
        if src is not None:
            files[rel] = src

    for _name, lat, lon, (fox, foy), is_usa in COORDS:
        mx, my = merc_x(lon), merc_y(lat)
        cx, cy = math.floor(mx * 1024.0), math.floor(my * 1024.0)
        near = (10, cx - 1, cy - 1, 3)
        far = (8, cx // 4 - 2, cy // 4 - 2, 5)
        m_per_merc = 40_075_017.0 * math.cos(math.radians(lat))
        fmx, fmy = mx + fox / m_per_merc, my - foy / m_per_merc
        close = (12, round(fmx * 4096.0) - 2, round(fmy * 4096.0) - 2, 4)
        detail = (13, round(fmx * 8192.0) - 2, round(fmy * 8192.0) - 2, 4)

        specs = [
            (near,  [10],             "aero-2/data/tiles/terrarium", "png"),
            (far,   [8],              "aero-2/data/tiles/terrarium", "png"),
            (near,  [8],              "aero-2/data/tiles/viirs",     "png"),
            (far,   [8],              "aero-2/data/tiles/viirs",     "png"),
            (far,   [7, 8],           "data/tiles/sentinel2",        "jpg"),
            (near,  [11, 12],         "data/tiles/sentinel2",        "jpg"),
            (close, [11, 12, 13, 14], "data/tiles/sentinel2",        "jpg"),
        ]
        if is_usa:
            specs.extend([
                (near,   [11, 12],         "data/tiles/usgs_naip", "jpg"),
                (close,  [11, 12, 13, 14], "data/tiles/usgs_naip", "jpg"),
                (detail, [12, 13, 14, 15], "data/tiles/usgs_naip", "jpg"),
            ])

        for (gz, x0, y0, span), zlist, subdir, ext in specs:
            s = float(1 << gz)
            for z in zlist:
                for _, x, y in grid_tiles(x0 / s, y0 / s, span / s, z):
                    add(f"{subdir}/{z}/{y}/{x}.{ext}")

    for sub, root in [
        ("aero-3/data/buildings", WIN_ROOT),
        ("data/buildings_usa",    SPIKE_ROOT),
        ("data/roads",            SPIKE_ROOT),
        ("data/roads_usa",        SPIKE_ROOT),
        ("aero-2/static/models",  WIN_ROOT),
    ]:
        base = root / sub
        if not base.is_dir():
            base = (WIN_ROOT if root == SPIKE_ROOT else SPIKE_ROOT) / sub
        if base.is_dir():
            for entry in sorted(base.iterdir()):
                if entry.is_file() and not entry.name.startswith("."):
                    files[f"{sub}/{entry.name}"] = entry

    return files


def main() -> int:
    out_path = Path(sys.argv[1]) if len(sys.argv) > 1 else (AERO_RS_DIR / "dist" / "offline-data.tar.gz")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    files = collect_files()
    if len(files) < 5000:
        print(f"error: expected >=5000 offline assets across 9 cities, found only {len(files)}", file=sys.stderr)
        return 1

    raw_bytes = sum(p.stat().st_size for p in files.values())
    tmp_path = out_path.with_suffix(".tar.gz.tmp")
    print(f"==> Packing {len(files)} active 9-city assets ({raw_bytes / 1048576:.1f} MiB raw) -> {out_path} ...")

    with tarfile.open(tmp_path, "w:gz", compresslevel=6) as tf:
        for rel in sorted(files):
            src = files[rel]
            st = src.stat()
            info = tarfile.TarInfo(name=rel)
            info.size = st.st_size
            info.mtime = int(st.st_mtime)
            info.mode = 0o644
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            with src.open("rb") as f:
                tf.addfile(info, f)

    os.replace(tmp_path, out_path)
    comp_mb = out_path.stat().st_size / 1048576.0
    print(f"==> Built {out_path} ({comp_mb:.1f} MiB compressed, {len(files)} files)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
