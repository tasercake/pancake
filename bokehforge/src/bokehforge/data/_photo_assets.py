"""Fetch the Poly Haven models, scanned materials, and HDRIs used by Blender."""

from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from threading import Lock

import requests

from ._files import safe_path
from .download import acquire, save_json, session

LIBRARY = Path(__file__).with_name("photographic_assets.json")
CONTEXTS = json.loads(LIBRARY.read_text(encoding="utf-8"))
API = "https://api.polyhaven.com/files"
NATIVE_MODELS = {
    "wine_bottles_01", "magnifying_glass_01", "circuit_board", "celandine_01", "fern_02",
    "anthurium_botany_01", "calathea_orbifolia_01", "grass_bermuda_01", "grass_medium_01", "grass_medium_02",
}


def _exports(metadata, kind, name):
    if kind == "model":
        fmt = "blend" if name in NATIVE_MODELS or "gltf" not in metadata else "gltf"
        data = metadata[fmt]
        export = (data.get("2k") or data["1k"])[fmt]
        filename = Path(export["url"]).name
        return {"asset": filename}, {filename: export, **export.get("include", {})}
    if kind == "light":
        data = metadata["hdri"]
        formats = (data.get("4k") if name.endswith("_puresky") else None) or data["2k"]
        export = formats["exr"]
        filename = Path(export["url"]).name
        return {"asset": filename}, {filename: export}

    paths, files = {}, {}
    for role, key in (("color", "Diffuse"), ("normal", "nor_gl"), ("roughness", "Rough")):
        formats = metadata[key].get("2k") or metadata[key]["1k"]
        export = formats.get("jpg") or formats.get("png") or formats["exr"]
        filename = Path(export["url"]).name
        paths[role] = filename
        files[filename] = export
    return paths, files


def _fetch_asset(cache, kind, name):
    directory = cache / kind / name
    index = directory / "files.json"
    if index.exists():
        existing = json.loads(index.read_text())
        if all((file := safe_path(directory, path)).is_file() and file.stat().st_size == size
               for path, size in existing["sizes"].items()):
            return {role: str(directory / path) for role, path in existing["paths"].items()}

    client = session()
    client.headers["User-Agent"] = "BokehForge photographer scene generator (https://github.com/tasercake/pancake)"
    with client:
        response = client.get(f"{API}/{name}", timeout=(15, 45))
        response.raise_for_status()
        paths, files = _exports(response.json(), kind, name)
        for relative, file in files.items():
            acquire(client, safe_path(directory, relative), {**file, "path": relative}, 0, 3)
    save_json(index, {"paths": paths, "sizes": {path: file["size"] for path, file in files.items()}})
    return {role: str(directory / path) for role, path in paths.items()}


def prepare_assets(cache, contexts, out):
    """Download each required input once and return absolute paths for Blender."""
    work = {
        (kind, asset)
        for context in contexts
        for kind, fields in (("model", ("subjects", "props", "details", "backdrops", "vegetation", "litter")),
                             ("surface", ("surfaces", "walls")), ("light", ("lights",)))
        for field in fields
        for asset in CONTEXTS[context].get(field, ())
    }
    print(f"Preparing {len(work)} Poly Haven models, materials, and lights", file=out, flush=True)
    lock = Lock()
    done = 0

    def prepare(item):
        nonlocal done
        kind, name = item
        try:
            files = _fetch_asset(cache, kind, name)
        except (KeyError, OSError, RuntimeError, requests.RequestException) as exc:
            raise RuntimeError(f"Could not prepare Poly Haven {kind} {name}: {exc}") from exc
        with lock:
            done += 1
            if done % 12 == 0 or done == len(work):
                print(f"Poly Haven inputs ready {done}/{len(work)}", file=out, flush=True)
        return name, files

    with ThreadPoolExecutor(max_workers=5) as pool:
        return dict(pool.map(prepare, sorted(work)))
