#!/usr/bin/env python3
"""
Fetch high-resolution leaf-on USGS National Map NAIP aerial orthoimagery (z11..z15, up to 3.7 m/px,
US Federal Public Domain 17 U.S.C. § 105) AND multi-tier 3D OpenStreetMap skyline buildings
(`render_height` + `building:part` with `hide_3d` deduplication) + vector road networks via
OpenFreeMap z14 Mapbox Vector Tiles for all 5 US Aero Window cities:
  - denver         -> Downtown Denver, 16th St Mall, Capitol, Coors/Empower Field & Front Range
  - chicago_midway -> Chicago Loop (Willis 442m, Trump 423m, St. Regis 363m, Aon, Hancock) & Lakefront
  - dallas         -> Downtown & Uptown Dallas (BofA Plaza 281m, Renaissance 270m, Reunion Tower)
  - las_vegas      -> The Las Vegas Strip (Strat 350m, Fontainebleau, Wynn, Sphere, Bellagio, Stadium)
  - phoenix        -> Downtown & Midtown Phoenix High-Rise Spine, Chase Field & Papago/Tempe
"""

from __future__ import annotations

import concurrent.futures
import gzip
import json
import math
import struct
import sys
import time
import urllib.request
from pathlib import Path

SPIKE_ROOT = Path(__file__).resolve().parents[2]
ROOT = SPIKE_ROOT / "data"
USGS_DIR = ROOT / "tiles" / "usgs_naip"
BLDG_DIR = ROOT / "buildings_usa"
ROAD_DIR = ROOT / "roads_usa"

USGS_URL = "https://basemap.nationalmap.gov/arcgis/rest/services/USGSImageryOnly/MapServer/tile/{z}/{y}/{x}"
OFM_TILEJSON = "https://tiles.openfreemap.org/planet"

# (pin_lat, pin_lon, focus_lat, focus_lon)
US_CITIES: dict[str, tuple[float, float, float, float]] = {
    "denver":         (39.8561, -104.6737, 39.7441, -104.9920),
    "chicago_midway": (41.7868, -87.7522,  41.8818, -87.6324),
    "dallas":         (32.7767, -96.7970,  32.7835, -96.7985),
    "las_vegas":      (36.1699, -115.1398, 36.1215, -115.1715),
    "phoenix":        (33.4352, -112.0101, 33.4520, -112.0680),
}

ROAD_CLASS_MAP = {
    "motorway": "motorway",
    "trunk": "trunk",
    "primary": "primary",
    "secondary": "secondary",
    "tertiary": "tertiary",
    "minor": "residential",
}


def merc_x(lon: float) -> float:
    return (lon + 180.0) / 360.0


def merc_y(lat: float) -> float:
    return (1.0 - math.asinh(math.tan(math.radians(lat))) / math.pi) / 2.0


def tile_px_to_lonlat(z: int, tx: int, ty: int, px: float, py: float, extent: float) -> list[float]:
    n = 2.0 ** z
    lon = ((tx + px / extent) / n) * 360.0 - 180.0
    merc_n = math.pi * (1.0 - 2.0 * (ty + py / extent) / n)
    lat = math.degrees(math.atan(math.sinh(merc_n)))
    return [round(lon, 6), round(lat, 6)]


def read_varint(buf: bytes, i: int) -> tuple[int, int]:
    res = 0
    shift = 0
    while True:
        b = buf[i]
        i += 1
        res |= (b & 0x7F) << shift
        if not (b & 0x80):
            return res, i
        shift += 7


def zigzag(v: int) -> int:
    return (v >> 1) ^ -(v & 1)


def parse_mvt_val(buf: bytes):
    i, n = 0, len(buf)
    while i < n:
        tag, i = read_varint(buf, i)
        fn, wt = tag >> 3, tag & 7
        if wt == 2:
            ln, i = read_varint(buf, i)
            s = buf[i : i + ln].decode("utf-8", "ignore")
            i += ln
            if fn == 1:
                return s
        elif wt == 5:
            v = struct.unpack("<f", buf[i : i + 4])[0]
            i += 4
            if fn == 2:
                return v
        elif wt == 1:
            v = struct.unpack("<d", buf[i : i + 8])[0]
            i += 8
            if fn == 3:
                return v
        elif wt == 0:
            v, i = read_varint(buf, i)
            if fn in (4, 5):
                return v
            if fn == 6:
                return zigzag(v)
            if fn == 7:
                return bool(v)
    return None


def decode_geometry(cmds: list[int], gtype: int) -> list[list[tuple[int, int]]]:
    """Decode MVT command stream into rings (gtype=3 polygon) or lines (gtype=2 linestring)."""
    parts: list[list[tuple[int, int]]] = []
    cur: list[tuple[int, int]] = []
    x = y = 0
    i, n = 0, len(cmds)
    while i < n:
        hdr = cmds[i]
        i += 1
        cmd_id = hdr & 0x7
        cnt = hdr >> 3
        if cmd_id == 1:  # MoveTo
            for _ in range(cnt):
                if cur:
                    parts.append(cur)
                x += zigzag(cmds[i])
                y += zigzag(cmds[i + 1])
                i += 2
                cur = [(x, y)]
        elif cmd_id == 2:  # LineTo
            for _ in range(cnt):
                x += zigzag(cmds[i])
                y += zigzag(cmds[i + 1])
                i += 2
                cur.append((x, y))
        elif cmd_id == 7:  # ClosePath
            if cur and cur[0] != cur[-1]:
                cur.append(cur[0])
            if cur:
                parts.append(cur)
                cur = []
    if cur:
        parts.append(cur)
    return parts


def signed_area_px(ring: list[tuple[int, int]]) -> float:
    a = 0.0
    for k in range(len(ring) - 1):
        a += ring[k][0] * ring[k + 1][1] - ring[k + 1][0] * ring[k][1]
    return a * 0.5


def parse_mvt_tile(raw: bytes, z: int, tx: int, ty: int):
    buildings = []
    roads = []
    i, n = 0, len(raw)
    while i < n:
        tag, i = read_varint(raw, i)
        fn, wt = tag >> 3, tag & 7
        if wt == 2:
            ln, i = read_varint(raw, i)
            sub = raw[i : i + ln]
            i += ln
            if fn != 3:
                continue
            j, m = 0, len(sub)
            lname = ""
            extent = 4096.0
            keys: list[str] = []
            vals: list = []
            raw_feats: list[bytes] = []
            while j < m:
                lt, j = read_varint(sub, j)
                lfn, lwt = lt >> 3, lt & 7
                if lwt == 2:
                    lln, j = read_varint(sub, j)
                    fsub = sub[j : j + lln]
                    j += lln
                    if lfn == 1:
                        lname = fsub.decode("utf-8", "ignore")
                    elif lfn == 2:
                        raw_feats.append(fsub)
                    elif lfn == 3:
                        keys.append(fsub.decode("utf-8", "ignore"))
                    elif lfn == 4:
                        vals.append(parse_mvt_val(fsub))
                elif lwt == 0:
                    v, j = read_varint(sub, j)
                    if lfn == 5:
                        extent = float(v)
                elif lwt == 5:
                    j += 4
                elif lwt == 1:
                    j += 8

            if lname not in ("building", "transportation"):
                continue

            for fb in raw_feats:
                fj, fm = 0, len(fb)
                gtype = 0
                tags_idx: list[int] = []
                cmds: list[int] = []
                while fj < fm:
                    ft, fj = read_varint(fb, fj)
                    ffn, fwt = ft >> 3, ft & 7
                    if fwt == 0:
                        fv, fj = read_varint(fb, fj)
                        if ffn == 3:
                            gtype = fv
                    elif fwt == 2:
                        fln, fj = read_varint(fb, fj)
                        end = fj + fln
                        if ffn == 2:
                            while fj < end:
                                tv, fj = read_varint(fb, fj)
                                tags_idx.append(tv)
                        elif ffn == 4:
                            while fj < end:
                                cv, fj = read_varint(fb, fj)
                                cmds.append(cv)
                        else:
                            fj = end

                props = {}
                for k_i in range(0, len(tags_idx) - 1, 2):
                    ki, vi = tags_idx[k_i], tags_idx[k_i + 1]
                    if ki < len(keys) and vi < len(vals):
                        props[keys[ki]] = vals[vi]

                if lname == "building" and gtype == 3:
                    if props.get("hide_3d") is True:
                        continue
                    h = float(props.get("render_height") or 0.0)
                    if h < 3.0:
                        h = 7.5
                    h = min(530.0, h)
                    parts = decode_geometry(cmds, 3)
                    for ring_px in parts:
                        if len(ring_px) < 4:
                            continue
                        sa = signed_area_px(ring_px)
                        # In MVT screen-down coordinates, exterior rings have positive signed area (> 0), holes < 0
                        if sa <= 4.0:
                            continue
                        # Clip slightly outside tile buffer? Keep buildings whose centroid lies inside [0, extent)
                        cx_px = sum(p[0] for p in ring_px[:-1]) / (len(ring_px) - 1)
                        cy_px = sum(p[1] for p in ring_px[:-1]) / (len(ring_px) - 1)
                        if not (0.0 <= cx_px < extent and 0.0 <= cy_px < extent):
                            continue
                        ring_ll = [tile_px_to_lonlat(z, tx, ty, p[0], p[1], extent) for p in ring_px]
                        buildings.append((h, sa, ring_ll))

                elif lname == "transportation" and gtype == 2:
                    cls = ROAD_CLASS_MAP.get(str(props.get("class") or ""))
                    if not cls:
                        continue
                    if props.get("brunnel") == "tunnel":
                        continue
                    lines = decode_geometry(cmds, 2)
                    for ln_px in lines:
                        if len(ln_px) < 2:
                            continue
                        coords = [tile_px_to_lonlat(z, tx, ty, p[0], p[1], extent) for p in ln_px]
                        roads.append((cls, coords))
        elif wt == 0:
            _, i = read_varint(raw, i)
        elif wt == 5:
            i += 4
        elif wt == 1:
            i += 8
    return buildings, roads


def plan_usgs_tiles() -> list[tuple[int, int, int]]:
    jobs: set[tuple[int, int, int]] = set()
    for _city, (plat, plon, flat, flon) in US_CITIES.items():
        for (clat, clon) in ((plat, plon), (flat, flon)):
            cx10 = math.floor(merc_x(clon) * 1024.0)
            cy10 = math.floor(merc_y(clat) * 1024.0)
            for z in (11, 12):
                mul = 2 ** (z - 10)
                for tx in range((cx10 - 1) * mul, (cx10 + 2) * mul):
                    for ty in range((cy10 - 1) * mul, (cy10 + 2) * mul):
                        jobs.add((z, tx, ty))
        fx12 = round(merc_x(flon) * 4096.0) - 2
        fy12 = round(merc_y(flat) * 4096.0) - 2
        for z in (13, 14):
            mul = 2 ** (z - 12)
            for tx in range(fx12 * mul, (fx12 + 4) * mul):
                for ty in range(fy12 * mul, (fy12 + 4) * mul):
                    jobs.add((z, tx, ty))
        fx13 = round(merc_x(flon) * 8192.0) - 2
        fy13 = round(merc_y(flat) * 8192.0) - 2
        for tx in range(fx13 * 4, (fx13 + 4) * 4):
            for ty in range(fy13 * 4, (fy13 + 4) * 4):
                jobs.add((15, tx, ty))
    return sorted(jobs)


def download_one_usgs(job: tuple[int, int, int]) -> tuple[str, int]:
    z, x, y = job
    out = USGS_DIR / str(z) / str(y) / f"{x}.jpg"
    if out.exists() and out.stat().st_size > 200:
        return ("skip", 0)
    url = USGS_URL.format(z=z, y=y, x=x)
    for attempt in range(3):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "aero-rs-usgs-fetcher/1.0"})
            with urllib.request.urlopen(req, timeout=10) as resp:
                if resp.status != 200:
                    return ("skip", 0)
                data = resp.read()
                if len(data) < 150:
                    return ("skip", 0)
                out.parent.mkdir(parents=True, exist_ok=True)
                tmp = out.with_suffix(".jpg.tmp")
                tmp.write_bytes(data)
                tmp.replace(out)
                return ("ok", len(data))
        except Exception:
            time.sleep(0.2 * (attempt + 1))
    return ("fail", 0)


def fetch_mvt_tile(args: tuple[str, int, int]) -> tuple[list, list]:
    tpl, tx, ty = args
    url = tpl.replace("{z}", "14").replace("{x}", str(tx)).replace("{y}", str(ty))
    for attempt in range(3):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "aero-rs-mvt/1.0"})
            with urllib.request.urlopen(req, timeout=12) as resp:
                if resp.status == 204 or resp.status == 404:
                    return ([], [])
                raw = resp.read()
                if raw[:2] == b"\x1f\x8b":
                    raw = gzip.decompress(raw)
                return parse_mvt_tile(raw, 14, tx, ty)
        except Exception:
            time.sleep(0.2 * (attempt + 1))
    return ([], [])


def build_city_mvt(city: str, flat: float, flon: float, mvt_tpl: str) -> None:
    BLDG_DIR.mkdir(parents=True, exist_ok=True)
    ROAD_DIR.mkdir(parents=True, exist_ok=True)
    b_out = BLDG_DIR / f"{city}.geojson"
    r_out = ROAD_DIR / f"{city}.geojson"

    # 14x14 z14 tiles (~26 km x 26 km) centered on the US city's iconic downtown core!
    cx14 = int(merc_x(flon) * 16384.0)
    cy14 = int(merc_y(flat) * 16384.0)
    half = 7
    tile_jobs = [(mvt_tpl, tx, ty) for tx in range(cx14 - half, cx14 + half) for ty in range(cy14 - half, cy14 + half)]

    t0 = time.time()
    all_b = []
    all_r = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=24) as pool:
        for b_list, r_list in pool.map(fetch_mvt_tile, tile_jobs):
            all_b.extend(b_list)
            all_r.extend(r_list)

    cos_lat = math.cos(math.radians(flat))
    scored = []
    for h, sa, ring in all_b:
        cx = sum(p[0] for p in ring[:-1]) / (len(ring) - 1)
        cy = sum(p[1] for p in ring[:-1]) / (len(ring) - 1)
        dist_km = math.hypot((cx - flon) * 111.0 * cos_lat, (cy - flat) * 111.0)
        score = h * 4.5 + min(36.0, math.sqrt(sa) * 0.35) - dist_km * 1.4
        scored.append((score, h, ring))

    scored.sort(key=lambda x: x[0], reverse=True)
    selected = scored[:48000]
    max_h = max((h for _, h, _ in selected), default=0.0)
    tall_25 = sum(1 for _, h, _ in selected if h >= 25.0)
    sky_75 = sum(1 for _, h, _ in selected if h >= 75.0)
    b_features = [
        {
            "type": "Feature",
            "properties": {"height": round(h, 1)},
            "geometry": {"type": "Polygon", "coordinates": [ring]},
        }
        for _, h, ring in selected
    ]
    b_out.write_text(json.dumps({"type": "FeatureCollection", "features": b_features}, separators=(",", ":")))

    # Prioritize major highways/arterials first, then residential streets up to 46,000 segments
    cls_rank = {"motorway": 0, "trunk": 1, "primary": 2, "secondary": 3, "tertiary": 4, "residential": 5}
    all_r.sort(key=lambda x: cls_rank.get(x[0], 9))
    r_selected = all_r[:46000]
    r_features = [
        {
            "type": "Feature",
            "properties": {"highway": cls},
            "geometry": {"type": "LineString", "coordinates": coords},
        }
        for cls, coords in r_selected
    ]
    r_out.write_text(json.dumps({"type": "FeatureCollection", "features": r_features}, separators=(",", ":")))
    print(
        f"  [{city:14s}] {len(b_features):5d} 3D buildings (maxH={max_h:3.0f}m, >=25m={tall_25:4d}, >=75m={sky_75:3d}) + {len(r_features):5d} roads in {time.time()-t0:.1f}s",
        flush=True,
    )


def main() -> int:
    t0 = time.time()
    jobs = plan_usgs_tiles()
    print(f"==> Verifying {len(jobs)} USGS NAIP aerial tiles (z11..z15)...", flush=True)
    ok = skip = fail = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=24) as pool:
        for st, _ in pool.map(download_one_usgs, jobs):
            if st == "ok":
                ok += 1
            elif st == "skip":
                skip += 1
            else:
                fail += 1
    print(f"  USGS NAIP tiles: ok={ok} skip={skip} fail={fail}", flush=True)

    tj = json.loads(urllib.request.urlopen(urllib.request.Request(OFM_TILEJSON, headers={"User-Agent": "aero-rs/1.0"}), timeout=10).read())
    mvt_tpl = tj["tiles"][0]
    print(f"==> Extracting multi-tier 3D downtown skylines & roads from {mvt_tpl}...", flush=True)
    for city, (_plat, _plon, flat, flon) in US_CITIES.items():
        build_city_mvt(city, flat, flon, mvt_tpl)

    manifest = {
        "source": "USGS The National Map (USGSImageryOnly NAIP Orthoimagery z11..z15) + OpenFreeMap OpenMapTiles z14 3D",
        "licence": "USGS Public Domain (17 U.S.C. 105) + OpenStreetMap ODbL 1.0 / OpenMapTiles",
        "zooms": [11, 12, 13, 14, 15],
        "cities": {k: {"pin": [v[0], v[1]], "focus": [v[2], v[3]]} for k, v in US_CITIES.items()},
        "elapsedSec": round(time.time() - t0, 1),
    }
    USGS_DIR.mkdir(parents=True, exist_ok=True)
    (USGS_DIR / "source-usa-naip.json").write_text(json.dumps(manifest, indent=2))
    print(f"==> All 5 US cities upgraded in {time.time() - t0:.1f}s!", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
