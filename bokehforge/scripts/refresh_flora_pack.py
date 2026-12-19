#!/usr/bin/env python3
"""Refresh Poly Haven source pins for the Bokehforge Synth botany pack.

Run with uv run --frozen python scripts/refresh_flora_pack.py from bokehforge/.
This fetches provider file metadata. Model downloads happen during generation.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from urllib.parse import urlsplit

import requests

from bokehforge.data.download import save_json


PACK = Path(__file__).resolve().parents[1] / "src/bokehforge/data/asset_packs/botany.json"
API = "https://api.polyhaven.com"
HEADERS = {"User-Agent": "Mozilla/5.0 (compatible; Bokehforge Synth flora metadata refresh; +https://github.com/bureauofmissingtools/pancake)"}


def files(release):
    main = Path(urlsplit(release["url"]).path).name
    dependencies = sorted(release.get("include", {}).items())
    pins = {"asset": (main, release)}
    pins.update((f"dependency-{i}", entry) for i, entry in enumerate(dependencies))
    return {role: {"path": path, **{key: pin[key] for key in ("url", "size", "md5")}}
            for role, (path, pin) in pins.items()}


def refresh(record):
    response = requests.get(f"{API}/files/{record['library_name']}", headers=HEADERS, timeout=(12, 40))
    response.raise_for_status()
    blend = response.json()["blend"]
    large = next(level for level in ("4k", "2k", "1k") if level in blend)
    result = {**record, "files": files(blend[large]["blend"]), "quality": large}
    if large == "4k" and "2k" in blend:
        result["variants"] = {"2k": {"files": files(blend["2k"]["blend"])}}
    else:
        result.pop("variants", None)
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=PACK, help="Destination for the updated manifest")
    args = parser.parse_args(argv)
    manifest = json.loads(PACK.read_text(encoding="utf-8"))
    entries = [record for record in manifest["assets"] if record.get("provider") == "polyhaven"]
    with ThreadPoolExecutor(max_workers=5) as pool:
        resolved = {record["id"]: record for record in pool.map(refresh, entries)}
    assets = [resolved.get(record["id"], record) for record in manifest["assets"]]
    save_json(args.output, {**manifest, "assets": assets})


if __name__ == "__main__":
    main()
