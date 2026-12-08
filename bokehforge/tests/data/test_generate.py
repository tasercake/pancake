from io import BytesIO
import json

import imagecodecs
import numpy as np
import pytest
import tifffile

from bokehforge import DATASET_SYNTH, FusionPairDataset, SceneCatalog, load_dataset
from bokehforge.cli import main
from bokehforge.data import generate, _migrate_synth
from bokehforge.data._photo_assets import _exports, _select, _usable_model
from bokehforge.data._synth_models import REVISION, SCENE_TYPES, seed_type


@pytest.mark.parametrize("migrate", [False, True], ids=["fresh", "migrated"])
def test_materialized_generation_feeds_read_only_loaders(tmp_path, monkeypatch, migrate):
    root = tmp_path / "datasets"
    monkeypatch.setenv("BOKEHFORGE_DATA_ROOT", str(root))
    with pytest.raises(FileNotFoundError, match="bokehforge synth generate"):
        load_dataset(DATASET_SYNTH)
    assert not root.exists()

    expected = np.full((6, 9, 3), [0.12, 0.37, 1.4], dtype=np.float32)
    rendered = []

    def render(_executable, _threads, request, _log, _out):
        spec = json.loads(request.read_text())
        scene, = spec["scenes"]
        rendered.append(scene)
        directory = request.parent / "frames" / scene
        directory.mkdir(parents=True)
        files = []
        for index, filename in enumerate(("frame_00000.exr", "frame_00001.exr", "reference.exr", "depth.npy")):
            if filename == "depth.npy":
                np.save(directory / filename, expected[:, :, 0])
            else:
                (directory / filename).write_bytes(imagecodecs.exr_encode(expected + index))
            meta = {"path": f"{scene}/{filename}", "scene_id": scene,
                    "source_family": spec["scenes"][scene]["source_family"]}
            if filename.startswith("frame"):
                files.append({**meta, "role": "frame", "focus_distance_m": 0.12 + 0.01 * index,
                              "aperture_f_number": 4.0})
            else:
                files.append({**meta, "role": "depth" if filename == "depth.npy" else "reference"})
        (request.parent / "rendered.json").write_text(json.dumps(
            {"files": files, "scenes": {scene: {**spec["scenes"][scene], "capture_mode": "fixed camera"}}},
        ))

    monkeypatch.setattr(generate, "_render", render)
    monkeypatch.setattr(generate.shutil, "which", lambda executable: executable)
    monkeypatch.setattr(generate, "prepare_assets", lambda cache, scenes, width, out: (scenes, {}))
    args = ["--root", str(root), "--seed", "23", "--width", "96", "--samples", "4", "--max-frames", "2"]
    assert main(["synth", "generate", *args]) == 0
    raw = root / "raw" / DATASET_SYNTH
    manifest = raw / "download-manifest.json"
    published = json.loads(manifest.read_text())
    assert published["id"] == DATASET_SYNTH and published["name"] == "Bokehforge Synth"
    if migrate:
        legacy = _migrate_synth.legacy_synth_path(root)
        generate.save_json(manifest, published | {
            "id": legacy.name, "name": "Previous generator", "evaluation_domain": "synthetic_" + legacy.name,
        })
        raw.rename(legacy)
        receipt, = legacy.glob("scene-*/generation-request.json")
        request = json.loads(receipt.read_text())
        for style in request["styles"].values():
            style["subject"] = f"{legacy.name}:cloth"
        generate.save_json(receipt, request)
        with pytest.raises(ValueError, match="bokehforge synth migrate"):
            generate.main(args)
        assert main(["synth", "migrate", "--root", str(root)]) == 0
        assert main(["synth", "migrate", "--root", str(root)]) == 0
        assert not legacy.exists() and json.loads(manifest.read_text()) == published
        migrated_receipt = raw / receipt.relative_to(legacy)
        style, = json.loads(migrated_receipt.read_text())["styles"].values()
        assert style["subject"] == "synth:cloth"
    before = set(root.rglob("*"))
    catalog = SceneCatalog(root, datasets=DATASET_SYNTH)
    scene = catalog.scene(catalog.scene_ids[0])
    pair = FusionPairDataset(catalog, output="tiff")[0]
    sample, = load_dataset(DATASET_SYNTH)
    assert len(rendered) == 1 and before == set(root.rglob("*"))
    assert scene.metadata["capture"]["capture_mode"] == "fixed camera"
    assert scene.metadata["capture"]["generator_revision"] == REVISION
    assert scene.metadata["capture"]["scenario"] == seed_type(23)
    assert scene.metadata["reference_type"] == "rendered_all_in_focus"
    assert len(scene.reference_ids) == 1 and not catalog.quarantine[DATASET_SYNTH]
    assert [catalog.frame(f).metadata["focus_distance_m"] for f in scene.frame_ids] == [0.12, 0.13]
    assert np.array_equal(sample.frames[0], expected)
    assert np.array_equal(sample.reference, expected + 2)
    assert np.array_equal(tifffile.imread(BytesIO(pair["reference"])), sample.reference)

    assert generate.main(args) == 0
    assert len(rendered) == 1

    assert generate.main([*args, "--width", "144"]) == 0
    updated = SceneCatalog(root, datasets=DATASET_SYNTH)
    assert set(updated.scene_ids) > set(catalog.scene_ids)
    assert len({updated.scene(s).metadata["leakage_group_id"] for s in updated.scene_ids}) == 1

    snapshot = manifest.read_bytes()

    def fail(*_args):
        raise RuntimeError("Blender stopped before finishing the render")

    monkeypatch.setattr(generate, "_render", fail)
    with pytest.raises(RuntimeError, match="Blender stopped"):
        generate.main([*args, "--seed", "7"])
    assert manifest.read_bytes() == snapshot


def test_seed_ranges_append_and_skip_published_scenes(tmp_path, monkeypatch):
    batches = []
    prepared = []
    resolutions = []
    interrupted_seed = None

    def render(_executable, _threads, request, _log, _out):
        spec = json.loads(request.read_text())
        scenes = spec["scenes"]
        assert len(scenes) == 1
        for entry in scenes.values():
            assert entry["scenario"] == seed_type(entry["seed"])
        batches.append({entry["seed"] for entry in scenes.values()})
        resolutions.append((spec["width"], spec["height"], spec["max_frames"]))
        if interrupted_seed in batches[-1]:
            raise RuntimeError("Blender was interrupted")
        files = []
        for scene in scenes:
            member = f"{scene}/reference.exr"
            path = request.parent / "frames" / member
            path.parent.mkdir(parents=True)
            path.write_bytes(scene.encode())
            files.append({"path": member, "role": "reference", "scene_id": scene})
        (request.parent / "rendered.json").write_text(json.dumps({"files": files, "scenes": scenes}))

    def prepare(_cache, scenes, _width, _out):
        prepared.extend(spec["seed"] for spec in scenes.values())
        return scenes, {}

    monkeypatch.setattr(generate, "_render", render)
    monkeypatch.setattr(generate.shutil, "which", lambda executable: executable)
    monkeypatch.setattr(generate, "prepare_assets", prepare)
    args = ["--root", str(tmp_path), "--width", "96"]
    assert generate.main([*args, "--seed", "400", "--count", "13"]) == 0
    assert generate.main([*args, "--seed", "409", "--count", "6"]) == 0
    assert batches == [{seed} for seed in range(400, 415)]
    assert generate.main([*args, "--seed", "400", "--count", "15"]) == 0
    assert len(batches) == 15
    assert resolutions == [(96, 54, None)] * 15
    assert generate.main(["--root", str(tmp_path), "--seed", "400"]) == 0
    assert resolutions[-1] == (3840, 2160, None)

    interrupted_seed = 416
    more = [*args, "--seed", "415", "--count", "3"]
    with pytest.raises(RuntimeError, match="Blender was interrupted"):
        generate.main(more)
    assert batches[-2:] == [{415}, {416}]
    interrupted_seed = None
    assert generate.main(more) == 0
    assert batches[-2:] == [{416}, {417}]
    assert prepared[-3:] == [415, 416, 417]

    monkeypatch.setattr(generate, "randbits", lambda n: 800)
    assert generate.main([*args, "--count", "2"]) == 0
    assert generate.main(args) == 0
    assert batches[-3:] == [{800}, {801}, {802}]


def test_every_scene_type_is_reachable_by_seed():
    assert {seed_type(seed) for seed in range(1000)} == set(SCENE_TYPES)


@pytest.mark.parametrize("old_mode", ["axial rail", "fixed camera"])
def test_versioned_sweep_keeps_previously_published_stacks(tmp_path, monkeypatch, old_mode):
    legacy = "photo/rail-macro/9/w96h54-s40"
    rendered = []

    def render(_executable, _threads, request, _log, _out):
        (name, spec), = json.loads(request.read_text())["scenes"].items()
        rendered.append(spec["scenario"])
        output = request.parent / "frames"
        reference = output / "frame.exr"
        reference.parent.mkdir()
        reference.write_bytes(b"fixed")
        (request.parent / "rendered.json").write_text(json.dumps({
            "scenes": {name: {**spec, "capture_mode": "fixed camera"}},
            "files": [{"path": "frame.exr", "role": "frame", "scene_id": name, "focus_distance_m": .25}],
        }))

    root = tmp_path / "raw" / DATASET_SYNTH
    root.mkdir(parents=True)
    (root / "old.exr").write_bytes(b"rail")
    manifest = root / "download-manifest.json"
    manifest.write_text(json.dumps({
        "scenes": {legacy: {"capture_mode": old_mode, "frame_count": 509}},
        "files": [{"path": "old.exr", "scene_id": legacy, "role": "frame", "size": 4,
                   "sha256": generate.digest(root / "old.exr"),
                   **({"rail_offset_m": -.01} if old_mode == "axial rail" else {})}],
    }))
    monkeypatch.setattr(generate, "_render", render)
    monkeypatch.setattr(generate.shutil, "which", lambda executable: executable)
    monkeypatch.setattr(generate, "prepare_assets", lambda cache, scenes, width, out: (scenes, {}))
    args = ["--root", str(tmp_path), "--width", "96", "--seed", "6", "--max-frames", "2"]
    assert generate.main(args) == 0
    assert generate.main(args) == 0
    assert rendered == [seed_type(6)]
    result = json.loads(manifest.read_text())
    assert result["scenes"][legacy] == {"capture_mode": old_mode, "frame_count": 509}
    assert len(result["scenes"]) == 2
    assert (root / "old.exr").read_bytes() == b"rail"
    old_frame, frame = result["files"]
    assert old_frame["scene_id"] == legacy
    assert frame["focus_distance_m"] == .25
    assert "rail_offset_m" not in frame


@pytest.mark.parametrize("migrate", [False, True], ids=["same-dataset", "migrated"])
def test_publish_resumes_after_frames_are_moved(tmp_path, monkeypatch, migrate):
    renders = []

    def render(_executable, _threads, request, _log, _out):
        scenes = json.loads(request.read_text())["scenes"]
        scene, = scenes
        frames = request.parent / "frames"
        frames.mkdir()
        (frames / "frame.exr").write_bytes(b"rendered")
        generate.save_json(request.parent / "rendered.json", {
            "scenes": scenes, "files": [{"path": "frame.exr", "role": "frame", "scene_id": scene}],
        })
        renders.append(scene)

    save_json = generate.save_json

    def fail_publish(path, value):
        if path.name == "download-manifest.json":
            raise OSError("publication interrupted")
        save_json(path, value)

    monkeypatch.setattr(generate, "_render", render)
    monkeypatch.setattr(generate, "prepare_assets", lambda cache, scenes, width, out: (scenes, {}))
    monkeypatch.setattr(generate, "save_json", fail_publish)
    args = ["--root", str(tmp_path), "--seed", "20", "--width", "96"]
    with pytest.raises(OSError, match="publication interrupted"):
        generate.main(args)
    raw = tmp_path / "raw" / DATASET_SYNTH
    (frame,) = raw.glob("scene-*/frame.exr")
    written_at = frame.stat().st_mtime_ns

    if migrate:
        legacy = _migrate_synth.legacy_synth_path(tmp_path)
        raw.rename(legacy)
        assert main(["synth", "migrate", "--root", str(tmp_path)]) == 0

    monkeypatch.setattr(generate, "save_json", save_json)
    assert generate.main(args) == 0
    assert len(renders) == 1 and frame.stat().st_mtime_ns == written_at
    assert not list((tmp_path / ".bokehforge" / "work").iterdir())
    assert json.loads((raw / "download-manifest.json").read_text())["files"][0]["size"] == 8


def test_migration_rejects_a_conflicting_dataset(tmp_path):
    legacy = _migrate_synth.legacy_synth_path(tmp_path)
    legacy.mkdir(parents=True)
    legacy.joinpath("existing.exr").write_bytes(b"old stack")
    target = legacy.with_name(DATASET_SYNTH)
    target.mkdir()
    target.joinpath("existing.exr").write_bytes(b"new stack")

    with pytest.raises(FileExistsError, match="Both dataset directories exist"):
        _migrate_synth.migrate(tmp_path)

    assert legacy.joinpath("existing.exr").read_bytes() == b"old stack"
    assert target.joinpath("existing.exr").read_bytes() == b"new stack"


@pytest.mark.parametrize("maximum", ["1", "0", "-2"])
def test_generate_rejects_a_sweep_with_fewer_than_two_frames(maximum):
    with pytest.raises(SystemExit) as exc:
        generate.main(["--max-frames", maximum])
    assert exc.value.code == 2


def test_poly_haven_material_accepts_colorway_exports():
    def export(name):
        return {"2k": {"jpg": {"url": f"https://cdn.polyhaven.com/{name}.jpg"}}}

    maps = {"col_2": export("cool"), "col_1": export("warm"), "nor_gl": export("normal"), "Rough": export("rough")}
    paths, files = _exports(maps, "surface", "textile", "4k")
    assert paths == {"color": "warm.jpg", "normal": "normal.jpg", "roughness": "rough.jpg"}
    assert set(files) == set(paths.values())


def test_close_studio_excludes_aerial_texture_for_its_support():
    catalogs = {
        "model": {},
        "surface": {
            "fabric_leather_01": {"dimensions": [400, 400]},
            "rocky_terrain_02": {"dimensions": [90_000, 90_000]},
            "wood_table_worn": {"dimensions": [550, 550]},
        },
        "light": {},
    }
    style = _select({"scenario": "detail-macro", "seed": 669763143}, catalogs)
    assert style["surface"] in {"fabric_leather_01", "wood_table_worn"}


def test_poly_haven_uses_native_8k_model_exports_when_available():
    formats = {level: {"gltf": {"url": f"https://cdn.polyhaven.com/model_{level}.gltf"}}
               for level in ("2k", "4k", "8k")}
    metadata = {"gltf": formats}
    assert _exports(metadata, "model", "classic_laptop", "8k")[0] == {"asset": "model_8k.gltf"}
    assert _exports(metadata, "model", "classic_laptop", "4k")[0] == {"asset": "model_4k.gltf"}
    del formats["8k"]
    assert _exports(metadata, "model", "classic_laptop", "8k")[0] == {"asset": "model_4k.gltf"}


def test_poly_haven_opacity_models_use_the_native_mask_and_bypass_jpeg_exports(tmp_path):
    metadata = {
        "opacity": {},
        "blend": {"4k": {"blend": {"url": "https://cdn.polyhaven.com/plant.blend"}}},
    }
    paths, _ = _exports(metadata, "model", "wildflower", "4k")
    assert paths == {"asset": "plant.blend"}

    gltf = tmp_path / "plant.gltf"
    structure = {
        "materials": [{"alphaMode": "BLEND", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "textures": [{"source": 0}],
        "images": [{"mimeType": "image/jpeg"}],
    }
    gltf.write_text(json.dumps(structure))
    assert not _usable_model("wildflower", gltf)
    structure["images"][0]["mimeType"] = "image/png"
    gltf.write_text(json.dumps(structure))
    assert _usable_model("wildflower", gltf)
