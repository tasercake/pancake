from http.client import HTTPConnection
from importlib.machinery import EXTENSION_SUFFIXES
import json
from pathlib import Path
import sys
from threading import Event, Thread
from types import SimpleNamespace

import numpy as np
import pytest
from scipy.spatial.transform import Rotation

from bokehforge.review.events import Events
from bokehforge.review.server import ReviewServer
from bokehforge.review.splat_cuda import CudaSplats
from bokehforge.review.splat_library import GAUSSIAN_PROPERTIES, load_asset, ply_count
from bokehforge.review.splat_methods import SEED_MODULUS, input_path, seed_at, validate_batch
from bokehforge.review.splat_models.flashworld_cameras import read_orbit, source_trajectory
from bokehforge.review.splat_streams import SplatStreams
from bokehforge.review.splats import Splats, WORKER


def test_generation_settings_use_research_defaults_and_accept_large_batches():
    flash = validate_batch({"method": "flashworld", "count": 1_000_003})
    assert flash["seed"] == 73
    assert (flash["settings"]["arc"], flash["settings"]["orbit_elevation"]) == (360, 90)
    assert flash["settings"]["spherical_orbit"] and flash["settings"]["isolate_subject"]
    assert validate_batch({"method": "vist3a"})["settings"]["spherical_orbit"]
    assert not validate_batch({"method": "vist3a"})["settings"]["sh_dc_only"]
    assert validate_batch({"method": "vist3a", "settings": {"sh_dc_only": True}})["settings"]["sh_dc_only"]
    assert flash["settings"]["timesteps"] == [0, 250, 500, 750]
    assert seed_at(flash, flash["count"] - 1) == 1_000_075
    assert seed_at({**flash, "seed": SEED_MODULUS - 1}, 1) == 0
    idol = validate_batch({"method": "idol"})["settings"]
    assert (idol["gaussians"], idol["steps"], idol["iris_width"], idol["iris_height"]) == (262144, 50, 1344, 896)
    with pytest.raises(ValueError, match="timesteps"):
        validate_batch({"method": "flashworld", "settings": {"trajectory": "orbit.json", "timesteps": [2.5, 10]}})
    with pytest.raises(ValueError, match="Unknown generation settings"):
        validate_batch({"method": "idol", "settings": {"command": "unknown"}})
    with pytest.raises(ValueError, match="at least three"):
        validate_batch({"method": "flashworld", "settings": {"views": 2}})


def test_flashworld_spherical_orbit_covers_both_poles_and_aims_at_one_pivot():
    settings = validate_batch({"method": "flashworld"})["settings"]
    trajectory = read_orbit(settings)
    poses = trajectory["cameras"]
    center = np.array([0, 0, -settings["distance"]])
    offsets = np.array([p["position"] for p in poses]) - center
    radius = np.linalg.norm(offsets, axis=1)
    forward = Rotation.from_quat([p["quaternion_wxyz"] for p in poses], scalar_first=True).apply([0, 0, -1])
    np.testing.assert_allclose(radius, settings["distance"])
    np.testing.assert_allclose(forward, -offsets / radius[:, None], atol=1e-12)
    assert len(poses) == len(np.unique(offsets, axis=0)) == 24
    assert poses[0]["position"] == [0, 0, 0]
    north = offsets[:, 1].argmax()
    south = offsets[:, 1].argmin()
    np.testing.assert_array_equal(offsets[[north, south]], [[0, settings["distance"], 0], [0, -settings["distance"], 0]])
    assert "+90°" in poses[north]["label"]
    assert "−90°" in poses[south]["label"]
    review = source_trajectory(trajectory, .8, [1, 2, 3])["cameras"]
    review_center = center * .8 + [1, 2, 3]
    np.testing.assert_allclose(np.array([p["position"] for p in review]) - review_center, .8 * offsets)
    assert review[north]["label"] == poses[north]["label"]
    # Check azimuth coverage between the poles at several latitudes.
    azimuths, elevations = np.meshgrid(np.arange(0, 360, 15), np.arange(-75, 76, 15))
    yaws, pitches = np.deg2rad(azimuths.ravel()), np.deg2rad(elevations.ravel())
    samples = np.stack((np.cos(pitches) * np.sin(yaws), np.sin(pitches), np.cos(pitches) * np.cos(yaws)), axis=1)
    assert np.min(np.max(samples @ (offsets / radius[:, None]).T, axis=1)) >= np.cos(np.deg2rad(35))

    short_arc = read_orbit({**settings, "arc": 18})["cameras"]
    assert all(p["position"][1] == 0 for p in short_arc)
    last = Rotation.from_quat(short_arc[-1]["quaternion_wxyz"], scalar_first=True)
    assert last.as_rotvec(degrees=True)[1] == pytest.approx(18)
    raised = {**settings, "orbit_elevation": 32}
    del raised["spherical_orbit"]
    legacy = read_orbit(raised)["cameras"]
    yaw = np.arctan2([p["position"][0] for p in legacy],
                     [p["position"][2] + settings["distance"] for p in legacy]) % (2 * np.pi)
    np.testing.assert_allclose(np.diff(np.append(yaw, 2 * np.pi)), 2 * np.pi / settings["views"])
    assert min(p["position"][1] for p in legacy) == 0


def test_flashworld_custom_cameras_are_rebased_in_ply_space(tmp_path):
    trajectory = tmp_path / "poses.json"
    first = Rotation.from_euler("y", 90, degrees=True)
    poses = [
        {"quaternion_wxyz": first.as_quat(scalar_first=True).tolist(), "position": [2, 3, 4],
         "intrinsics_px": [500, 500, 352, 240]},
        {"quaternion_wxyz": [1, 0, 0, 0], "position": [2, 3, 5], "intrinsics_px": [500, 500, 352, 240]},
    ]
    trajectory.write_text(json.dumps({"resolution": [2, 480, 704], "cameras": poses}))
    source = source_trajectory(read_orbit({"trajectory": str(trajectory)}), .5)
    origin, second = source["cameras"]
    assert source["space"] == "source"
    assert origin["position"] == [0, 0, 0]
    np.testing.assert_allclose(origin["quaternion_wxyz"], [1, 0, 0, 0], atol=1e-12)
    np.testing.assert_allclose(second["position"], [-.5, 0, 0], atol=1e-12)
    np.testing.assert_allclose(second["quaternion_wxyz"], first.inv().as_quat(scalar_first=True), atol=1e-12)
    assert second["intrinsics_px"] == [500, 500, 352, 240]


def test_input_templates_stay_inside_input_folder(tmp_path):
    inputs = tmp_path / "inputs"
    inputs.mkdir()
    local = inputs / "scene-17.png"
    local.touch()
    assert input_path(inputs, "image", "scene-{seed}.png", 17) == local
    with pytest.raises(ValueError, match="inside"):
        input_path(inputs, "image", "../outside.png", 17)
    (inputs / "folder").mkdir()
    with pytest.raises(ValueError, match="Input is unavailable"):
        input_path(inputs, "image", "folder", 17)
    with pytest.raises(ValueError, match="Only"):
        input_path(inputs, "image", "{other}.png", 17)


@pytest.mark.parametrize(("rest", "degree", "compatible"), [(0, 0, True), (45, 3, True), (72, 4, False)])
def test_degree_four_plys_bypass_renderers_and_streams_with_lower_sh_limits(tmp_path, monkeypatch, rest, degree, compatible):
    monkeypatch.setattr("bokehforge.review.splat_cuda.MIN_SPLATS", 1)
    monkeypatch.setattr("bokehforge.review.splat_streams.MIN_SPLATS", 1)
    cuda = CudaSplats(tmp_path)
    cuda.runtime.mkdir(parents=True)
    (cuda.runtime / "revision").touch()
    (cuda.runtime / ("flash_gaussian_splatting" + EXTENSION_SUFFIXES[0])).touch()
    fields = sorted(GAUSSIAN_PROPERTIES) + [f"f_rest_{i}" for i in range(rest)]
    header = "ply\nformat binary_little_endian 1.0\nelement vertex 1\n"
    properties = "".join(f"property float {field}\n" for field in fields)
    path = tmp_path / "source.ply"
    path.write_bytes((header + properties + "end_header\n").encode() + bytes(4 * len(fields)))

    asset = load_asset(path, {})
    streams = SplatStreams(tmp_path)
    assert asset.data["sh_degree"] == degree
    assert cuda.available(asset) is compatible
    assert streams.supports(asset) is compatible
    if not compatible:
        assert not streams.build(asset)


def test_library_excludes_mesh_plys(tmp_path):
    file = tmp_path / "mesh.ply"
    file.write_text("ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nend_header\n0\n")
    with pytest.raises(ValueError, match="3D Gaussian PLY"):
        ply_count(file)


def test_stream_ranges_reuse_a_prepared_asset_and_reject_a_stale_revision(tmp_path, monkeypatch):
    source = tmp_path / "sample.ply"
    fields = sorted(GAUSSIAN_PROPERTIES)
    rows = np.zeros(3, dtype=[(name, "<f4") for name in fields])
    rows["x"] = [-2, 4, np.nan]
    rows["y"] = [1, 3, 100]
    rows["z"] = [5, -1, 100]
    properties = "".join(f"property float {field}\n" for field in fields)
    original = f"ply\nformat binary_little_endian 1.0\nelement vertex 3\n{properties}end_header\n".encode() + rows.tobytes()
    source.write_bytes(original)
    encoded = b"RAD0" + b"0123456789"

    def encode(command, cwd, log, stop, action):
        assert Path(command[-1]).read_bytes() == original
        (cwd / "source-lod.rad").write_bytes(encoded)

    monkeypatch.setattr("bokehforge.review.splat_streams.MIN_SPLATS", 1)
    monkeypatch.setattr("bokehforge.review.splat_streams.run_logged", encode)
    store = tmp_path / "store"
    asset = load_asset(source, {})
    streams = SplatStreams(store, Path(sys.executable))
    assert streams.build(asset)
    assert not streams.build(asset)
    record = streams.ready(asset)
    assert record["bounds"] == [[-2, 1, -1], [4, 3, 5]]

    events = Events()
    app = Splats(SimpleNamespace(root=tmp_path, splat_store=store, splat_root=[source]), events)
    with ReviewServer(("127.0.0.1", 0)) as server:
        server.app = SimpleNamespace(splats=app, events=events, scores=SimpleNamespace(close=lambda: None))
        worker = Thread(target=server.serve_forever, kwargs={"poll_interval": .02})
        worker.start()
        url = f"/api/splats/file?id={asset.id}&part=stream&v={record['version']}"

        def request(path, **headers):
            connection = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
            try:
                connection.request("GET", path, headers=headers)
                response = connection.getresponse()
                return response.status, dict(response.getheaders()), response.read()
            finally:
                connection.close()

        try:
            render_url = f"/api/splats/render?id={asset.id}&v={asset.data['ply_version']}"
            assert request(render_url)[0] == 403
            assert request(render_url, Origin=f"http://127.0.0.1:{server.server_port}")[0] == 404
            status, headers, body = request(url, Range="bytes=0-65535")
            assert (status, headers["Content-Range"], body) == (206, "bytes 0-13/14", encoded)
            assert "immutable" in headers["Cache-Control"]
            assert request(url, **{"If-None-Match": headers["ETag"]})[0] == 304
            assert request(url, Range="bytes=-2")[2] == b"89"
            assert request(url, Range="bytes=14-")[0] == 416
            page = url + "&segment=4-7"
            status, headers, body = request(page)
            assert (status, body) == (200, b"0123")
            assert "Content-Range" not in headers
            assert "immutable" in headers["Cache-Control"]
            assert request(page, **{"If-None-Match": headers["ETag"]})[0] == 304
            assert request(url + "&segment=8-11", **{"If-None-Match": headers["ETag"]})[2] == b"4567"
            assert request(url + "&segment=999-1000")[0] == 400
            assert request(f"/api/splats/file?id={asset.id}&download=1")[2] == original
            source.write_bytes(original + b"updated")
            assert app.detail(asset.id)["stream"] is None
            assert request(url)[0] == 404
            assert request(page)[0] == 404
        finally:
            server.shutdown()
            worker.join()


def test_flashworld_batch_publishes_each_asset_with_its_staging_mesh(tmp_path, monkeypatch):
    store = tmp_path / "splats"
    inputs = store / "inputs"
    inputs.mkdir(parents=True)
    for seed in (72, 73):
        (inputs / f"stage-{seed}.glb").write_bytes(f"glTF{seed}".encode())
    (store / "runtime.json").write_text(json.dumps({"python": sys.executable}))
    jobs = store / "jobs"
    jobs.mkdir()
    (jobs / "retired.json").write_text(json.dumps({"id": "retired", "method": "rgbd-mesh", "status": "queued"}))

    # Replace only inference so the queue still exercises the real model worker and GLB export.
    properties = sorted(GAUSSIAN_PROPERTIES)
    ply = "ply\nformat ascii 1.0\nelement vertex 1\n"
    ply += "".join(f"property float {field}\n" for field in properties)
    ply += "end_header\n" + " ".join("0" for _ in properties) + "\n"
    worker = tmp_path / "worker.py"
    worker.write_text(f"""import json
import runpy
import sys
from types import SimpleNamespace

def generate(runtime, job, output):
    (output / "source.ply").write_text({ply!r})
    return {{"gaussians": 1}}

sys.modules["text_models"] = SimpleNamespace(
    stage=lambda label: print("STACKROOM_STAGE", label, flush=True),
    write_json=lambda path, value: path.write_text(json.dumps(value)),
    flashworld=generate,
)
sys.modules["torch"] = SimpleNamespace(
    cuda=SimpleNamespace(is_available=lambda: True, get_device_capability=lambda: (8, 6),
                         synchronize=lambda: None, get_device_name=lambda: "Test GPU",
                         max_memory_allocated=lambda: 0),
    set_num_threads=lambda count: None,
    __version__="test",
)
runpy.run_path({str(WORKER)!r}, run_name="__main__")
""")
    monkeypatch.setattr("bokehforge.review.splats.WORKER", worker)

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
        assert not app.jobs
        assert set(app.methods()["methods"]) == {"flashworld", "trellis", "vist3a", "triposplat", "idol"}
        for method in ("rgbd", "rgbd-mesh"):
            with pytest.raises(ValueError, match="Choose a generation method"):
                app.start({"method": method})
        monkeypatch.setattr(app.runtime, "missing", lambda *args, **kwargs: [])
        job = app.start({"method": "flashworld",
                         "settings": {"mesh": "stage-{seed}.glb", "mesh_scale": 1.5},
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
            mesh = app.file(asset["id"], "mesh")
            assert mesh.read_bytes() == (inputs / f"stage-{asset['seed']}.glb").read_bytes()
            assert app.detail(asset["id"])["mesh_transform"] == {
                "scale": 1.5, "translation": [0, 0, 0], "rotation": [0, 0, 0],
            }
            assert json.loads(cloud.with_name("generation.json").read_text())["ply_sha256"]
        app.refresh()
        assert app.assets()["assets"] == assets
    finally:
        app.close()
