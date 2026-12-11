from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from socket import create_server
import sys
from threading import Event
from types import SimpleNamespace

import numpy as np
import pytest
import tifffile

from bokehforge.review import runs
from bokehforge.review.stackers import Stacker
from bokehforge.review.stacker_setup import EXE, RunSignal, RunStopped, StackerSetup, run_logged


def test_evaluation_prepares_missing_tools_and_keeps_independent_results(tmp_path, monkeypatch):
    devices = {
        "lapstack": Stacker("lapstack", "Lapstack", "Laplacian pyramid", ()),
        "openfocus": Stacker("openfocus", "OpenFocus", "StackMFF V3", ()),
    }
    batches = runs.Runs(tmp_path, devices)
    scene = SimpleNamespace(id="Demo/scene", frame_ids=(), reference_ids=(),
                            metadata={"recipe_sha256": "test", "recipe": {"loader_sha256": "test"}})
    catalog = SimpleNamespace(scene=lambda scene_id: scene)
    status, pin_reads = [], []

    def setup(tool, log, stop, tell):
        assert not stop.is_set()
        tell(f"Installing {tool.label}")
        status.append(batches.list()[0]["setup"])
        if tool.id == "lapstack":
            raise RuntimeError("test setup failure")
        return sys.executable

    def render(tool, frames, work, log, stop, measure):
        assert tool.id == "openfocus"
        assert tool.executable == sys.executable
        path = work / "rendered.tif"
        tifffile.imwrite(path, np.full((3, 4, 3), 128, dtype=np.uint8), photometric="rgb")
        return path

    monkeypatch.setattr(batches.setup, "prepare", setup)
    monkeypatch.setattr(batches.setup, "refresh_pins", lambda: pin_reads.append(True))
    monkeypatch.setattr(runs, "_render", render)
    assert not any(tool["available"] for tool in batches.tooling())
    run_id = batches.start(catalog, [scene.id], list(devices), {"type": "scene", "label": "Scene"})
    batches.worker.join(timeout=5)
    assert not batches.worker.is_alive()
    assert pin_reads == [True]
    assert status == [
        {"stacker": "lapstack", "message": "Installing Lapstack"},
        {"stacker": "openfocus", "message": "Installing OpenFocus"},
    ]
    summary, = batches.list()
    assert summary["status"] == "completed_with_errors"
    assert (summary["ready"], summary["failed"], summary["total"]) == (1, 1, 2)
    failed, ready = batches.scene_results(run_id, catalog, scene)
    assert failed["status"] == "failed"
    assert "test setup failure" in failed["error"]
    assert "test setup failure" in (batches.directory(run_id) / failed["log"]).read_text()
    assert ready["status"] == "ready"


def test_setup_reuses_checked_tool_without_running_installer(tmp_path, monkeypatch):
    setup = StackerSetup(tmp_path, repo=tmp_path)
    setup.pins = {".submodules/OpenFocus": "abc"}
    tool = Stacker("openfocus", "OpenFocus", "V3", ())
    installs = []

    def install(directory, log, stop, tell):
        installs.append("openfocus")
        return directory / "bin" / "openfocus"

    monkeypatch.setattr(setup, "_openfocus", install)
    monkeypatch.setattr("bokehforge.review.stacker_setup.run_logged", lambda *args, **kwargs: None)
    monkeypatch.setattr("bokehforge.review.stacker_setup.executable", lambda *candidates: str(candidates[0]) if candidates else None)

    assert setup.available(tool) is None
    log = tmp_path / "setup.log"
    expected = tmp_path / "tools/openfocus/abc/bin/openfocus"
    assert setup.prepare(tool, log, RunSignal(), lambda message: None) == str(expected)
    assert setup.prepare(tool, log, RunSignal(), lambda message: None) == str(expected)
    assert installs == ["openfocus"]
    assert Path(expected.parents[1], "ready").read_text() == "bin/openfocus"


def test_setup_lets_cargo_check_pancake_freshness_once_per_batch(tmp_path, monkeypatch):
    setup = StackerSetup(tmp_path, repo=tmp_path)
    work = tmp_path / "pancake"
    work.mkdir()
    (work / "Cargo.toml").touch()
    installed = work / "target/release" / ("pancake-cli" + EXE)
    managed = Stacker("pancake", "Pancake Stacker", "Parfait", (installed,))
    override = Stacker("pancake", "Pancake Stacker", "Parfait", (str(installed),), override=True)
    log, stop = tmp_path / "setup.log", RunSignal()
    commands = []
    monkeypatch.setattr("bokehforge.review.stacker_setup._require", lambda *args: "cargo")
    monkeypatch.setattr("bokehforge.review.stacker_setup.executable", lambda *paths: str(paths[0]))

    def run(command, cwd, *args, **kwargs):
        assert cwd == work
        commands.append(command)

    monkeypatch.setattr("bokehforge.review.stacker_setup.run_logged", run)
    assert setup.prepare(override, log, stop, lambda message: None) == str(installed)
    assert commands == []
    for method in ("parfait", "exposure_fusion"):
        assert setup.prepare(managed.with_options({"method": method}), log, stop, lambda message: None) == str(installed)
    assert commands == [["cargo", "build", "--locked", "--release", "--package", "pancake-cli",
                         "--target-dir", str(work / "target")]] * 2


@pytest.mark.parametrize(("stacker_id", "submodule"), [
    ("lapstack", ".submodules/lapstack"), ("openfocus", ".submodules/OpenFocus"),
])
def test_setup_reuses_current_pin_and_refreshes_when_it_changes(tmp_path, monkeypatch, stacker_id, submodule):
    pins = {submodule: "old"}
    monkeypatch.setattr(StackerSetup, "_read_pins", lambda self: pins.copy())
    setup = StackerSetup(tmp_path, repo=tmp_path)
    old_launcher = tmp_path / "unversioned" / stacker_id
    managed = Stacker(stacker_id, stacker_id, "default", (old_launcher,))
    override = Stacker(stacker_id, stacker_id, "default", (old_launcher,), override=True)
    installs, smoke_checks = [], []

    def install(directory, *args):
        installs.append(directory.name)
        return directory / stacker_id

    monkeypatch.setattr(setup, f"_{stacker_id}", install)
    monkeypatch.setattr("bokehforge.review.stacker_setup.run_logged",
                        lambda cmd, *args, **kwargs: smoke_checks.append(cmd))
    monkeypatch.setattr("bokehforge.review.stacker_setup.executable", lambda *paths: str(paths[0]))

    log, stop = tmp_path / "setup.log", RunSignal()
    assert setup.prepare(override, log, stop, lambda message: None) == str(old_launcher)
    for pin in ("old", "old", "new", "new"):
        pins[submodule] = pin
        setup.refresh_pins()
        expected = tmp_path / "tools" / stacker_id / pin / stacker_id
        assert setup.prepare(managed, log, stop, lambda message: None) == str(expected)
    assert installs == ["old", "new"]
    assert len(smoke_checks) == 2


@pytest.mark.parametrize("stream_output", [False, True])
def test_active_command_wakes_when_run_is_cancelled(tmp_path, stream_output):
    stop = RunSignal()
    reported = Event()

    def report(line):
        assert line.rstrip() == b"progress 1/3"
        reported.set()

    with create_server(("127.0.0.1", 0)) as listener, ThreadPoolExecutor(max_workers=1) as worker:
        listener.settimeout(5)
        port = listener.getsockname()[1]
        program = ("import socket; "
                   f"connection = socket.create_connection(('127.0.0.1', {port})); "
                   "print('progress 1/3', flush=True); "
                   "connection.recv(1)")
        log = tmp_path / "run.log"
        future = worker.submit(run_logged, [sys.executable, "-c", program], tmp_path, log,
                               stop, "Test command", timeout=10, on_output=report if stream_output else None)
        connection, _ = listener.accept()
        with connection:
            if stream_output:
                assert reported.wait(5)
                assert log.read_bytes().splitlines()[-1] == b"progress 1/3"
            stop.set()
            with pytest.raises(RunStopped):
                future.result(timeout=5)
