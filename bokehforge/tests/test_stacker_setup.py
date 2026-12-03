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
        "focus-stack": Stacker("focus-stack", "focus-stack", "Wavelet", ()),
        "openfocus": Stacker("openfocus", "OpenFocus", "StackMFF V3", ()),
    }
    batches = runs.Runs(tmp_path, devices)
    scene = SimpleNamespace(id="Demo/scene", frame_ids=(), reference_ids=(),
                            metadata={"recipe_sha256": "test", "recipe": {"loader_sha256": "test"}})
    catalog = SimpleNamespace(scene=lambda scene_id: scene)
    status = []

    def setup(tool, log, stop, tell):
        assert not stop.is_set()
        tell(f"Installing {tool.label}")
        status.append(batches.list()[0]["setup"])
        if tool.id == "focus-stack":
            raise RuntimeError("test setup failure")
        return sys.executable

    def render(tool, frames, work, log, stop, measure):
        assert tool.id == "openfocus"
        assert tool.executable == sys.executable
        path = work / "rendered.tif"
        tifffile.imwrite(path, np.full((3, 4, 3), 128, dtype=np.uint8), photometric="rgb")
        return path

    monkeypatch.setattr(batches.setup, "prepare", setup)
    monkeypatch.setattr(runs, "_render", render)
    assert not any(tool["available"] for tool in batches.tooling())
    run_id = batches.start(catalog, [scene.id], list(devices), {"type": "scene", "label": "Scene"})
    batches.worker.join(timeout=5)
    assert not batches.worker.is_alive()
    assert status == [
        {"stacker": "focus-stack", "message": "Installing focus-stack"},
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

    def install(tool, directory, log, stop, tell):
        installs.append(tool.id)
        return directory / "bin" / "openfocus"

    monkeypatch.setattr(setup, "_python_stacker", install)
    monkeypatch.setattr("bokehforge.review.stacker_setup.run_logged", lambda *args, **kwargs: None)
    monkeypatch.setattr("bokehforge.review.stacker_setup.executable", lambda *candidates: str(candidates[0]) if candidates else None)

    assert setup.available(tool) is None
    log = tmp_path / "setup.log"
    expected = tmp_path / "tools/openfocus/abc/bin/openfocus"
    assert setup.prepare(tool, log, RunSignal(), lambda message: None) == str(expected)
    assert setup.prepare(tool, log, RunSignal(), lambda message: None) == str(expected)
    assert installs == ["openfocus"]
    assert Path(expected.parents[1], "ready").read_text() == "bin/openfocus"


def test_setup_refreshes_a_managed_pancake_build_only_if_parfait_is_missing(tmp_path, monkeypatch):
    setup = StackerSetup(tmp_path, repo=tmp_path)
    manifest = tmp_path / "pancake/Cargo.toml"
    manifest.parent.mkdir()
    manifest.touch()
    executable_name = "pancake-cli" + EXE
    installed = tmp_path / "pancake/target/release" / executable_name
    managed = Stacker("pancake", "Pancake Stacker", "Parfait", (installed, executable_name))
    override = Stacker("pancake", "Pancake Stacker", "Parfait", (str(installed),))
    log, stop, messages = tmp_path / "setup.log", RunSignal(), []
    probes, builds = [], []
    monkeypatch.setattr(setup, "available", lambda tool: str(installed))

    def run(command, *args, **kwargs):
        if command[1:] == ["--method", "parfait", "--help"]:
            probes.append(command[0])
            if not builds:
                raise RuntimeError("unknown method")

    def build(*args):
        builds.append(installed)
        return installed

    monkeypatch.setattr("bokehforge.review.stacker_setup.run_logged", run)
    monkeypatch.setattr(setup, "_pancake", build)

    assert setup.prepare(override.with_options({}), log, stop, messages.append) == str(installed)
    assert setup.prepare(managed.with_options({"method": "hybrid"}), log, stop, messages.append) == str(installed)
    assert probes == [] and builds == []

    assert setup.prepare(managed.with_options({}), log, stop, messages.append) == str(installed)
    assert setup.prepare(managed.with_options({}), log, stop, messages.append) == str(installed)
    assert builds == [installed]
    assert probes == [str(installed), str(installed)]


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
