"""Select compatible scene ingredients and fetch the assets Blender will use."""

from concurrent.futures import ThreadPoolExecutor, as_completed
import json
from pathlib import Path
from random import Random
from shutil import copyfileobj
from zipfile import ZipFile

import requests

from ._asset_packs import load_packs, prepare_pack_assets
from ._files import safe_path
from .download import acquire, save_json, session
from ._synth import SYNTH_NAME
from ._synth_models import (
    AUTHORED_MODEL_PREFIX, NATURE_TYPES, PHOTO_MACRO_TYPES, SPECIMENS as MEASURED_SPECIMENS,
    seeded_asset_order, specimen_names,
)

DIRECTORY = Path(__file__).parent
CONTEXTS = json.loads((DIRECTORY / "photographic_assets.json").read_text(encoding="utf-8"))
SPECIMENS = json.loads((DIRECTORY / "photographic_subjects.json").read_text(encoding="utf-8"))
POLY_HAVEN = "https://api.polyhaven.com"
MODEL_FIELDS = ("props", "details", "backdrops", "vegetation", "litter", "wall_decor")
DETAILED_EXPORTS = {
    "model": {"classic_laptop", "lambis_shell", "moon_rock_01", "moon_rock_02", "moon_rock_05", "moon_rock_06"},
    "surface": {"denim_fabric_05", "denim_fabric_06", "fabric_pattern_05", "fabric_pattern_07"},
}
BACKDROP_TREES = {"pine_sapling_small", "fir_sapling", "jacaranda_tree"}
EXPORT_LEVELS = ("1k", "2k", "4k", "8k")
NATIVE_MODELS = {
    "wine_bottles_01", "magnifying_glass_01", "circuit_board", "brass_candleholders", "celandine_01", "fern_02",
    "anthurium_botany_01", "calathea_orbifolia_01", "grass_bermuda_01", "grass_medium_01", "grass_medium_02",
    "dandelion_01", "moss_01", "hanging_picture_frame_01", "hanging_picture_frame_02", "hanging_picture_frame_03",
} | BACKDROP_TREES


def _client():
    client = session()
    client.headers["User-Agent"] = f"{SYNTH_NAME} (https://github.com/bureauofmissingtools/pancake)"
    return client


def _catalogs(cache):
    catalogs = {}
    with _client() as client:
        for kind, asset_type in (("model", "models"), ("surface", "textures"), ("light", "hdris")):
            index = cache / f"polyhaven-{asset_type}.json"
            if not index.is_file():
                response = client.get(f"{POLY_HAVEN}/assets", params={"t": asset_type}, timeout=(15, 45))
                response.raise_for_status()
                save_json(index, response.json())
            catalogs[kind] = json.loads(index.read_text())
    return catalogs


def _candidates(style, field, catalog):
    prefixes = tuple(style.get("discover", {}).get(field, ()))
    discovered = {name for name, entry in catalog.items()
                  if entry.get("category", "").startswith(prefixes)
                  and min(entry.get("max_resolution", (0, 0))) >= 2048}
    return sorted(set(style.get(field, ())) | discovered, key=seeded_asset_order)


def _select(spec, catalogs):
    """Resolve a seed to a subject, a compatible palette and a bounded prop pool."""
    rng = Random(f"BokehForge scene ingredients {spec['seed']} {spec['scenario']}")
    base = CONTEXTS[spec["scenario"]]
    theme = rng.choice(base.get("themes", ({},)))
    style = {**base, **theme}
    models, materials, lighting = (catalogs[kind] for kind in ("model", "surface", "light"))
    subject = rng.choice(_candidates(style, "subjects", models))
    surfaces = _candidates(style, "surfaces", materials)
    surface = rng.choice(surfaces)
    # Large aerial scans lose their scale and detail on specimen supports.
    support = "woodland ground" if style.get("stage") == "woodland" else None
    if spec["scenario"] == "detail-macro":
        support = "macro support"
    if support:
        sizes_mm = {name: max(materials.get(name, {}).get("dimensions") or (), default=0) for name in surfaces}
        if sizes_mm[surface] > 4000:
            nearby = [name for name, size in sizes_mm.items() if 0 < size <= 4000]
            if nearby:
                surface = Random(f"BokehForge {support} {spec['seed']}").choice(nearby)
    light = rng.choice(_candidates(style, "lights", lighting))
    props = next((group["props"] for group in style.get("prop_groups", ()) if subject in group["subjects"]), None)
    if props is None:
        props = _candidates(style, "props", models)
    props = sorted(set(props) - {subject}, key=seeded_asset_order)
    selected = {name: list(style.get(name, ())) for name in MODEL_FIELDS if name != "props"}
    selected["props"] = rng.sample(props, min(len(props), style.get("prop_pool", 7)))
    if selected["backdrops"]:
        group = selected["backdrops"]
        selected["backdrops"] = rng.sample(group, min(len(group), 2))
    if style["space"] == "room":
        room_rng = Random(f"BokehForge room furnishings {spec['seed']}")
        for prefix in ("side_table_", "potted_plant_"):
            compatible = [name for name in props if name.startswith(prefix)]
            if all(not name.startswith(prefix) for name in selected["props"]):
                selected["props"].append(room_rng.choice(compatible))
        selected["wall_decor"] = [room_rng.choice(selected["wall_decor"])]
        if "sofa" in subject:
            selected["details"].append("throw_pillows_01")
    foregrounds = style.get("foreground_surfaces", {}).get(surface, ())
    return {
        **selected, "subject": subject, "surface": surface, "light": light,
        "foreground": rng.choice(foregrounds) if foregrounds else None,
        "wall": rng.choice(style["walls"]) if style["space"] == "room" else None,
        "fabric": rng.choice(_candidates(style, "fabrics", materials)) if "fabrics" in style else None,
        "space": style["space"], "cameras": style["cameras"], "stage": style.get("stage"),
        "cluster": style.get("cluster", False),
        "theme": style.get("theme", spec["scenario"]),
    }


def _resolution(data, quality):
    for resolution in reversed(EXPORT_LEVELS[:EXPORT_LEVELS.index(quality) + 1]):
        if resolution in data:
            return data[resolution]
    raise ValueError(f"No supported export at {quality} or below")


def _exports(metadata, kind, name, quality):
    if kind == "model":
        # Some glTF exports refer to JPEG base color despite declaring alpha.
        # The native exports keep separate masks and the original shaders.
        has_mask = any(key.casefold() in {"alpha", "opacity"} for key in metadata)
        native = name in NATIVE_MODELS or (has_mask and "blend" in metadata)
        fmt = "blend" if native or "gltf" not in metadata else "gltf"
        export = _resolution(metadata[fmt], quality)[fmt]
        filename = Path(export["url"]).name
        return {"asset": filename}, {filename: export, **export.get("include", {})}
    if kind == "light":
        formats = _resolution(metadata["hdri"], quality)
        export = formats["exr"]
        filename = Path(export["url"]).name
        return {"asset": filename}, {filename: export}

    paths, files = {}, {}
    color = "Diffuse" if "Diffuse" in metadata else next((key for key in sorted(metadata) if key.startswith("col_")),
                                                        "Diffuse")
    channels = (("color", color), ("normal", "nor_gl"), ("roughness", "Rough"), ("height", "Displacement"))
    for role, key in channels:
        if key not in metadata and role == "height":
            continue
        formats = _resolution(metadata[key], quality)
        if role == "height":
            export = formats.get("png") or formats.get("exr") or formats["jpg"]
        else:
            export = formats.get("jpg") or formats.get("png") or formats["exr"]
        filename = Path(export["url"]).name
        paths[role] = filename
        files[filename] = export
    return paths, files


def _index(directory):
    index = directory / "files.json"
    if index.is_file():
        cached = json.loads(index.read_text())
        if all((file := safe_path(directory, path)).is_file() and file.stat().st_size == size
               for path, size in cached["sizes"].items()):
            return {role: str(safe_path(directory, path)) for role, path in cached["paths"].items()}


def _usable_model(name, path):
    if Path(path).suffix != ".gltf":
        return True
    if name in NATIVE_MODELS:
        return False
    scene = json.loads(Path(path).read_text())
    for material in scene.get("materials", ()):
        color = material.get("pbrMetallicRoughness", {}).get("baseColorTexture")
        if not color or material.get("alphaMode", "OPAQUE") == "OPAQUE":
            continue
        source = scene["textures"][color["index"]].get("source")
        if source is not None and scene["images"][source].get("mimeType") == "image/jpeg":
            return False
    return True


def _fetch_asset(cache, kind, name, quality):
    specimen = SPECIMENS.get(name)
    details = specimen.get("detail_files", {}) if specimen else {}
    directory = cache / kind / name / (quality if kind != "light" and specimen is None else "original")
    directories = [directory]
    if kind == "light" or (kind == "model" and specimen is None and quality == "2k"):
        directories.append(directory.parent)
    for candidate in directories:
        cached = _index(candidate)
        if cached and details.keys() <= cached.keys() and (kind != "model" or _usable_model(name, cached["asset"])):
            return cached
    with _client() as client:
        if specimen:
            filename = Path(specimen["url"]).name
            paths = {"asset": filename, **{role: pin["path"] for role, pin in details.items()}}
            files = {filename: specimen, **{pin["path"]: pin for pin in details.values()}}
        else:
            response = client.get(f"{POLY_HAVEN}/files/{name}", timeout=(15, 45))
            response.raise_for_status()
            paths, files = _exports(response.json(), kind, name, quality)
        for relative, file in files.items():
            acquire(client, safe_path(directory, relative), {**file, "path": relative}, 0, 3)
    save_json(directory / "files.json", {"paths": paths, "sizes": {p: f["size"] for p, f in files.items()}})
    return {role: str(safe_path(directory, path)) for role, path in paths.items()}


def _prepare_measured(client, cache, record):
    target = cache / "measured" / record["sha256"] / record["path"]
    acquire(client, target, record, 0, 3)
    resolved = {**record, "asset": str(target)}
    if "maps" in record:
        with ZipFile(target) as package:
            for role, name in record["maps"].items():
                path = safe_path(target.parent, name)
                if not path.is_file():
                    pending = path.with_suffix(".tmp")
                    with package.open(name) as member, pending.open("wb") as output:
                        copyfileobj(member, output)
                    pending.replace(path)
                resolved[role] = str(path)
    return resolved


def restore_pack_assets(cache, records, expected):
    """Resolve the same sources again when resuming an unfinished render."""
    return prepare_pack_assets(cache, records, _client, expected=expected)


def prepare_assets(cache, scenes, width, out):
    photo_specs = {
        scene: spec for scene, spec in scenes.items()
        if (spec["scenario"] not in NATURE_TYPES
            or (spec.get("asset_pack") or {}).get("assembler") == "catalog")
        and "photographic-scene" not in (spec.get("asset_pack") or {}).get("ingredients", {})
    }
    catalogs = _catalogs(cache) if photo_specs else {}
    styles = {scene: _select(spec, catalogs) for scene, spec in photo_specs.items()}
    measured, packed = {}, {}
    for scene, spec in scenes.items():
        selection = spec.get("asset_pack")
        if scene in photo_specs and selection:
            style = styles[scene]
            style["ingredients"] = selection["ingredients"]
            if selection.get("assembler") == "catalog":
                style["assembler"] = "catalog"
            if feather := selection["ingredients"].get("feather-mesh"):
                style["subject"] = feather
            packed.update(selection["assets"])
        if scene not in photo_specs:
            names = specimen_names(spec["scenario"], spec["seed"])
            styles[scene] = {"specimens": names}
            if selection is None:
                selection = load_packs().select(spec["scenario"], spec["seed"], width)
            if selection:
                ingredients = selection["ingredients"]
                if (spec["scenario"] == "insects" and "mounted-insect" in ingredients
                        or spec["scenario"] == "fungi" and {"macro-bark-support", "woodland-bark"} & ingredients.keys()
                        or "captured-fly" in ingredients or "photographic-scene" in ingredients):
                    names = ()
                styles[scene] = {"specimens": names, "ingredients": ingredients}
                packed.update(selection["assets"])
            for name in names:
                measured[name] = MEASURED_SPECIMENS[name]
    work, close_surfaces, close_models = set(), set(), set()
    for scene, spec in photo_specs.items():
        style = styles[scene]
        models = [style["subject"], *(name for field in MODEL_FIELDS for name in style[field])]
        materials = {style[key] for key in ("surface", "foreground", "wall", "fabric")} - {None}
        work.update(("model", name) for name in models
                    if name not in packed and not name.startswith(AUTHORED_MODEL_PREFIX))
        work.update(("surface", name) for name in materials)
        work.add(("light", style["light"]))
        if spec["scenario"] in PHOTO_MACRO_TYPES:
            close_surfaces.update(materials)
            close_models.add(style["subject"])

    quality = "4k" if width >= 1920 else "2k"
    if work or measured or packed:
        print(f"Preparing {len(work) + len(measured) + len(packed)} models, materials, and lights", file=out, flush=True)

    def prepare(kind, name):
        asset_quality = quality
        if kind == "light":
            asset_quality = "4k"
        elif kind == "surface" and name in close_surfaces:
            asset_quality = "8k" if width >= 1920 else "4k"
        elif kind == "model" and name in close_models:
            asset_quality = "8k" if width >= 1920 and name in DETAILED_EXPORTS["model"] else "4k"
        elif kind == "model" and name in BACKDROP_TREES:
            asset_quality = "2k"
        elif width >= 3840 and name in DETAILED_EXPORTS.get(kind, ()):
            asset_quality = "8k"
        try:
            files = _fetch_asset(cache, kind, name, asset_quality)
        except (KeyError, OSError, RuntimeError, ValueError, requests.RequestException) as exc:
            raise RuntimeError(f"Could not prepare {kind} {name}: {exc}") from exc
        if name in SPECIMENS:
            files.update({key: value for key, value in SPECIMENS[name].items() if key not in {"url", "size", "sha256"}})
        else:
            metadata = catalogs[kind].get(name, {})
            files["source"] = f"https://polyhaven.com/a/{name}"
            files["category"] = metadata.get("category", "")
            dimensions = (metadata.get("dimensions") or [])[:2]
            if kind == "surface" and len(dimensions) == 2 and min(dimensions) > 0:
                files["tile_m"] = [mm / 1000 for mm in dimensions]
        return name, files

    paths = prepare_pack_assets(cache, packed, _client) if packed else {}
    if measured:
        with _client() as client:
            for name, record in measured.items():
                paths[name] = _prepare_measured(client, cache, record)
    with ThreadPoolExecutor(max_workers=5) as pool:
        jobs = [pool.submit(prepare, *item) for item in sorted(work)]
        for i, job in enumerate(as_completed(jobs), 1):
            name, files = job.result()
            paths[name] = files
            if i % 12 == 0 or i == len(jobs):
                print(f"Assets ready {i}/{len(jobs)}", file=out, flush=True)
    return styles, paths
