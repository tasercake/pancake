from pathlib import Path

import imagecodecs
import numpy as np

from bokehforge.data import _asset_refinement as refinement


def test_albedo_refinement_preserves_linear_source_averages():
    rng = np.random.default_rng(18)
    native = rng.random((11, 7, 3), dtype=np.float32)
    native[1, 2] = (0, 1, 0.5)
    prediction = rng.random((22, 14, 3), dtype=np.float32)

    result = refinement._constrain_detail(native, prediction, strength=0.8)

    linear = refinement._srgb_to_linear(result)
    np.testing.assert_allclose(
        linear.reshape(11, 2, 7, 2, 3).mean(axis=(1, 3)),
        refinement._srgb_to_linear(native),
        atol=5e-7,
    )
    assert np.any(np.abs(linear[6, 4] - linear[7, 4]) > 0.01)


def test_tiles_align_the_model_grid_and_keep_every_edge_pixel():
    rgb = np.arange(131 * 140 * 3, dtype=np.float32).reshape(131, 140, 3)
    calls = []

    def predict(tile):
        calls.append(tile.shape[:2])
        assert all(axis % 8 == 0 for axis in tile.shape[:2])
        return tile.repeat(2, axis=0).repeat(2, axis=1)

    result = refinement._upscale_tiles(rgb, predict, tileable=True)

    assert calls == [(176, 176), (176, 64), (56, 176), (56, 64)]
    np.testing.assert_array_equal(result, rgb.repeat(2, axis=0).repeat(2, axis=1))


def test_height_recipe_uses_metric_pitch_and_opengl_tangent_axes(tmp_path):
    # Increasing displacement towards +U and -V should point the normals to -U and +V.
    columns, rows = 11, 7
    x, y = np.meshgrid(np.linspace(0, 0.4, columns), np.linspace(0, 0.5, rows))
    height = tmp_path / "height.png"
    height.write_bytes(imagecodecs.png_encode(np.round((x + y) * 65535).astype(np.uint16)))
    native = height.read_bytes()
    record = {
        "id": "height-ramp",
        "tile_m": [0.011, 0.007],
        "preparation": {"normal_from_height": {"height_scale_m": 0.005, "tileable": False}},
    }
    resolved = {"height": str(height)}
    destination = tmp_path / "prepared"

    prepared = refinement.refine_asset(record, resolved, destination)

    assert height.read_bytes() == native
    assert resolved == {"height": str(height)}
    normal = imagecodecs.imread(prepared["normal"]).astype(float) / 32767.5 - 1
    expected = np.array([-0.2, 5 / 12, 1.0])
    expected /= np.linalg.norm(expected)
    np.testing.assert_allclose(normal, np.broadcast_to(expected, normal.shape), atol=8e-5)


def test_opted_in_color_refinement_only_replaces_the_color_map(tmp_path, monkeypatch):
    source = tmp_path / "opaque-color.png"
    source.write_bytes(imagecodecs.png_encode(np.full((7, 11, 3), 40000, dtype=np.uint16)))
    record = {
        "id": "pbr-surface",
        "preparation": {"color_upscale": {"method": "swin2sr-x2", "strength": 0.7}},
    }
    resolved = {"color": str(source), "roughness": "rough.png", "model": "weights", "model_config": "config"}

    def predict(rgb, weights, config, *, tileable):
        assert weights == "weights"
        assert config == "config"
        assert tileable
        return rgb.repeat(2, axis=0).repeat(2, axis=1)

    monkeypatch.setattr(refinement, "_swin2sr", predict)
    assert refinement.refine_asset({"id": "unchanged"}, resolved, tmp_path) is resolved
    result = refinement.refine_asset(record, resolved, tmp_path / "prepared")

    new_color = imagecodecs.imread(result["color"])
    assert new_color.shape == (14, 22, 3)
    np.testing.assert_array_equal(new_color, np.full((14, 22, 3), 40000, dtype=np.uint16))
    assert result["roughness"] == resolved["roughness"]


def test_archive_preparation_installs_only_exact_members_and_replays(tmp_path):
    from contextlib import nullcontext
    from hashlib import sha256
    from zipfile import ZipFile

    from bokehforge.data import _asset_packs

    source = tmp_path / "bundle.zip"
    mesh = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"
    color = b"color map"
    with ZipFile(source, "w") as archive:
        archive.writestr("Scan/mesh.obj", mesh)
        archive.writestr("Scan/atlas.bmp", color)
        archive.writestr("../outside.obj", b"unselected")
        archive.writestr("Scan/mesh-preview.obj", b"unselected")
    data = source.read_bytes()
    checksum = sha256(data).hexdigest()
    record = {
        "id": "scan", "kind": "mesh", "roles": ["fungus-hero"],
        "source": "https://example.test/scan", "credit": "Archive author", "license": "CC-BY-4.0", "lineage": "test:scan",
        "files": {"asset": {"url": "https://example.test/bundle.zip", "path": "bundle.zip", "size": len(data),
                            "sha256": checksum}},
        "preparation": {"archive_members": {
            "asset": {"path": "Scan/mesh.obj", "size": len(mesh)},
            "color": {"path": "Scan/atlas.bmp", "size": len(color)},
        }},
    }
    cache = tmp_path / "cache"
    source_lock = _asset_packs._identity({"files": record["files"], "revision": None})
    cache_source = cache / "packs" / "sources" / source_lock / "source" / "bundle.zip"
    cache_source.parent.mkdir(parents=True)
    cache_source.write_bytes(data)

    def offline():
        return nullcontext(object())

    prepared = _asset_packs.prepare_pack_assets(cache, {record["id"]: record}, offline)
    assets = prepared[record["id"]]
    prepared_dir = Path(assets["asset"]).parent
    original_stamp = Path(assets["asset"]).stat().st_mtime_ns
    assert Path(assets["asset"]).read_bytes() == mesh
    assert Path(assets["color"]).read_bytes() == color
    assert assets["file_sha256"] == {"asset": checksum}
    assert assets["prepared_sha256"] == {"archived-asset.obj": sha256(mesh).hexdigest(),
                                         "archived-color.bmp": sha256(color).hexdigest()}
    assert {p.name for p in prepared_dir.iterdir()} == {"archived-asset.obj", "archived-color.bmp", "refinement.json"}
    assert cache_source.read_bytes() == data
    assert _asset_packs.prepare_pack_assets(cache, {record["id"]: record}, offline, expected=prepared) == prepared
    assert Path(assets["asset"]).stat().st_mtime_ns == original_stamp


def test_archive_preparation_rejects_traversal_and_incorrect_member_size(tmp_path):
    from zipfile import ZipFile

    import pytest

    source = tmp_path / "bundle.zip"
    with ZipFile(source, "w") as archive:
        archive.writestr("../mesh.obj", b"geometry")
        archive.writestr("Scan/mesh.obj", b"geometry")
    member = {"path": "../mesh.obj", "size": 8}
    record = {"id": "scan", "preparation": {"archive_members": {"asset": member}}}
    destination = tmp_path / "prepared"
    with pytest.raises(ValueError, match="Unsafe archive member"):
        refinement.refine_asset(record, {"asset": str(source)}, destination)
    member.update(path="Scan/mesh.obj", size=20)
    with pytest.raises(ValueError, match="differs from its pin"):
        refinement.refine_asset(record, {"asset": str(source)}, destination)
    assert not list(destination.iterdir())
