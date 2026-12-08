#!/usr/bin/env python3
"""Refresh the pinned habitat material pack from Poly Haven's metadata API.

Run with uv run --frozen python scripts/refresh_material_pack.py from
bokehforge/. This fetches catalog and file metadata only. The renderer
downloads the pinned texture maps for the specific material it uses.
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import math
from pathlib import Path
import re
from urllib.parse import urlparse

import requests

from bokehforge.data.download import save_json


API = "https://api.polyhaven.com"
LICENSE = "https://polyhaven.com/license"
HEADERS = {"User-Agent": "BokehForge material pack refresh (https://github.com/tasercake/pancake)"}
OUTPUT = Path(__file__).resolve().parents[1] / "src/bokehforge/data/asset_packs/materials.json"
STUDIO = (
    "Stone/Slabs & Tiles/Granite",
    "Stone/Slabs & Tiles/Polished Stone",
    "Stone/Slabs & Tiles/Slate",
    "Stone/Slabs & Tiles/Sandstone",
    "Textiles & Leather/Denim",
    "Textiles & Leather/Knit",
    "Textiles & Leather/Leather",
    "Textiles & Leather/Pile & Velvet/Fleece & Plush",
    "Textiles & Leather/Pile & Velvet/Velvet & Velour",
    "Textiles & Leather/Sackcloth",
    "Textiles & Leather/Technical/Neoprene & Scuba",
    "Textiles & Leather/Woven",
    "Wood/Boards & Planks/Finished & Varnished",
    "Wood/Boards & Planks/Raw Sawn Timber",
    "Wood/Boards & Planks/Weathered Planks",
    "Wood/Veneer",
)
OPEN_GROUND = (
    "Ground & Terrain/Rocky Ground",
    "Ground & Terrain/Soil & Mud/Bare Dirt & Soil",
    "Ground & Terrain/Soil & Mud/Compacted Soil",
    "Ground & Terrain/Soil & Mud/Wet Mud",
)
GROUND_EXCEPTIONS = frozenset({
    "burned_ground_01", "concrete_rock_path", "excavated_soil_wall", "farm_furrows", "muddy_tracks", "raked_dirt",
})
CHANNELS = (
    ("color", "Diffuse", ("jpg", "png", "exr")),
    ("roughness", "Rough", ("exr", "png", "jpg")),
    ("normal", "nor_gl", ("exr", "png", "jpg")),
    ("height", "Displacement", ("exr", "png")),
)


def request(path, **params):
    response = requests.get(API + path, params=params, headers=HEADERS, timeout=(15, 45))
    response.raise_for_status()
    return response.json()


def select(name, entry):
    dimensions = entry.get("dimensions") or ()
    resolution = entry.get("max_resolution") or ()
    if (entry.get("staging") or len(dimensions) != 2
            or any(not math.isfinite(mm) or not 0 < mm <= 4000 for mm in dimensions)
            or not resolution or min(resolution) < 2048
            or "aerial" in (entry.get("categories") or ())):
        return None
    category = entry.get("category") or ""

    def in_category(*categories):
        return any(category == prefix or category.startswith(prefix + "/") for prefix in categories)

    open_ground = in_category(*OPEN_GROUND) and name not in GROUND_EXCEPTIONS
    natural_rock = (in_category("Stone/Rock & Cliffs")
                    and (entry.get("attributes") or {}).get("origin") == "natural")
    roles = [role for role, belongs in (
        ("woodland-bark", in_category("Wood/Bark")),
        ("woodland-ground", in_category("Ground & Terrain/Forest Floor") or open_ground),
        ("meadow-ground", in_category("Ground & Terrain/Grass & Vegetation") or open_ground),
        ("rock-surface", natural_rock),
        ("studio-surface", in_category(*STUDIO)),
    ) if belongs]
    if not roles:
        return None
    return roles, [round(mm / 1000, 6) for mm in dimensions]


def map_files(exports, resolution):
    files = {}
    for role, channel, formats in CHANNELS:
        if role == "color" and channel not in exports:
            channel = next((key for key in sorted(exports) if key.startswith("col_")), channel)
        versions = exports.get(channel, {}).get(resolution, {})
        file = next((versions[fmt] for fmt in formats if fmt in versions), None)
        if file is not None:
            url = urlparse(file["url"])
            checksum = file["md5"]
            size = file["size"]
            if (url.scheme != "https" or url.hostname not in {"dl.polyhaven.org", "cdn.polyhaven.com"}
                    or not isinstance(size, int) or size < 1 or not re.fullmatch("[0-9a-f]{32}", checksum)):
                raise ValueError(f"Unexpected Poly Haven export metadata for {file['url']}")
            files[role] = {"path": Path(url.path).name, "url": file["url"], "size": size, "md5": checksum}
    return files


def material(candidate):
    name, entry, roles, tile = candidate
    exports = request(f"/files/{name}")
    files = map_files(exports, "4k")
    if not {"color", "roughness", "normal"} <= files.keys():
        return None
    small = map_files(exports, "2k")
    authors = ", ".join(sorted(entry.get("authors") or {}))
    record = {
        "id": f"polyhaven-{name}", "kind": "surface", "roles": roles,
        "source": f"https://polyhaven.com/a/{name}", "license": "CC0-1.0", "license_url": LICENSE,
        "credit": f"{authors} / Poly Haven" if authors else "Poly Haven",
        "lineage": f"polyhaven:texture/{name}", "tile_m": tile, "files": files,
    }
    if files.keys() <= small.keys():
        record["variants"] = {"2k": {role: small[role] for role in files}}
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=OUTPUT, help="Pinned pack to update")
    args = parser.parse_args()
    candidates = []
    for name, entry in sorted(request("/assets", t="textures").items()):
        selected = select(name, entry)
        if selected is not None:
            candidates.append((name, entry, *selected))
    with ThreadPoolExecutor(max_workers=4) as pool:
        assets = [record for record in pool.map(material, candidates) if record is not None]
    if not assets:
        raise RuntimeError("The catalog returned no compatible habitat materials")
    save_json(args.output, {"version": 1, "assets": assets})
    roles = Counter(role for asset in assets for role in asset["roles"])
    print(f"Wrote {len(assets)} free Poly Haven materials to {args.output}")
    for role, count in sorted(roles.items()):
        print(f"{role} {count}")


if __name__ == "__main__":
    main()
