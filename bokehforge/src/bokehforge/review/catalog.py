"""Keep verified Stackroom scene indexes in the local review store."""

from contextlib import suppress
from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
from tempfile import NamedTemporaryFile

from ..data._canonical import RETIRED_LAYOUTS, runtime_recipe
from ..data._config import DEFAULT_CONFIG, read_config
from ..data._files import safe_path
from ..data._synth import SYNTH_GENERATE_COMMAND
from ..data.layout import local_source
from ..data.lazy import (
    _Asset, _file_stamp, _LOADER_SHA256, _Original, Frame, FrameDecoder, Scene, SceneCatalog,
)

INDEX_DIRECTORY = "scene-index-v1"


@dataclass(frozen=True)
class LocalSource:
    raw: Path
    name: str
    snapshot: dict
    policy: dict
    inputs: dict[Path, tuple[int, ...] | None]

    def check(self):
        for path, stamp in self.inputs.items():
            if _file_stamp(path) != stamp:
                raise ValueError(f"Dataset configuration changed while opening {self.name}: {path}")


def local_sources(args, progress):
    config = Path(args.config or DEFAULT_CONFIG)
    # Read a stamp before each metadata file so a concurrent replacement
    # cannot cache a catalog built from a different snapshot.
    config_stamp = _file_stamp(config) if config.is_file() else None
    configured = read_config(config)["datasets"]
    policies = {source["id"]: source for source in configured if source.get("layout") not in RETIRED_LAYOUTS}
    selected = set(args.dataset or policies)
    if selected - policies.keys():
        raise ValueError(f"Unknown dataset IDs: {sorted(selected - policies.keys())}")
    inputs = {config: config_stamp}
    locked = {}
    if args.lock is not None and args.lock.is_file():
        inputs[args.lock] = _file_stamp(args.lock)
        locked = {source["id"]: source for source in json.loads(args.lock.read_text())["datasets"]}

    raw_root = args.root.resolve() / "raw"
    present, missing, errors = {}, {}, {}
    for dataset_id in sorted(selected):
        policy = policies[dataset_id]
        if policy.get("provider") == "disabled":
            continue
        progress("checking", dataset=dataset_id)
        try:
            raw = safe_path(raw_root, dataset_id)
            manifest = raw / "download-manifest.json"
            source_inputs = inputs.copy()
            source = locked.get(dataset_id, {})
            if args.lock is None and manifest.is_file():
                source_inputs[manifest] = _file_stamp(manifest)
                source = json.loads(manifest.read_text())
            if source.get("status") == "disabled":
                continue
            pins = policy if config == DEFAULT_CONFIG and args.lock is None else None
            if local_source(args.root, dataset_id, snapshot=source, pins=pins):
                name = source.get("name") or policy.get("name") or dataset_id
                present[dataset_id] = LocalSource(raw, name, source, policy, source_inputs)
            elif policy.get("provider") != "generated":
                missing[dataset_id] = policy.get("name") or dataset_id
            elif args.dataset:
                errors[dataset_id] = (f"{policy.get('name', dataset_id)} is missing or incomplete in {args.root}. "
                                      f"Run '{SYNTH_GENERATE_COMMAND}' first.")
        except (AttributeError, OSError, KeyError, TypeError, ValueError) as exc:
            errors[dataset_id] = str(exc)
    return present, missing, errors


class SceneIndex:
    """The scene and frame lookups Stackroom needs for an indexed dataset or workspace."""

    def __init__(self, scenes, frames):
        self._scenes = scenes
        self._frames = frames
        self.scene_ids = tuple(scenes)
        self.decoder = FrameDecoder()

    @classmethod
    def combine(cls, catalogs):
        scenes, frames = {}, {}
        for dataset_id in sorted(catalogs):
            catalog = catalogs[dataset_id]
            for scene_id in catalog.scene_ids:
                scene = catalog.scene(scene_id)
                scenes[scene_id] = scene
                for frame_id in (*scene.frame_ids, *scene.reference_ids):
                    frames[frame_id] = catalog.frame(frame_id)
        return cls(scenes, frames)

    def scene(self, scene_id):
        return self._scenes[scene_id]

    def frame(self, frame_id):
        return self._frames[frame_id]

    def decode(self, frame_id, *, output="array"):
        return self.decoder.decode(self.frame(frame_id), output=output)


class CachedIndex:
    def __init__(self, store, source):
        self.source = source
        self.assets = {}
        for item in source.snapshot["files"]:
            relative = item["path"]
            path = safe_path(source.raw, relative)
            self.assets[relative] = _Asset(path, item.get("sha256"), _file_stamp(path))
        self.path = store / INDEX_DIRECTORY / (sha256(str(source.raw).encode()).hexdigest() + ".index")
        _, runtime = runtime_recipe({}, loader_sha256=_LOADER_SHA256)
        stamp = {name: asset.stamp for name, asset in self.assets.items()}
        identity = [str(source.raw), source.snapshot, source.policy, runtime, stamp]
        self.identity = sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()

    def load(self):
        self.source.check()
        try:
            # The first line checks the serialized index itself. The identity
            # inside it checks the verified inputs and the loader's runtime.
            with self.path.open("rb") as stream:
                checksum = stream.readline(65).rstrip(b"\n")
                payload = stream.read()
            if sha256(payload).hexdigest().encode() != checksum:
                return None
            saved = json.loads(payload)
            if saved["identity"] != self.identity:
                return None
            scenes = {row["id"]: Scene(row["id"], tuple(row["frame_ids"]), tuple(row["reference_ids"]),
                                       row["metadata"]) for row in saved["scenes"]}
            frames = {}
            for row in saved["frames"]:
                original = row["_original"]
                asset = self.assets[original["asset"]]
                frames[row["id"]] = Frame(**{**row, "_original": _Original(**{**original, "asset": asset})})
        except (OSError, KeyError, TypeError, ValueError):
            return None
        self._check_sources()
        return SceneIndex(scenes, frames)

    def build(self, args, progress):
        catalog = SceneCatalog(args.root, datasets=(self.source.snapshot["id"],), config=args.config, lock=args.lock,
                               progress=progress)
        self._check_sources()
        self._save(catalog)
        return catalog

    def _check_sources(self):
        self.source.check()
        for asset in self.assets.values():
            asset.check()

    def _save(self, catalog):
        files = {asset.path: name for name, asset in self.assets.items()}
        scenes = [catalog.scene(scene_id) for scene_id in catalog.scene_ids]
        frames = []
        for scene in scenes:
            for frame_id in (*scene.frame_ids, *scene.reference_ids):
                frame = catalog.frame(frame_id)
                original = frame._original
                frames.append({**vars(frame), "_original": {**vars(original), "asset": files[original.asset.path]}})
        payload = json.dumps({"identity": self.identity, "scenes": [vars(scene) for scene in scenes], "frames": frames},
                             separators=(",", ":")).encode()
        temporary = None
        try:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            with NamedTemporaryFile(dir=self.path.parent, suffix=".tmp", delete=False) as stream:
                temporary = Path(stream.name)
                stream.write(sha256(payload).hexdigest().encode() + b"\n")
                stream.write(payload)
            temporary.replace(self.path)
        except OSError:
            # The index is optional when the review store cannot cache it.
            pass
        finally:
            if temporary is not None:
                with suppress(OSError):
                    temporary.unlink(missing_ok=True)
