from http.client import HTTPConnection
import json
from pathlib import Path
import sys
from threading import Event, Thread
from types import SimpleNamespace

import numpy as np
import pytest

from bokehforge.review.events import Events
from bokehforge.review.server import ReviewServer
from bokehforge.review.splat_library import GAUSSIAN_PROPERTIES, load_asset, ply_count
from bokehforge.review.splat_models.calibration import fields, raw_rows
from bokehforge.review.splat_models.harmonics import DC, basis, directional_rotation, estimate_radiance, sampling_directions
from bokehforge.review.splat_models.prompt import prompt_request
from bokehforge.review.splats import GENERATOR, Splats


@pytest.mark.parametrize("form", [
    {}, {"prompt": ""}, {"prompt": 1}, {"prompt": "leaf", "method": "flashworld"},
    {"prompt": "leaf", "count": 2},
])
def test_splat_requests_accept_only_a_nonempty_prompt(form):
    with pytest.raises(ValueError, match="prompt"):
        prompt_request(form)


@pytest.mark.parametrize("seed", [-1, 2**32, True, 0.5, "42", None])
def test_splat_seed_must_be_an_unsigned_32_bit_integer(seed):
    with pytest.raises(ValueError, match="seed"):
        prompt_request({"prompt": "leaf", "seed": seed})


def test_splat_prompt_declares_extent_or_uses_macro_default():
    assert prompt_request({"prompt": "A leaf"})["extent_m"] == .025
    subject = prompt_request({"prompt": "  A 3.2 cm    jewel beetle  "})
    assert subject == {"prompt": "A 3.2 cm    jewel beetle", "label": "A 3.2 cm jewel beetle", "extent_m": .032}


@pytest.mark.parametrize(("rest", "degree"), [(0, 0), (9, 1), (24, 2), (45, 3), (72, 4)])
def test_library_preserves_directional_color_degree(tmp_path, rest, degree):
    fields = sorted(GAUSSIAN_PROPERTIES) + [f"f_rest_{i}" for i in range(rest)]
    header = "ply\nformat binary_little_endian 1.0\nelement vertex 1\n"
    properties = "".join(f"property float {field}\n" for field in fields)
    path = tmp_path / "source.ply"
    path.write_bytes((header + properties + "end_header\n").encode() + bytes(4 * len(fields)))
    assert load_asset(path, {}).data["sh_degree"] == degree


def test_second_order_radiance_rotates_with_the_object():
    from scipy.spatial.transform import Rotation

    rotation = Rotation.from_euler("xyz", [22, 73, -41], degrees=True).as_matrix()
    coefficients = np.random.default_rng(91).normal(size=(8, 3))
    directions = sampling_directions(37)
    transformed = directional_rotation(rotation, 2) @ coefficients
    np.testing.assert_allclose(basis(directions)[:, 1:9] @ transformed,
                               basis(directions @ rotation)[:, 1:9] @ coefficients, atol=1e-12)


def test_surface_lobe_preserves_source_view_with_uniform_opacity():
    points = np.random.default_rng(82).uniform(-.25, .25, (80, 3))
    points[:, 2] *= .02
    dc = np.full_like(points, .3)
    camera = np.array([.1, -.2, 2.])
    coefficients = estimate_radiance(points, dc, np.ones(len(points)), camera)
    directions = points - camera
    directions /= np.linalg.norm(directions, axis=1, keepdims=True)
    reconstructed = (basis(directions)[:, :9, None] * coefficients).sum(axis=1)
    np.testing.assert_allclose(reconstructed, DC * dc, atol=1e-7)
    assert np.all(np.linalg.norm(coefficients[:, 4:], axis=(1, 2)) > 0)


def test_library_excludes_mesh_plys(tmp_path):
    file = tmp_path / "mesh.ply"
    file.write_text("ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nend_header\n0\n")
    with pytest.raises(ValueError, match="3D Gaussian PLY"):
        ply_count(file)


def test_splat_source_download_and_renderer_bind_to_asset_revision(tmp_path, monkeypatch):
    source = tmp_path / "sample.ply"
    fields = sorted(GAUSSIAN_PROPERTIES)
    properties = "".join(f"property float {field}\n" for field in fields)
    original = f"ply\nformat binary_little_endian 1.0\nelement vertex 1\n{properties}end_header\n".encode()
    original += bytes(len(fields) * 4)
    source.write_bytes(original)
    asset = load_asset(source, {})
    events = Events()
    app = Splats(SimpleNamespace(root=tmp_path, splat_root=[source]), events)
    monkeypatch.setattr(app.views, "serve", lambda handler, _asset: handler.json(200, {"ok": True}))
    with ReviewServer(("127.0.0.1", 0)) as server:
        server.app = SimpleNamespace(splats=app, events=events, scores=SimpleNamespace(close=lambda: None))
        worker = Thread(target=server.serve_forever, kwargs={"poll_interval": .02})
        worker.start()

        def request(path, **headers):
            connection = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
            try:
                connection.request("GET", path, headers=headers)
                response = connection.getresponse()
                return response.status, response.read()
            finally:
                connection.close()

        try:
            origin = f"http://127.0.0.1:{server.server_port}"
            view = f"/api/splats/render?id={asset.id}&v={asset.data['ply_version']}"
            assert request(view)[0] == 403
            assert request(view, Origin="http://elsewhere.test")[0] == 403
            assert request(view, Origin=origin)[0] == 200
            assert request(f"/api/splats/file?id={asset.id}&download=1") == (200, original)
            assert request(f"/api/splats/file?id={asset.id}&part=stream")[0] == 404
            source.write_bytes(original + b"updated")
            assert request(view, Origin=origin)[0] == 404
        finally:
            server.shutdown()
            worker.join()


def test_prompt_job_provisions_once_then_publishes_calibrated_directional_assets(tmp_path, monkeypatch):
    store = tmp_path / "splats"
    store.mkdir()
    archive = tmp_path / "configured archive"
    (store / "runtime.json").write_text(json.dumps({"archive": str(archive), "python": sys.executable}))
    jobs = store / "jobs"
    jobs.mkdir()
    (jobs / "historical.json").write_text(json.dumps({
        "id": "historical", "method": "flashworld", "status": "completed", "count": 2, "completed": 2,
        "created": "2020-01-01T00:00:00+00:00", "label": "Past batch",
    }))

    names = sorted(GAUSSIAN_PROPERTIES) + [f"f_rest_{i}" for i in range(24)]
    points = np.stack(np.meshgrid(*[np.linspace(-.5, .5, 10)] * 3), axis=-1).reshape(-1, 3)
    indices = {name: i for i, name in enumerate(names)}
    data = np.zeros((len(points), len(names)), dtype="<f4")
    data[:, [indices[axis] for axis in "xyz"]] = points
    data[:, indices["rot_0"]] = 1
    data[:, [indices[f"scale_{i}"] for i in range(3)]] = -4
    data[:, indices["f_rest_3"]] = .1
    properties = "".join(f"property float {key}\n" for key in names)
    raw = tmp_path / "input.ply"
    raw.write_bytes(
        f"ply\nformat binary_little_endian 1.0\nelement vertex {len(points)}\n{properties}end_header\n".encode()
        + data.tobytes(),
    )

    worker = tmp_path / "worker.py"
    worker.write_text(f"""import hashlib
import json
from pathlib import Path
from shutil import copyfile
import sys

request = Path(sys.argv[1])
job = json.loads(request.read_text())["job"]
assert set(job) == {{"model_paths", "prompt", "seed"}}
assert job["model_paths"] == {{
    "photo": {str(archive / "macro-splat-followup/dependencies/MaterialSplat")!r},
    "shape": {str(archive / "macro-splat-followup/dependencies/TripoSplat")!r},
}}
assert job["prompt"] == "A 32 mm jewel beetle" and 0 <= job["seed"] < 2**32
print("STACKROOM_STAGE Inferring octree geometry and Gaussian appearance", flush=True)
output = request.parent / "native.ply"
copyfile({str(raw)!r}, output)
request.with_name("generation.json").write_text(json.dumps({{
    "up": "z", "source_ply_sha256": hashlib.sha256(output.read_bytes()).hexdigest(),
    "prompt": job["prompt"], "seed": job["seed"],
}}))
""")

    installed = tmp_path / "installed"
    generator = tmp_path / "generate.py"
    generator.write_text(f"""from pathlib import Path
import sys

sys.path.insert(0, {str(GENERATOR.parent)!r})
import setup

path = Path({str(installed)!r})
def install(runtime):
    assert not path.exists()
    assert runtime.archive == Path({str(archive)!r})
    assert runtime.python == Path(sys.executable)
    setup.stage("Downloading the pinned models")
    path.touch()

setup.__file__ = __file__
setup.ModelRuntime.needs_setup = lambda self: not path.exists()
setup.bootstrap = install
raise SystemExit(setup.main())
""")
    monkeypatch.setattr("bokehforge.review.splats.GENERATOR", generator)
    complete = Event()
    snapshots = []

    class Subscriber:
        def publish(self, name, snapshot):
            assert name == "splats"
            value = snapshot()
            snapshots.append(value)
            if value["jobs"][0]["status"] in {"failed", "completed"} and value["jobs"][0]["id"] != "historical":
                complete.set()

    app = Splats(SimpleNamespace(root=tmp_path, splat_store=store), Subscriber())
    try:
        assert app.jobs["historical"]["status"] == "completed"
        assert set(app.generation()) == {"examples"}
        assert len(app.generation()["examples"]) > 1
        assert not installed.exists()
        job = app.start({"prompt": "A 32 mm jewel beetle"})
        assert complete.wait(timeout=20)
        final = next(item for item in snapshots[-1]["jobs"] if item["id"] == job["id"])
        assert (final["status"], final["completed"], final["error"]) == ("completed", 1, None)
        assert {snapshot["serial"] for snapshot in snapshots} == {0, 1}
        assert not list((store / "generated" / job["id"]).glob(".building-*"))
        asset, = app.assets()["assets"]
        assert asset["method"] == "Text-to-splat"
        assert asset["sh_degree"] == 2
        cloud = app.file(asset["id"], "ply")
        assert cloud.name == "source.ply"
        assert ply_count(cloud) == asset["gaussians"]
        assert np.ptp(fields(raw_rows(cloud)[0], "xyz"), axis=0).max() == pytest.approx(.032)
        with pytest.raises(KeyError):
            app.file(asset["id"], "mesh")
        assert len(app.detail(asset["id"])["views"]) == 8
        receipt = json.loads(cloud.with_name("generation.json").read_text())
        assert receipt["seed"] == asset["seed"]
        assert receipt["gaussians"] == asset["gaussians"]
        assert receipt["extent_m"] == .032 and receipt["ply_sha256"]
        assert not cloud.with_name("native.ply").exists()
        app.refresh()
        assert app.assets()["assets"] == [asset]
        stages = [item["stage"] for snapshot in snapshots for item in snapshot["jobs"] if item["id"] == job["id"]]
        assert stages.index("Downloading the pinned models") < stages.index("Inferring octree geometry and Gaussian appearance")
        complete.clear()
        again = app.start({"prompt": "A 32 mm jewel beetle", "seed": 0})
        assert complete.wait(timeout=20)
        assert app.jobs[again["id"]]["status"] == "completed"
        assert app.jobs[again["id"]]["seed"] == 0
        assert any(item["seed"] == 0 for item in app.assets()["assets"])
        assert len(app.assets()["assets"]) == 2
        assert all(item["stage"] != "Downloading the pinned models"
                   for snapshot in snapshots for item in snapshot["jobs"] if item["id"] == again["id"])
    finally:
        app.close()


@pytest.fixture
def splat_setup(monkeypatch):
    import importlib.util

    module_dir = Path(__file__).parents[1] / "src/bokehforge/review/splat_models"
    monkeypatch.syspath_prepend(str(module_dir))
    spec = importlib.util.spec_from_file_location("splat_setup", module_dir / "setup.py")
    setup = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(setup)
    return setup


def test_setup_recovers_missing_package_installer(tmp_path, monkeypatch, splat_setup):
    from zipfile import ZipFile

    monkeypatch.setenv("PATH", str(tmp_path / "empty"))
    wheel = tmp_path / "uv.whl"
    with ZipFile(wheel, "w") as archive:
        archive.writestr("uv-0.6.4.data/scripts/uv", b"test installer")
        for name in ("LICENSE-MIT", "LICENSE-APACHE"):
            archive.writestr(f"uv-0.6.4.dist-info/licenses/{name}", name)
    monkeypatch.setattr(splat_setup, "UV_WHEEL", wheel.as_uri())
    directory = tmp_path / "managed"
    with pytest.raises(ValueError, match="Digest mismatch"):
        splat_setup.package_installer(directory)
    assert not list(directory.iterdir())
    monkeypatch.setattr(splat_setup, "UV_DIGEST", splat_setup.sha256(wheel))
    installer = Path(splat_setup.package_installer(directory))
    assert installer.read_bytes() == b"test installer"
    assert (installer.parent / "LICENSE-MIT").is_file()
    wheel.unlink()
    assert splat_setup.package_installer(directory) == str(installer)


@pytest.mark.skipif(sys.platform != "linux", reason="uses a Linux model launcher")
@pytest.mark.parametrize("broken", [True, False])
def test_setup_preserves_configured_python_launcher(tmp_path, monkeypatch, broken, splat_setup):
    from bokehforge.review.splat_models.runtime import ModelRuntime

    setup = splat_setup
    launcher = tmp_path / "model-python"
    runtime = ModelRuntime(tmp_path, archive=tmp_path, python=launcher)
    python = runtime.managed_python
    launcher.write_text(f'#!/bin/sh\nexec "{python if broken else Path("/bin/true")}" "$@"\n')
    launcher.chmod(0o755)
    extension = tmp_path / "gsplat_cuda.so"
    extension.touch()
    monkeypatch.setenv("BOKEHFORGE_GSPLAT_EXTENSION", str(extension))
    monkeypatch.setattr(runtime, "missing", lambda: [])
    installed = []

    def install(target):
        assert target.python == launcher
        installed.append(target.managed_python)
        python.parent.mkdir(parents=True)
        python.symlink_to("/bin/true")

    monkeypatch.setattr(setup, "install_python", install)
    setup.bootstrap(runtime)
    assert installed == ([python] if broken else [])
    setup.bootstrap(runtime)
    assert installed == ([python] if broken else [])
