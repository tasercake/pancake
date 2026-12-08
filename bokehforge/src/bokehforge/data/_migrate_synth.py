"""Move earlier generated stacks and pending renders into Bokehforge Synth."""

import argparse
import json
from pathlib import Path

from ._config import DEFAULT_CONFIG, data_root, read_config
from ._files import safe_path
from ._synth import DATASET_SYNTH, SYNTH_MIGRATE_COMMAND, SYNTH_NAME
from ._synth_models import AUTHORED_MODEL_PREFIX
from .download import save_json
from .layout import METADATA, exclusive

_LEGACY_DATASET_ID = "procedural"
_LEGACY_MODEL_PREFIX = f"{_LEGACY_DATASET_ID}:"


def legacy_synth_path(root):
    return root / "raw" / _LEGACY_DATASET_ID


def seeded_asset_order(name):
    """Keep model positions in seeded draws compatible with earlier catalogs."""
    if name.startswith(AUTHORED_MODEL_PREFIX):
        return _LEGACY_MODEL_PREFIX + name.removeprefix(AUTHORED_MODEL_PREFIX)
    return name


def _rename_models(value):
    if isinstance(value, dict):
        return {key: _rename_models(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_rename_models(item) for item in value]
    if isinstance(value, str) and value.startswith(_LEGACY_MODEL_PREFIX):
        return AUTHORED_MODEL_PREFIX + value.removeprefix(_LEGACY_MODEL_PREFIX)
    return value


def _read_metadata(base, path):
    return json.loads(safe_path(base, path.relative_to(base).as_posix()).read_text(encoding="utf-8"))


def migrate(root):
    legacy = legacy_synth_path(root)
    target = legacy.with_name(DATASET_SYNTH)
    if not legacy.exists() and not legacy.is_symlink():
        message = f"{SYNTH_NAME} is already in {target}" if target.is_dir() else f"No earlier generated stacks in {root}"
        print(message)
        return 0
    with exclusive(root / METADATA / "locks", "data.lock"):
        if not legacy.exists() and target.is_dir():
            print(f"{SYNTH_NAME} is already in {target}")
            return 0
        if legacy.is_symlink() or not legacy.is_dir():
            raise ValueError(f"Expected a dataset directory at {legacy}")
        if target.exists() or target.is_symlink():
            raise FileExistsError(f"Both dataset directories exist. Move {target} aside before migrating {legacy}.")

        manifest_path = legacy / "download-manifest.json"
        updates = {}
        count = 0
        if manifest_path.exists():
            manifest = _read_metadata(legacy, manifest_path)
            if manifest.get("id") not in {_LEGACY_DATASET_ID, DATASET_SYNTH} or manifest.get("provider") != "generated":
                raise ValueError(f"Expected a generated dataset manifest at {manifest_path}")
            policy = next(item for item in read_config(DEFAULT_CONFIG)["datasets"] if item["id"] == DATASET_SYNTH)
            count = len(manifest["scenes"])
            updates[manifest_path] = _rename_models(manifest) | {
                key: policy[key] for key in ("id", "name", "evaluation_domain")
            }
        for path in legacy.glob("scene-*/generation-request.json"):
            updates[path] = _rename_models(_read_metadata(legacy, path))
        work = root / METADATA / "work"
        for filename in ("request.json", "rendered.json"):
            for path in work.glob(f"scene-*/{filename}"):
                updates[path] = _rename_models(_read_metadata(work, path))

        # Each metadata replacement and the final move are atomic. A retry can
        # finish the move even if the manifest already has the new dataset ID.
        for path, value in updates.items():
            save_json(path, value)
        legacy.rename(target)
    print(f"Migrated {count} published stack(s) to {SYNTH_NAME} in {target}")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(prog=SYNTH_MIGRATE_COMMAND, description=__doc__)
    parser.add_argument("--root", type=Path, help="Dataset directory (default: the shared BokehForge data location)")
    args = parser.parse_args(argv)
    return migrate(args.root.expanduser().resolve() if args.root is not None else data_root())
