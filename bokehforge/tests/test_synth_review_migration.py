import json

import imagecodecs
import numpy as np
import pytest
import tifffile

from bokehforge import DATASET_SYNTH, SceneCatalog
from bokehforge.cli import main
from bokehforge.data._config import DEFAULT_CONFIG, read_config
from bokehforge.data._files import digest
from bokehforge.data._migrate_synth import migrate
from bokehforge.data.download import save_json
from bokehforge.review.ratings import Ratings
from bokehforge.review.runs import Runs, scene_fingerprint
from bokehforge.review.scores import Scores


@pytest.fixture
def legacy_review(tmp_path):
    root, store = tmp_path / "dataset", tmp_path / "review"
    raw = root / "raw" / "procedural"
    raw.mkdir(parents=True)
    scene_name = "v3/textiles/30/c2/w120h96-s2-n3-cpu"
    pixels = np.random.default_rng(42).uniform(0.02, 0.98, size=(96, 120, 3)).astype(np.float32)
    files = []
    for name, role in (("frame_00000.exr", "frame"), ("frame_00001.exr", "frame"), ("reference.exr", "reference")):
        path = raw / name
        path.write_bytes(imagecodecs.exr_encode(pixels))
        files.append({"path": name, "role": role, "scene_id": scene_name, "sha256": digest(path)})
    policy = next(item for item in read_config(DEFAULT_CONFIG)["datasets"] if item["id"] == DATASET_SYNTH)
    legacy = {**policy, "id": "procedural", "name": "Procedural Focus Stacks", "evaluation_domain": "synthetic_procedural"}
    config = tmp_path / "previous-sources.json"
    save_json(config, {"datasets": [legacy]})
    save_json(raw / "download-manifest.json", {**legacy, "status": "available", "files": files, "scenes": {scene_name: {}}})
    catalog = SceneCatalog(root, config=config)
    scene = catalog.scene(catalog.scene_ids[0])

    run_id = "20261201T012345123456Z-0123abcd"
    run = store / "runs" / run_id
    variant = {"lapstack": {"stacker_name": "lapstack", "method": "test", "options": {}}}
    scope = {"type": "dataset", "label": "procedural"}
    batch = run / "batches" / "test-batch"
    save_json(run / "run.json", {"schema_version": 2, "id": run_id, "latest_batch": batch.name, "variants": variant})
    save_json(batch / "batch.json", {"batch_id": batch.name, "scope": scope, "scene_ids": [scene.id],
                                     "stackers": ["lapstack"]})
    save_json(batch / "progress.json", {"status": "completed", "output_ids": {"lapstack": "lapstack"},
                                        "current_scene": scene.id})
    save_json(batch / "timings" / f"{scene.id}.json", {"wall_seconds": 2})
    image = run / "lapstack" / "images" / f"{scene.id}.tif"
    image.parent.mkdir(parents=True)
    tifffile.imwrite(image, pixels, photometric="rgb")
    log = run / "lapstack" / "logs" / f"{scene.id}.log"
    log.parent.mkdir(parents=True)
    log.write_text("Stacker completed.\n")
    row = {"scene_id": scene.id, "stacker": "lapstack", "status": "ready",
           "scene_fingerprint": scene_fingerprint(catalog, scene),
           "image": image.relative_to(run).as_posix(), "log": log.relative_to(run).as_posix()}
    scores = Scores(lambda: None, attention=False)
    row.update(scores.record(catalog, scene, run, row))
    assert row["recorded_benchmark"]["result"]["status"] == "ok"
    save_json(run / "lapstack" / "results" / f"{scene.id}.json", row)
    save_json(run / "lapstack" / "scores" / f"{scene.id}.json", row["recorded_benchmark"])
    Ratings(store).save(run_id, scene.id, "lapstack", 4, "Original comment: procedural/scene")
    return root, store, run, batch, scene, image


@pytest.mark.parametrize("already_moved", [False, True])
def test_migrates_review_outputs_scores_and_ratings_without_stacking(legacy_review, already_moved):
    root, store, run, batch, previous, image = legacy_review
    checksum = digest(image)
    inode = image.stat().st_ino
    if already_moved:
        assert migrate(root) == 0
    args = ["synth", "migrate", "--root", str(root), "--store", str(store)]
    assert main(args) == 0
    assert main(args) == 0

    catalog = SceneCatalog(root, datasets=DATASET_SYNTH)
    scene = catalog.scene(previous.id.replace("procedural/", "synth/", 1))
    ratings = Ratings(store)
    rating = ratings.get(run.name, scene.id)["lapstack"]
    assert rating["grade"] == 4 and rating["comment"] == "Original comment: procedural/scene"
    assert ratings.get(run.name, previous.id) == {}
    row, = Runs(store, {}).scene_results(run.name, catalog, scene)
    assert row["status"] == "ready"
    final_image = run / row["image"]
    assert digest(final_image) == checksum and final_image.stat().st_ino == inode
    assert (run / row["log"]).read_text() == "Stacker completed.\n"
    assert json.loads((batch / "timings" / f"{scene.id}.json").read_text())["wall_seconds"] == 2
    assert json.loads((batch / "batch.json").read_text())["scene_ids"] == [scene.id]
    assert json.loads((batch / "progress.json").read_text())["current_scene"] == scene.id
    explanation = json.loads((run / row["score_explanation_path"]).read_text())
    assert explanation["reference_id"] == scene.reference_ids[0]
    recorded = Scores(lambda: None, attention=False).get(catalog, scene, run, row)
    assert recorded["status"] == "ok" and recorded["explanation"]["scene_id"] == scene.id
    cached = Scores(lambda: None, attention=False).get(
        catalog, scene, run, {key: value for key, value in row.items() if key != "recorded_benchmark"},
    )
    assert cached == recorded
    assert not image.exists()


def test_migration_does_not_validate_a_stale_delivery(legacy_review):
    root, store, run, _, previous, image = legacy_review
    path = run / "lapstack" / "results" / f"{previous.id}.json"
    row = json.loads(path.read_text())
    row["scene_fingerprint"] = "not-a-current-input"
    save_json(path, row)
    assert migrate(root, store) == 0
    catalog = SceneCatalog(root, datasets=DATASET_SYNTH)
    scene = catalog.scene(previous.id.replace("procedural/", "synth/", 1))
    stale, = Runs(store, {}).scene_results(run.name, catalog, scene)
    assert stale["status"] == "different_source"
    assert image.parent.with_name("synth").joinpath(image.name).is_file()
