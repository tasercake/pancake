import json
from pathlib import Path
from threading import Event
from types import SimpleNamespace

import numpy as np
import pytest

from bokehforge.review.splat_library import ply_count
from bokehforge.review.splat_methods import SEED_MODULUS, input_path, seed_at, validate_batch
from bokehforge.review.splats import Splats


def test_generation_settings_use_research_defaults_and_accept_large_batches():
    flash = validate_batch({"method": "flashworld", "count": 1_000_003})
    assert (flash["seed"], flash["settings"]["views"], flash["settings"]["arc"]) == (73, 24, 18)
    assert flash["settings"]["timesteps"] == [0, 250, 500, 750]
    assert seed_at(flash, flash["count"] - 1) == 1_000_075
    assert seed_at({**flash, "seed": SEED_MODULUS - 1}, 1) == 0
    idol = validate_batch({"method": "idol"})["settings"]
    assert (idol["gaussians"], idol["steps"], idol["iris_width"], idol["iris_height"]) == (262144, 50, 1344, 896)
    with pytest.raises(ValueError, match="timesteps"):
        validate_batch({"method": "flashworld", "settings": {"trajectory": "orbit.json", "timesteps": [2.5, 10]}})
    with pytest.raises(ValueError, match="Unknown generation settings"):
        validate_batch({"method": "idol", "settings": {"command": "unknown"}})


def test_input_templates_stay_inside_input_folder(tmp_path):
    inputs = tmp_path / "inputs"
    inputs.mkdir()
    local = inputs / "scene-17"
    local.mkdir()
    assert input_path(inputs, "observations", "scene-{seed}", 17) == local
    with pytest.raises(ValueError, match="inside"):
        input_path(inputs, "observations", "..", 17)
    with pytest.raises(ValueError, match="Only"):
        input_path(inputs, "image", "{other}.png", 17)


def test_library_excludes_mesh_plys(tmp_path):
    file = tmp_path / "mesh.ply"
    file.write_text("ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nend_header\n0\n")
    with pytest.raises(ValueError, match="3D Gaussian PLY"):
        ply_count(file)


def test_rgbd_batch_publishes_each_saved_asset(tmp_path):
    store = tmp_path / "splats"
    project = store / "inputs/project/-16"
    project.mkdir(parents=True)
    (project / "camera.json").write_text(json.dumps({
        "camera_to_world": np.eye(4).tolist(), "perspective_window": [-.3, .3, -.3, .3],
    }))
    np.save(project / "depth.npy", np.full((28, 32), 2, dtype=np.float32))
    np.save(project / "color.npy", np.full((28, 32, 3), .42, dtype=np.float32))

    complete = Event()
    snapshots = []

    class Subscriber:
        def publish(self, name, snapshot):
            assert name == "splats"
            value = snapshot()
            snapshots.append(value)
            if value["jobs"] and value["jobs"][0]["status"] in {"failed", "completed"}:
                complete.set()

    app = Splats(SimpleNamespace(root=tmp_path, splat_store=store), Subscriber())
    try:
        job = app.start({"method": "rgbd", "settings": {"views": [-16], "observations": "project"},
                         "count": 2, "seed": 72})
        assert complete.wait(timeout=20)
        final, = snapshots[-1]["jobs"]
        assert (final["status"], final["completed"], final["error"]) == ("completed", 2, None)
        assert {snapshot["serial"] for snapshot in snapshots} == {0, 1, 2}
        assert not list((store / "generated" / job["id"]).glob(".building-*"))
        assets = app.assets()["assets"]
        assert [asset["seed"] for asset in assets] == [72, 73]
        for asset in assets:
            cloud = app.file(asset["id"], "ply")
            assert cloud.name == "source.ply"
            assert ply_count(cloud) == asset["gaussians"]
            assert app.detail(asset["id"])["views"][0]["label"] == "Observation -16°"
            assert json.loads(cloud.with_name("generation.json").read_text())["ply_sha256"]
        app.refresh()
        assert app.assets()["assets"] == assets
    finally:
        app.close()
