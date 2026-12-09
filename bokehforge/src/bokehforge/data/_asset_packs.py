"""Versioned, seed-selected ingredients for Bokehforge Synth's nature scenes."""

from contextlib import ExitStack
from dataclasses import dataclass
from functools import lru_cache
from hashlib import sha256
import json
from pathlib import Path, PurePosixPath
from random import Random
import re
import shutil
from stat import S_ISREG
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from ._files import digest, safe_path
from ._synth_models import CAPTURE_DEPTH_EDGE, PHOTO_CAPTURE_REVISION, extreme_subject
from .download import acquire, save_json

DIRECTORY = Path(__file__).with_name("asset_packs")
VERSION = 1
NATURE_CAPTURE_REVISION = 2
ARTHROPOD_CAPTURE_REVISION = 4
RECONSTRUCTED_CAPTURE_REVISION = 1
CATALOG_SCENES = frozenset({"field-macro", "fungi", "insects"})
CAPTURE_ROLES = {
    "field-macro": "photographic-plant",
    "fungi": "photographic-fungus",
    "insects": "photographic-arthropod",
    "feathers": "photographic-feather",
}
SCENE_ROLES = {
    "field-macro": (("field-plant",), ("meadow-ground",)),
    "fungi": (("woodland-ground",), ("fungus-hero", "fungus-form")),
    "insects": (("mounted-insect",),),
    "extreme-macro": (),
    "feathers": (("feather-scan", "feather-mesh"),),
}
SUPPORT_ROLES = {
    "fungi": (("macro-bark-support", 80), ("woodland-bark", 12), (None, 8)),
    "insects": ((None, 40), ("woodland-bark", 26), ("macro-wood-support", 12), ("studio-surface", 22)),
    "extreme-macro": (("studio-surface", 67), ("aggregate-surface", 20), ("rock-surface", 13)),
}
NEAR_SURFACES = {"macro-bark-support", "woodland-bark", "macro-wood-support",
                 "studio-surface", "aggregate-surface", "rock-surface"}
CHECKSUMS = {"sha256": 64, "md5": 32}


def _identity(value):
    payload = json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)
    return sha256(payload.encode()).hexdigest()


@dataclass(frozen=True)
class AssetPacks:
    records: dict
    roles: dict

    def select(self, scenario, seed, width=3840, *, macro_source="authored"):
        """Draw one ingredient from each available role group."""
        if scenario == "extreme-macro":
            capture_role = "photographic-wing" if extreme_subject(seed) == "wing-scales" else "photographic-eye"
        else:
            capture_role = CAPTURE_ROLES.get(scenario)
        captures = self.roles.get(capture_role, ())
        native = self.roles.get("captured-fly", ()) if capture_role == "photographic-eye" else ()
        if macro_source not in {"auto", "authored"} and macro_source not in captures and macro_source not in native:
            raise ValueError(f"Macro source {macro_source!r} is unavailable for {scenario}")
        if macro_source == "auto":
            modes = [(("authored",), 12), (captures, 85), (native, 3)]
            if scenario in CATALOG_SCENES:
                modes.append((("catalog",), 3))
            banks, weights = zip(*((names, weight) for names, weight in modes if names))
            mode_rng = Random(f"BokehForge macro renderer {VERSION} {scenario} {seed}")
            bank, = mode_rng.choices(banks, weights)
            rng = Random(f"BokehForge photographic scene {VERSION} {scenario} {seed}")
            macro_source = rng.choice(bank)
        if macro_source == "catalog":
            selection = {"version": VERSION, "capture_revision": PHOTO_CAPTURE_REVISION,
                         "assembler": "catalog", "ingredients": {}, "assets": {}}
            return {**selection, "identity": _identity(selection)}
        if macro_source in captures:
            from ._asset_refinement import REFINEMENT_REVISION

            record = self.records[macro_source]
            frame_width, frame_height = record["framing_px"]
            texture_edge = max(width, round(width * frame_height / frame_width))
            if texture_edge > CAPTURE_DEPTH_EDGE:
                record = {**record, "preparation": {**record["preparation"], "texture_edge": texture_edge}}
            selection = {"version": VERSION, "capture_revision": RECONSTRUCTED_CAPTURE_REVISION,
                         "refinement_revision": REFINEMENT_REVISION,
                         "ingredients": {"photographic-scene": macro_source},
                         "assets": {macro_source: record}}
            return {**selection, "identity": _identity(selection)}
        ingredients, substitutions = {}, {}
        for options in SCENE_ROLES.get(scenario, ()):
            choices = self.roles.get(options[0], ())
            if len(options) > 1:
                choices = sorted({name for role in options for name in self.roles.get(role, ())})
            if choices:
                rng = Random(f"BokehForge asset packs {VERSION} {scenario} {options[0]} {seed}")
                name = rng.choice(choices)
                role = next(role for role in options if role in self.records[name]["roles"])
                replacement = self.records[name].get("render_substitute", name)
                ingredients[role] = replacement
                if replacement != name:
                    substitutions[role] = {"source": name, "rendered": replacement}
        supports = SUPPORT_ROLES.get(scenario, ())
        if scenario == "insects" and "mounted-insect" not in ingredients:
            supports = ()
        available = [(role, weight) for role, weight in supports if role is None or role in self.roles]
        if available:
            roles, weights = zip(*available)
            rng = Random(f"BokehForge {scenario} support mode {VERSION} {seed}")
            role = rng.choices(roles, weights=weights)[0]
            if role is not None:
                rng = Random(f"BokehForge asset packs {VERSION} {scenario} {role} {seed}")
                ingredients[role] = rng.choice(self.roles[role])
        insect = self.records.get(ingredients.get("mounted-insect"), {})
        if insect.get("mount", {}).get("perch") == "flower" and not (ingredients.keys() & NEAR_SURFACES):
            petals = self.roles.get("insect-flower-petals", ())
            if petals:
                rng = Random(f"BokehForge petal atlas {VERSION} {seed}")
                ingredients["insect-flower-petals"] = rng.choice(petals)
        if macro_source in native:
            ingredients["captured-fly"] = macro_source
        if capture_role == "photographic-wing":
            cuticles = self.roles.get("wing-cuticle", ())
            if cuticles:
                rng = Random(f"BokehForge measured wing cuticle {VERSION} {seed}")
                ingredients["wing-cuticle"] = rng.choice(cuticles)
        habitat = {
            "field-macro": "meadow",
            "fungi": "woodland",
            "extreme-macro": "studio",
            "insects": ("woodland" if {"woodland-bark", "macro-wood-support"} & ingredients.keys() else
                        "meadow" if "mounted-insect" in ingredients and "studio-surface" not in ingredients else
                        "studio"),
        }.get(scenario)
        environment_role = f"{habitat}-hdri"
        if environment_role in self.roles:
            rng = Random(f"BokehForge asset packs {VERSION} {scenario} {environment_role} {seed}")
            ingredients[environment_role] = rng.choice(self.roles[environment_role])
        if not ingredients:
            return {}
        records = {name: _variant(self.records[name], width, role)
                   for role, name in sorted(ingredients.items(), key=lambda item: (item[0] in NEAR_SURFACES, item[0]))}
        selection = {"version": VERSION, "ingredients": ingredients, "assets": records}
        if substitutions:
            selection["substitutions"] = substitutions
        selection["capture_revision"] = (ARTHROPOD_CAPTURE_REVISION if scenario in {"insects", "extreme-macro"}
                                         else PHOTO_CAPTURE_REVISION if scenario == "feathers"
                                         else NATURE_CAPTURE_REVISION)
        if any(record.get("preparation") for record in records.values()):
            from ._asset_refinement import REFINEMENT_REVISION

            selection["preparation_revision"] = REFINEMENT_REVISION
        return {**selection, "identity": _identity(selection)}


def _variant(record, width, role):
    default = {key: value for key, value in record.items() if key != "variants"}
    variants = record.get("variants", {})
    if record["kind"] == "surface" and role in NEAR_SURFACES:
        if width >= 1920 and "8k" in variants:
            default = {**default, **_variant_fields(variants["8k"]), "variant": "8k"}
    elif width < 1920 and "2k" in variants:
        default = {**default, **_variant_fields(variants["2k"]), "variant": "2k"}
    if record["kind"] == "surface":
        files = default["files"]
        if "normal" in files and "height" in files and not default.get("preparation"):
            default["files"] = {name: pin for name, pin in files.items() if name != "height"}
    return default


def _variant_fields(fields):
    return fields if "files" in fields or "preparation" in fields else {"files": fields}


def _http_url(value):
    if not isinstance(value, str):
        return False
    url = urlsplit(value)
    return url.scheme == "https" and bool(url.hostname) and not url.username


def _validate_files(record):
    files = record.get("files", {})
    if not isinstance(files, dict):
        raise ValueError("files must map roles to source pins")
    if record["kind"] in {"mesh", "environment"} and "asset" not in files:
        raise ValueError(f"{record['kind']} assets require an asset file")
    if record["kind"] == "surface" and "color" not in files:
        raise ValueError("surface assets require a color file")
    paths = set()
    for role, pin in files.items():
        if not role or role in record or role in {"file_sha256", "prepared_sha256"}:
            raise ValueError(f"invalid file role {role!r}")
        path = pin.get("path")
        if (not isinstance(path, str) or not PurePosixPath(path).parts or PurePosixPath(path).as_posix() != path
                or PurePosixPath(path).is_absolute() or ".." in PurePosixPath(path).parts
                or ":" in path or "\\" in path or PurePosixPath(path).name.endswith(".part")):
            raise ValueError(f"unsafe file path {path!r}")
        if path.casefold() in paths:
            raise ValueError(f"duplicate file path {path}")
        paths.add(path.casefold())
        if not _http_url(pin.get("url")) or type(pin.get("size")) is not int or pin["size"] < 1:
            raise ValueError(f"{role} requires an HTTPS URL and exact positive size")
        for algorithm, length in CHECKSUMS.items():
            if pin.get(algorithm) is not None and not re.fullmatch(rf"[a-f0-9]{{{length}}}", pin[algorithm]):
                raise ValueError(f"{role} has an invalid {algorithm}")
        if not any(pin.get(algorithm) for algorithm in CHECKSUMS):
            revision = pin.get("revision") or record.get("revision")
            if not isinstance(revision, str) or not revision.strip():
                raise ValueError(f"{role} requires a checksum or immutable publisher revision")
        if "etag" in pin and (not isinstance(pin["etag"], str) or not pin["etag"].strip()):
            raise ValueError(f"{role} has an invalid ETag")


def _validate(record):
    name = record.get("id", "")
    if not re.fullmatch(r"[a-z0-9][a-z0-9_.-]*", name):
        raise ValueError(f"invalid asset ID {name!r}")
    if record.get("kind") not in {"mesh", "surface", "recipe", "environment"}:
        raise ValueError("kind must be mesh, surface, recipe or environment")
    if not _http_url(record.get("source")):
        raise ValueError("source must be an HTTPS URL")
    for field in ("license", "credit", "lineage"):
        if not isinstance(record.get(field), str) or not record[field].strip():
            raise ValueError(f"{field} must be a nonempty string")
    roles = record.get("roles")
    if not isinstance(roles, list) or not roles or any(not isinstance(role, str) or not role for role in roles):
        raise ValueError("roles must be a nonempty list of strings")
    if len(set(roles)) != len(roles):
        raise ValueError("roles may not be repeated")
    if record["kind"] == "recipe" and not record.get("recipe"):
        raise ValueError("recipe assets require a recipe")
    if record.get("format") == "rgbd-photograph":
        frame = record.get("framing_px")
        if not isinstance(frame, list) or len(frame) != 2 or any(type(n) is not int or n < 1 for n in frame):
            raise ValueError("Photographic assets require positive framing dimensions")
    _validate_files(record)
    for name, options in record.get("variants", {}).items():
        fields = _variant_fields(options)
        if name not in {"2k", "8k"} or set(fields) - {"files", "preparation"}:
            raise ValueError(f"unsupported asset variant {name}")
        _validate_files({**record, **fields})


@lru_cache
def load_packs(directory=DIRECTORY):
    """Read and index the shipped manifests without fetching any payloads."""
    records, roles = {}, {}
    for path in sorted(directory.glob("*.json")):
        pack = json.loads(path.read_text(encoding="utf-8"))
        if pack.get("version") != VERSION or not isinstance(pack.get("assets"), list):
            raise ValueError(f"Unsupported asset pack manifest: {path}")
        shared = pack.get("shared_files", {})
        for record in pack["assets"]:
            try:
                if shared:
                    record = {**record, "files": {**shared, **record.get("files", {})}}
                _validate(record)
                name = record["id"]
                if name in records:
                    raise ValueError(f"duplicate asset ID {name}")
            except (AttributeError, TypeError, ValueError) as exc:
                raise ValueError(f"{path}: {record.get('id', '<unknown>') if isinstance(record, dict) else record}: {exc}") from exc
            records[name] = record
            for role in record["roles"]:
                roles.setdefault(role, []).append(name)
    for name, record in records.items():
        if substitute := record.get("render_substitute"):
            target = records.get(substitute, {})
            if (target.get("kind") != record["kind"] or target.get("render_substitute")
                    or not set(record["roles"]).issubset(target.get("roles", ()))):
                raise ValueError(f"Invalid render substitute for {name}: {substitute}")
    return AssetPacks(records, {role: tuple(sorted(names)) for role, names in roles.items()})


def _stamp(path):
    try:
        stat = path.stat()
    except FileNotFoundError:
        return None
    if S_ISREG(stat.st_mode):
        return [stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns]


def _receipt(path):
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except (FileNotFoundError, ValueError):
        return {}
    return value if isinstance(value, dict) else {}


def _file_entry(path, pin, old, expected, client):
    if expected and pin.get("sha256") and expected != pin["sha256"]:
        raise ValueError(f"Recorded SHA-256 disagrees with the source lock for {pin['path']}")
    checksum = expected or pin.get("sha256") or old.get("sha256")
    if (expected is None and checksum and checksum == old.get("sha256")
            and old.get("stamp") is not None and _stamp(path) == old["stamp"]):
        return old
    request = dict(pin)
    if checksum:
        request["sha256"] = checksum
    acquire(client(), path, request, 0, 3)
    return {"sha256": request["sha256"], "stamp": _stamp(path)}


def _prepared(cache, asset, source, expected):
    from ._asset_refinement import REFINEMENT_REVISION, refine_asset

    inputs = _identity({"asset": asset, "file_sha256": source["file_sha256"]})
    destination = safe_path(cache, f"packs/prepared/v{REFINEMENT_REVISION}/{inputs}")
    receipt_path = destination / "refinement.json"
    receipt = _receipt(receipt_path)
    files = receipt.get("files", {})
    if receipt and all(info["stamp"] == _stamp(safe_path(destination, path)) for path, info in files.items()):
        if expected is None or (expected.keys() == files.keys()
                                and all(digest(safe_path(destination, path)) == checksum for path, checksum in expected.items())):
            return _apply_refinement(source, destination, receipt)

    destination.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix=".refinement-", dir=destination.parent) as temporary:
        staging = Path(temporary)
        refined = refine_asset(asset, source, staging)
        paths, metadata = {}, {}
        for key, value in refined.items():
            if key in source and source[key] == value:
                continue
            if isinstance(value, str) and Path(value).is_absolute():
                paths[key] = Path(value).relative_to(staging).as_posix()
            else:
                metadata[key] = value
        files = {file.relative_to(staging).as_posix(): {"stamp": _stamp(file), "sha256": digest(file)}
                 for file in sorted(staging.rglob("*")) if file.is_file()}
        receipt = {"paths": paths, "metadata": metadata, "files": files}
        save_json(staging / receipt_path.name, receipt)
        if destination.exists():
            shutil.rmtree(destination)
        staging.rename(destination)
    return _apply_refinement(source, destination, receipt)


def _apply_refinement(source, destination, receipt):
    paths = {role: str(safe_path(destination, path)) for role, path in receipt["paths"].items()}
    checksums = {path: info["sha256"] for path, info in receipt["files"].items()}
    return {**source, **receipt["metadata"], **paths, "prepared_sha256": checksums}


def _install_files(cache, pins, revision, pinned, open_client):
    if not pins:
        return {}, {}
    lock = _identity({"files": pins, "revision": revision})
    directory = safe_path(cache, f"packs/sources/{lock}")
    receipt_path = directory / "downloads.json"
    previous = _receipt(receipt_path)
    paths, checksums = {}, {}
    for role, pin in sorted(pins.items()):
        path = safe_path(directory / "source", pin["path"])
        old = previous.get(role, {})
        entry = _file_entry(path, pin, old, pinned.get(role), open_client)
        if entry != old:
            previous[role] = entry
            save_json(receipt_path, previous)
        paths[role] = str(path)
        checksums[role] = entry["sha256"]
    return paths, checksums


def prepare_pack_assets(cache, records, client_factory, *, expected=None):
    """Install only selected locked bundles and return file paths plus provenance."""
    cache = cache.resolve()
    expected = expected or {}
    assets = {}
    with ExitStack() as stack:
        client = None

        def open_client():
            nonlocal client
            if client is None:
                client = stack.enter_context(client_factory())
            return client

        for name, record in sorted(records.items()):
            files = record.get("files", {})
            preparation = record.get("preparation") or {}
            upscale = preparation.get("color_upscale")
            dependencies = set()
            if upscale:
                dependencies.update((upscale.get("weights_role", "model"), upscale.get("config_role", "model_config")))
            if preparation.get("photo_depth"):
                dependencies.update(("depth_config", "depth_processor", "depth_weights"))
            pinned = expected.get(name, {})
            paths, checksums = _install_files(cache, {role: pin for role, pin in files.items() if role not in dependencies},
                                              record.get("revision"), pinned.get("file_sha256", {}), open_client)
            # Separate the checkpoint and config so materials can share their install.
            for role in sorted(dependencies):
                pin = files[role]
                revision = None if any(pin.get(algorithm) for algorithm in CHECKSUMS) else record.get("revision")
                path, checksum = _install_files(cache, {role: pin}, revision,
                                                pinned.get("file_sha256", {}), open_client)
                paths.update(path)
                checksums.update(checksum)
            resolved = {**record, **paths, "file_sha256": checksums}
            if record.get("preparation"):
                resolved = _prepared(cache, record, resolved, pinned.get("prepared_sha256"))
                if "prepared_sha256" in pinned and resolved["prepared_sha256"] != pinned["prepared_sha256"]:
                    raise RuntimeError(f"Prepared files changed for asset {name}")
            assets[name] = resolved
    return assets
