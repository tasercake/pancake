"""One-time conversion of Stackroom evaluations and ratings to Synth scene IDs."""

from contextlib import closing, contextmanager
from dataclasses import replace
from hashlib import sha256
import json
import sqlite3
from types import SimpleNamespace

from ..review.images import output_identity
from ..review.runs import compatible_scene_fingerprints, scene_fingerprint
from ._files import safe_path
from ._migrate_synth import _LEGACY_DATASET_ID
from ._synth import DATASET_SYNTH, SYNTH_NAME
from .download import save_json
from .lazy import SceneCatalog

_OLD = _LEGACY_DATASET_ID + "/"
_NEW = DATASET_SYNTH + "/"
_LEGACY_DOMAIN = "synthetic_procedural"
_ARTIFACTS = ("images", "results", "logs", "scores", "score-explanations")


def _scene_id(value):
    if isinstance(value, str) and value.startswith(_OLD):
        return _NEW + value.removeprefix(_OLD)
    return value


def _relative_path(value):
    parts = value.split("/")
    if len(parts) >= 4 and parts[-2] == _LEGACY_DATASET_ID and parts[-3] in _ARTIFACTS:
        parts[-2] = DATASET_SYNTH
    return "/".join(parts)


def _metadata(document):
    changed = dict(document)
    for key in ("scene_id", "reference_id", "current_scene"):
        if key in document:
            changed[key] = _scene_id(document[key])
    if "scene_ids" in document:
        changed["scene_ids"] = list(dict.fromkeys(map(_scene_id, document["scene_ids"])))
    for key in ("image", "log", "score_explanation_path"):
        if isinstance(document.get(key), str):
            changed[key] = _relative_path(document[key])
    scope = document.get("scope")
    if isinstance(scope, dict) and scope.get("type") in {"dataset", "datasets"} and scope.get("label") == _LEGACY_DATASET_ID:
        changed["scope"] = {**scope, "label": SYNTH_NAME}
    for key in ("recorded_benchmark", "result", "explanation"):
        if isinstance(document.get(key), dict):
            changed[key] = _metadata(document[key])
    return changed


def _path(root, path):
    return safe_path(root, path.relative_to(root).as_posix())


def review_changes(store):
    """Find changed records and artifact moves before writing to the review store."""
    documents, moves = {}, {}
    ratings = store / "ratings.sqlite3"
    count = 0
    if ratings.is_file():
        with closing(sqlite3.connect(_path(store, ratings).as_uri() + "?mode=ro", uri=True)) as db:
            count, = db.execute("SELECT count(*) FROM ratings WHERE substr(scene_id, 1, ?) = ?", (len(_OLD), _OLD)).fetchone()
    for manifest in sorted((store / "runs").glob("*/run.json")):
        base = manifest.parent
        paths = [manifest, *base.glob("progress.json"), *base.glob("batches/*/batch.json"),
                 *base.glob("batches/*/progress.json")]
        for area in _ARTIFACTS:
            paths.extend(base.glob(f"*/{area}/{_LEGACY_DATASET_ID}/*"))
            if area in ("results", "scores", "score-explanations"):
                paths.extend(base.glob(f"*/{area}/{DATASET_SYNTH}/*.json"))
        paths.extend(base.glob(f"timings/{_LEGACY_DATASET_ID}/*"))
        paths.extend(base.glob(f"batches/*/timings/{_LEGACY_DATASET_ID}/*"))
        for path in paths:
            _path(store, path)
            if path.is_symlink() or not path.is_file():
                raise ValueError(f"Expected a Stackroom file at {path}")
            target = path
            if path.parent.name == _LEGACY_DATASET_ID:
                target = _path(store, path.parent.with_name(DATASET_SYNTH) / path.name)
                if target.exists() or target.is_symlink():
                    raise FileExistsError(f"Conflicting Stackroom files: {path} and {target}")
                moves[path] = target
            if path.suffix == ".json":
                previous = json.loads(path.read_text(encoding="utf-8"))
                current = _metadata(previous)
                if current != previous or path != target:
                    # Decode large diagnostics one at a time instead of keeping their grids in memory.
                    if path.parent.parent.name == "score-explanations":
                        documents[path] = (base, None, None)
                    else:
                        documents[path] = (base, previous, current)
    return documents, moves, count


@contextmanager
def migrated_ratings(store, count):
    if not count:
        yield
        return
    path = _path(store, store / "ratings.sqlite3")
    with closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        try:
            db.execute(
                "UPDATE ratings SET scene_id = ? || substr(scene_id, ?) WHERE substr(scene_id, 1, ?) = ?",
                (_NEW, len(_OLD) + 1, len(_OLD), _OLD),
            )
        except sqlite3.IntegrityError as exc:
            raise ValueError(f"Conflicting ratings for the same Synth scene in {path}") from exc
        yield


def _fingerprints(root):
    if not (root / "raw" / DATASET_SYNTH / "download-manifest.json").is_file():
        return {}
    catalog = SceneCatalog(root, datasets=DATASET_SYNTH)

    def legacy_id(value):
        return _OLD + value.removeprefix(_NEW)

    legacy_catalog = SimpleNamespace(frame=lambda frame_id: catalog.frame(_scene_id(frame_id)))
    identities = {}
    for scene_id in catalog.scene_ids:
        scene = catalog.scene(scene_id)
        recipe = scene.metadata["recipe"]
        previous_recipe = {**recipe, "source_contract": {**recipe["source_contract"], "evaluation_domain": _LEGACY_DOMAIN}}
        previous_hash = sha256(json.dumps(previous_recipe, sort_keys=True).encode()).hexdigest()
        previous_scene = replace(
            scene,
            frame_ids=tuple(map(legacy_id, scene.frame_ids)),
            reference_ids=tuple(map(legacy_id, scene.reference_ids)),
            metadata={**scene.metadata, "recipe": previous_recipe, "recipe_sha256": previous_hash},
        )
        identities[scene_id] = (
            compatible_scene_fingerprints(legacy_catalog, previous_scene),
            scene_fingerprint(catalog, scene), previous_hash, scene.metadata["recipe_sha256"],
        )
    return identities


def _image_identity(base, image):
    path = safe_path(base, image)
    return output_identity(path)[1:] if path.is_file() else ()


def _refresh_score(score, old_identity, recipe_hash, fingerprint, artifact):
    if artifact and isinstance(score, dict) and score.get("identity", [])[2:] == list(old_identity):
        score["identity"] = score["identity"][:2] + [recipe_hash, fingerprint, *artifact]


def apply_review_changes(root, store, documents, moves):
    results = {path: record for path, record in documents.items() if path.parent.parent.name == "results"}
    fingerprints = _fingerprints(root) if results else {}
    ready = {}
    unmatched = 0
    for path, (base, previous, current) in results.items():
        match = fingerprints.get(current.get("scene_id"))
        fingerprint = previous.get("scene_fingerprint")
        if not match or fingerprint not in match[0]:
            if previous.get("status") == "ready" and (not match or fingerprint != match[1]):
                unmatched += 1
            continue
        _, new_fingerprint, old_recipe, new_recipe = match
        current["scene_fingerprint"] = new_fingerprint
        if previous.get("status") == "ready":
            before = _image_identity(base, previous["image"])
            if before:
                score_path = path.parent.parent.with_name("scores") / path.parent.name / path.name
                ready[path] = (score_path, (old_recipe, fingerprint, *before), new_fingerprint, new_recipe)

    for source, target in moves.items():
        target.parent.mkdir(parents=True, exist_ok=True)
        source.rename(target)
    for path, (score_path, identity, new_fingerprint, new_recipe) in ready.items():
        base, _, record = results[path]
        artifact = _image_identity(base, record["image"])
        _refresh_score(record.get("recorded_benchmark"), identity, new_recipe, new_fingerprint, artifact)
        if score_path in documents:
            _refresh_score(documents[score_path][2], identity, new_recipe, new_fingerprint, artifact)
    for path, (_, _, record) in documents.items():
        target = moves.get(path, path)
        if record is None:
            previous = json.loads(target.read_text(encoding="utf-8"))
            record = _metadata(previous)
            if record == previous:
                continue
        save_json(target, record)
    print(f"Migrated {len(results)} Stackroom result(s) in {store}")
    if unmatched:
        print(f"Preserved {unmatched} saved output(s) whose input fingerprint could not be verified.")
