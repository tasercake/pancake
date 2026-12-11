from argparse import Namespace
from collections import deque
import csv
from gzip import decompress
from hashlib import sha256
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO, StringIO
from itertools import count
from pathlib import Path
import json
from shutil import copyfile
from socket import SO_LINGER, SOL_SOCKET, create_connection
import sqlite3
from struct import pack
import sys
from threading import Event, Thread
from time import sleep
import xml.etree.ElementTree as ET
from zipfile import ZipFile

import numpy as np
from PIL import Image
import pytest
import tifffile
from wsproto import ConnectionType, WSConnection
from wsproto.events import AcceptConnection, Request, TextMessage

from bokehforge.bench import main as bench
from bokehforge.data import lazy
from bokehforge.data._canonical import INFINIGEN_DISTANCES
from bokehforge.review import _helicon, _x11, _zerene, catalog, images, runs, scores
from bokehforge.scoring import SCORE_VERSION
from bokehforge.review import server as review_server
from bokehforge.review.server import Review, ReviewServer
from bokehforge.review.stackers import Stacker


def write_scene(root, level, dataset="Demo"):
    raw = root / "raw" / dataset
    files = {}
    for scene in ("reviewed", "other"):
        for index in range(2):
            relative = f"{scene}/frame{index}.tif"
            image = raw / relative
            image.parent.mkdir(parents=True, exist_ok=True)
            tifffile.imwrite(image, np.full((6, 8, 3), level + index * 0.1, dtype=np.float32),
                             photometric="rgb")
            files[relative] = sha256(image.read_bytes()).hexdigest()
    (raw / "download-manifest.json").write_text(json.dumps({
        "id": dataset, "name": "Demonstration stacks", "status": "available", "layout": "directory_stacks",
        "transfer": "linear", "reference_type": "none",
        "files": [{"path": name, "sha256": digest} for name, digest in files.items()],
    }))


def event_payload(message):
    name, data = message
    return name, json.loads(data)


class ReviewStream:
    def __init__(self, port):
        self.port = port
        self.ws = WSConnection(ConnectionType.CLIENT)
        self.messages = deque()
        self.fragments = []
        self.latest = {}

    def __enter__(self):
        self.client = create_connection(("127.0.0.1", self.port), timeout=8)
        host = f"127.0.0.1:{self.port}"
        self.client.sendall(self.ws.send(Request(host=host, target="/api/events",
                                                extra_headers=[(b"origin", f"http://{host}".encode())])))
        assert isinstance(self.read(), AcceptConnection)
        return self

    def __exit__(self, *_):
        self.client.close()

    def read(self):
        while not self.messages:
            data = self.client.recv(8192)
            assert data, "Review closed the WebSocket"
            self.ws.receive_data(data)
            self.messages.extend(self.ws.events())
        return self.messages.popleft()

    def receive(self):
        while True:
            event = self.read()
            assert isinstance(event, TextMessage), event
            self.fragments.append(event.data)
            if event.message_finished:
                packet = json.loads("".join(self.fragments))
                self.fragments.clear()
                if "event" in packet:
                    self.latest[packet["event"]] = packet["data"]
                return packet

    def expect(self, name, predicate):
        while name not in self.latest or not predicate(self.latest[name]):
            self.receive()
        return self.latest[name]

    def request(self, action, data, request_id=1):
        self.client.sendall(self.ws.send(TextMessage(data=json.dumps({
            "id": request_id, "action": action, "data": data,
        }))))
        while (reply := self.receive()).get("id") != request_id:
            pass
        return reply


def open_review(root, store, *, reload_revision=None, datasets=("Demo",), expected_status="ready"):
    store.mkdir(exist_ok=True)
    config = root / "sources.json"
    config.write_text(json.dumps({"datasets": [{"id": dataset} for dataset in datasets]}))
    app = Review(Namespace(root=root, store=store, dataset=None, config=config, lock=None, no_attention=True,
                           pancake=sys.executable, lapstack=sys.executable,
                           openfocus=None), reload_revision=reload_revision)
    with app.events.subscribe() as (reader, writer):
        reader.settimeout(5)
        while True:
            messages = app.events.take(reader, writer)
            catalog = next((event_payload(message)[1] for message in messages
                            if message[0] == "catalog"), None)
            if catalog is not None and catalog["status"] != "indexing":
                assert catalog["status"] == expected_status, catalog
                break
    return app


def test_staged_tiff_matches_the_serial_writer(tmp_path):
    pixels = np.linspace(-0.01, 1.01, 272 * 513 * 3, dtype=np.float32).reshape(272, 513, 3)
    expected, actual = tmp_path / "serial.tif", tmp_path / "staged.tif"
    tifffile.imwrite(expected, images.srgb_samples(pixels, 16), photometric="rgb",
                     compression="deflate", compressionargs={"level": 2}, maxworkers=1)
    images.stage_frame(actual, pixels)
    with tifffile.TiffFile(actual) as staged:
        assert len(staged.pages[0].dataoffsets) > 1
    assert actual.read_bytes() == expected.read_bytes()


def test_evaluation_retains_per_stacker_failures_and_canonical_outputs(tmp_path, monkeypatch):
    def render(tool, frames, work, log, stop, measure):
        log.parent.mkdir(parents=True, exist_ok=True)
        log.write_text("fixture stacker output")
        if tool.id == "lapstack":
            assert tool.options == {"device": "auto", "align": True, "crop": True}
            assert tool.command(frames, "lapstack.tif") == [
                sys.executable, "--output", "lapstack.tif", "--no-metadata", "--gpu", "--gpu-align", "frames",
            ]
            raise RuntimeError("example exit")
        assert tool.options == {"device": "cpu", "method": "exposure_fusion", "alignment": "auto", "crop": False}
        assert tool.command(frames, "fused.tif")[3:7] == ["--method", "exposure_fusion", "--alignment-mode", "auto"]
        staged = tifffile.imread(work / frames[0])
        assert staged.dtype == np.uint16
        assert np.all(staged > np.uint16(0.25 * 65535))
        delivery = work / "generated.tif"
        copyfile(work / frames[0], delivery)
        return delivery

    monkeypatch.setattr(runs, "_render", render)
    root, store = tmp_path / "data", tmp_path / "review"
    write_scene(root, 0.25)
    app = open_review(root, store)
    assert app.catalog_status["datasets"] == {"Demo": "Demonstration stacks"}
    other, scene = [item["id"] for item in app.scenes]
    with app.events.subscribe() as (reader, writer):
        reader.settimeout(10)
        job = app.start({"scope": "scene", "scene": scene, "stackers": ["pancake", "lapstack"],
                         "options": {"pancake": {"method": "exposure_fusion", "device": "cpu"}}})
        app.runs.worker.join(timeout=10)
        assert not app.runs.worker.is_alive()
        summary, = next(event_payload(packet)[1] for packet in app.events.take(reader, writer)
                        if packet[0] == "runs")
    assert (summary["status"], summary["ready"], summary["failed"]) == ("completed_with_errors", 1, 1)
    assert summary["options"]["pancake"]["device"] == "cpu"
    assert summary["options"]["lapstack"]["device"] == "auto"
    assert summary["methods"]["pancake"] == "Exposure Fusion"
    batch = app.runs.directory(job) / "batches" / summary["batch_id"]
    timing = json.loads((batch / "progress.json").read_text())["timings"]
    assert timing == summary["timings"]
    assert 0 < timing["setup_seconds"] <= timing["wall_seconds"]
    assert timing["stacker_setup_seconds"].keys() == {"lapstack", "pancake"}
    assert all(seconds > 0 for seconds in timing["stacker_setup_seconds"].values())
    phases = json.loads((batch / "timings" / f"{scene}.json").read_text())
    assert 0 < phases["decode_seconds"] + phases["tiff_seconds"] <= phases["staging_seconds"]
    assert phases["staging_seconds"] <= phases["wall_seconds"] <= timing["wall_seconds"]
    assert phases["outputs"]["pancake"]["status"] == "ready"
    assert phases["outputs"]["pancake"]["stacking_seconds"] > 0
    assert phases["outputs"]["pancake"]["saving_seconds"] > 0
    assert "scoring_seconds" not in phases["outputs"]["pancake"]
    assert phases["outputs"]["lapstack"]["status"] == "failed"
    assert phases["outputs"]["lapstack"]["stacking_seconds"] > 0
    assert "saving_seconds" not in phases["outputs"]["lapstack"]

    inspected = app.scene_details(scene, job)
    assert not inspected["references"]
    assert len(inspected["frames"]) == 2
    summary_scene = next(item for item in app.scenes if item["id"] == scene)
    assert summary_scene["first_frame"] == inspected["frames"][0]["id"]
    assert summary_scene["preview_frame"] == inspected["frames"][1]["id"]
    successful, failed = inspected["outputs"]
    assert successful["status"] == "ready"
    assert "benchmark" not in successful
    assert len(successful["artifact_revision"]) == 64
    assert app.scores.worker is None
    assert failed["status"] == "failed" and failed["error"] == "example exit"
    assert all(row["status"] == "outside_scope" for row in app.scene_details(other, job)["outputs"])

    choice = {"run": job, "scene": scene, "stacker": "pancake"}
    with pytest.raises(KeyError, match="ground-truth"):
        app.score_tiles({**choice, "rev": successful["artifact_revision"], "family": "tone", "side": "8"})
    path = app.artifact(choice, "image")
    assert path == store / "runs" / job / "pancake/images" / (scene + ".tif")
    pixels = tifffile.imread(path)
    assert pixels.dtype == np.float32
    assert np.allclose(pixels, 0.25, atol=2e-5)
    mime, preview = app.image({**choice, "size": "native", "rev": successful["artifact_revision"]})
    assert mime == "image/png"
    assert Image.open(BytesIO(preview)).size == (8, 6)

    with pytest.raises(KeyError):
        app.rate({**choice, "stacker": "lapstack", "grade": 5})
    with pytest.raises(ValueError, match="1 to 5"):
        app.rate({**choice, "grade": True})
    app.rate({**choice, "grade": 2})
    comment = 'Sharp edges,\nslight "halo"'
    app.rate({**choice, "grade": 4, "comment": comment})

    catalog_scene = app.catalog.scene(scene)
    result_path = store / "runs" / job / "pancake/results" / (scene + ".json")
    saved = json.loads(result_path.read_text())

    reopened = open_review(root, store)

    def output_with_recipe(converter, loader, helpers):
        recipe = {**catalog_scene.metadata["recipe"], "converter_sha256": converter,
                  "loader_sha256": loader, "shared_helpers_sha256": helpers}
        recipe_hash = sha256(json.dumps(recipe, sort_keys=True).encode()).hexdigest()
        fingerprint = runs.scene_fingerprint(app.catalog, catalog_scene, recipe_sha256=recipe_hash)
        result_path.write_text(json.dumps({**saved, "scene_fingerprint": fingerprint}))
        return reopened.scene_details(scene, job)["outputs"][0]

    old_converter = "f0b9ebf6223225b9ebd0810cbe450a5bd2ecbf3c38955a8be025745f118fc20b"
    old_helpers = "809aeadd11408d266ca92ced254ee61e45a4bf4d2f1ffbb588e456e2f8ca97b6"
    legacy_loader = "fa756299117c6a728d941742abafe6afab5c88c1ee282e80b102c53e083dedb6"
    rust_scorer_loader = "402b8fd8c03e6b23ce67aa9b981c9798312d7f1109fbab0e0f387938c93940d7"
    progress_loader = "e086629e6a1963b5eb89f647dcb19c0326b97adf00fa53d952f980bb0af36ce1"
    progress_helpers = "473e4a8473d1422e9d94638e1c4b18e35984c822c40edddab84c08bff0ee154d"
    native_converter = "2cb7a404d768a107fc03f2f54049559cae6127af8924190f5bd21aca42f377ac"
    native_loader = "9af934c6991ea96d9935d43b932644c38f0a64aae7b927ad37522b6cb3e3061d"
    native_progress_loader = "9b1b4ac560112b38254a3ff44d9a072dbd0a3865608c2d81aa20a7933592f85a"
    d29_aperture_filter = "5a57e04da5c8b1b5df6ff571104826812fee7fc678c6a5caa21c6d49844f8c54"
    expanded_layout_converter = "64439c4205e3a278db010927a7b8937ebb24f1dfbfbc780c0b4dc50fcc370c88"
    expanded_layout_loader = "e4b9521f17877f379701b2e171f03ec1cc0f2304e7d1d1ce0a89f3f5f2c0b75d"
    opaque_alpha_converter = "487a38c135581a1f94d687c0aa73098de4ade16000e6a990ef30664183b93902"
    for identity in (
        ("0" * 64, rust_scorer_loader, old_helpers),
        (old_converter, progress_loader, old_helpers),
    ):
        unrelated = output_with_recipe(*identity)
        assert unrelated["status"] == "different_source" and unrelated["rating"] is None
    for identity in (
        (old_converter, legacy_loader, old_helpers),
        (old_converter, rust_scorer_loader, old_helpers),
        (old_converter, progress_loader, progress_helpers),
        (native_converter, native_loader, old_helpers),
        (native_converter, native_progress_loader, progress_helpers),
        (d29_aperture_filter, native_progress_loader, progress_helpers),
        (expanded_layout_converter, expanded_layout_loader, progress_helpers),
        (opaque_alpha_converter, expanded_layout_loader, progress_helpers),
    ):
        output = output_with_recipe(*identity)
        assert output["status"] == "ready"
        rating = output["rating"]
        assert rating["grade"] == 4 and rating["comment"] == comment
    exported, = csv.DictReader(StringIO(reopened.ratings.export_csv()))
    assert exported["run_id"] == job and exported["scene_id"] == scene
    assert exported["stacker"] == "pancake" and exported["grade"] == "4" and exported["comment"] == comment

    write_scene(root, 0.5)
    changed = open_review(root, store)
    stale = changed.scene_details(scene, job)["outputs"][0]
    assert stale["status"] == "different_source" and stale["rating"] is None
    with pytest.raises(KeyError):
        changed.rate({**choice, "grade": 5})


def test_stacking_in_an_evaluation_pushes_progress_and_reuses_only_matching_outputs(tmp_path, monkeypatch):
    root = tmp_path / "data"
    for dataset in ("Demo", "Second", "Third"):
        write_scene(root, 0.25, dataset)
    app = open_review(root, tmp_path / "review", datasets=("Demo", "Second", "Third"))
    render_calls, staged = [], []
    finish = Event()
    build = "first-build"
    stage = runs.stage_frame

    def stage_frame(path, pixels):
        staged.append(path)
        stage(path, pixels)

    def render(tool, frames, work, log, stop, measure):
        render_calls.append(tool.options)
        measure(1, 3)
        assert finish.wait(8)
        return work / frames[0]

    monkeypatch.setattr(app.runs.setup, "version", lambda tool, path: build)
    monkeypatch.setattr(runs, "stage_frame", stage_frame)
    monkeypatch.setattr(runs, "_render", render)
    demo, demo_other = [scene["id"] for scene in app.scenes if scene["dataset"] == "Demo"]
    second = [scene["id"] for scene in app.scenes if scene["dataset"] == "Second"][0]
    third = [scene["id"] for scene in app.scenes if scene["dataset"] == "Third"][0]
    form = {"scope": "scene", "scene": demo, "stackers": ["pancake"], "options": {"pancake": {"device": "cpu"}}}

    with ReviewServer(("127.0.0.1", 0)) as server:
        server.app = app
        worker = Thread(target=server.serve_forever)
        worker.start()
        client = HTTPConnection("127.0.0.1", server.server_port, timeout=8)

        def post(payload, status=201, path="/api/runs"):
            client.request("POST", path, json.dumps(payload), {"Content-Type": "application/json"})
            response = client.getresponse()
            assert response.status == status
            return json.loads(response.read())

        try:
            with ReviewStream(server.server_port) as events:
                run = post(form)["id"]
                active, = events.expect("runs", lambda items: items and items[0]["steps"] == {"completed": 1, "total": 3})
                assert (active["id"], active["phase"], active["current_scene"], active["current_stacker"]) == (
                    run, "stacking", demo, "pancake")
                with ReviewStream(server.server_port) as reconnected:
                    assert reconnected.expect("runs", bool) == [active]
                post({**form, "run": run}, status=409)
                finish.set()

                def completed(batch_id=None, evaluation=run):
                    records = events.expect("runs", lambda items: any(
                        item["id"] == evaluation and item["status"] != "running" and item["batch_id"] != batch_id
                        for item in items))
                    result = next(item for item in records if item["id"] == evaluation)
                    assert result["status"] == "completed", result
                    return result

                summary = completed()
                batches = app.runs.directory(run) / "batches"
                timing_file = batches / summary["batch_id"] / "timings" / f"{demo}.json"
                saved_timing = timing_file.read_bytes()
                assert render_calls[0]["method"] == "parfait"
                assert summary["methods"]["pancake"] == "Parfait"
                original = {"run": run, "scene": demo, "stacker": "pancake"}
                app.rate({**original, "grade": 4})
                revision = app.scene_details(demo, run)["outputs"][0]["artifact_revision"]

                for selection, counts in [
                    ({"scope": "scenes", "scenes": [second, demo, demo]}, (1, 1)),
                    ({"scope": "dataset", "dataset": "Demo"}, (1, 1)),
                    ({"scope": "datasets", "datasets": ["Demo", "Second", "Second"]}, (1, 3)),
                    ({"scope": "all"}, (2, 4)),
                ]:
                    old_batch = summary["batch_id"]
                    assert post({**form, "run": run, **selection}) == {"id": run}
                    summary = completed(old_batch)
                    assert (summary["ready"], summary["skipped"]) == counts
                assert len(render_calls) == 6 and len(staged) == 12
                assert len(app.runs.list()) == 1
                assert all(app.scene_details(scene, run)["outputs"][0]["status"] == "ready"
                           for scene in (demo_other, second, third))

                post({**form, "run": run, "options": {"pancake": {"crop": False, "device": "cpu", "method": "parfait"}}})
                summary = completed(summary["batch_id"])
                assert (summary["ready"], summary["skipped"]) == (0, 1)
                assert len(staged) == 12
                skipped = json.loads((batches / summary["batch_id"] / "timings" / f"{demo}.json").read_text())
                assert skipped["outputs"] == {"pancake": {"status": "skipped"}}
                assert "staging_seconds" not in skipped
                assert timing_file.read_bytes() == saved_timing

                post({**form, "run": run, "options": {"pancake": {"method": "exposure_fusion", "device": "cpu"}}})
                summary = completed(summary["batch_id"])
                build = "updated-build"
                post({**form, "run": run})
                summary = completed(summary["batch_id"])
                assert (summary["ready"], summary["skipped"]) == (1, 0)
                rows = app.scene_details(demo, run)["outputs"]
                by_id = {row["stacker"]: row for row in rows}
                assert len(by_id) == 3 and len({row["image"] for row in rows}) == 3
                assert {(row["stacker_version"], row["method"]) for row in rows} == {
                    ("first-build", "Parfait"), ("first-build", "Exposure Fusion"), ("updated-build", "Parfait")}
                assert by_id["pancake"]["artifact_revision"] == revision
                assert by_id["pancake"]["rating"]["grade"] == 4
                for row in rows:
                    if row["stacker"] != "pancake":
                        assert row["rating"] is None
                        app.rate({**original, "stacker": row["stacker"], "grade": 5})

                repair = next(row for row in rows if row["stacker_version"] == build)
                app.artifact({**original, "stacker": repair["stacker"]}, "image").unlink()
                post({**form, "run": run})
                summary = completed(summary["batch_id"])
                assert (summary["ready"], summary["skipped"]) == (1, 0)
                assert sum(row["status"] == "ready" for row in app.scene_details(demo, run)["outputs"]) == 3

                separate = post(form)["id"]
                independent = completed(evaluation=separate)
                assert separate != run and (independent["ready"], independent["skipped"]) == (1, 0)
        finally:
            finish.set()
            app.runs.close()
            client.close()
            server.shutdown()
            worker.join()


def test_cancelled_evaluation_records_elapsed_stacker_time(tmp_path, monkeypatch):
    root = tmp_path / "data"
    write_scene(root, 0.25)
    app = open_review(root, tmp_path / "review")
    scene = app.scenes[0]["id"]
    entered = Event()

    def render(tool, frames, work, log, stop, measure):
        entered.set()
        with stop.condition:
            assert stop.condition.wait_for(stop.is_set, 5)
        raise runs.RunStopped()

    monkeypatch.setattr(runs, "_render", render)
    run = app.start({"scope": "scene", "scene": scene, "stackers": ["pancake"]})
    try:
        assert entered.wait(5)
        app.runs.cancel(run)
        app.runs.worker.join(timeout=5)
        assert not app.runs.worker.is_alive()
    finally:
        app.runs.close()

    summary, = app.runs.list()
    assert summary["status"] == "cancelled"
    batch = app.runs.directory(run) / "batches" / summary["batch_id"]
    timings = json.loads((batch / "timings" / f"{scene}.json").read_text())
    output = timings["outputs"]["pancake"]
    assert output["status"] == "cancelled"
    assert 0 < output["stacking_seconds"] < timings["wall_seconds"] <= summary["timings"]["wall_seconds"]
    assert "saving_seconds" not in output


@pytest.mark.parametrize(("old_stacker", "old_method", "old_options"), [
    ("pancake", "Hybrid", {"method": "hybrid"}),
    ("focus-stack", "Complex wavelet", {"align": True}),
    ("shinestacker", "Pyramid", {"method": "pyramid"}),
])
def test_stacking_can_extend_a_legacy_evaluation_without_overwriting_its_output(
    tmp_path, monkeypatch, old_stacker, old_method, old_options,
):
    root, store = tmp_path / "data", tmp_path / "review"
    write_scene(root, 0.25)
    app = open_review(root, store)
    run = "20260101T000000000000Z-a1234567"
    scene = app.scenes[0]["id"]
    base = app.runs.directory(run)
    path = base / old_stacker / "images" / f"{scene}.tif"
    path.parent.mkdir(parents=True)
    tifffile.imwrite(path, np.full((6, 8, 3), 0.5, dtype=np.float32), photometric="rgb")
    (base / "run.json").write_text(json.dumps({
        "schema_version": 1, "id": run, "created_at": "2026-01-01T00:00:00+00:00",
        "scope": {"type": "scene", "label": "Legacy"}, "scene_ids": [scene],
        "stackers": [old_stacker], "methods": {old_stacker: old_method},
        "options": {old_stacker: old_options},
    }))
    (base / "progress.json").write_text(json.dumps({"status": "completed", "total": 1, "ready": 1, "failed": 0}))
    result = base / old_stacker / "results" / f"{scene}.json"
    result.parent.mkdir(parents=True)
    result.write_text(json.dumps({"stacker": old_stacker, "status": "ready", "image": path.relative_to(base).as_posix(),
                                  "scene_fingerprint": runs.scene_fingerprint(app.catalog, app.catalog.scene(scene))}))
    app.rate({"run": run, "scene": scene, "stacker": old_stacker, "grade": 4})
    monkeypatch.setattr(runs, "_render", lambda tool, frames, work, log, stop, measure: work / frames[0])
    try:
        assert app.start({"run": run, "scope": "scene", "scene": scene, "stackers": ["pancake"]}) == run
        app.runs.worker.join(timeout=5)
        summary, = app.runs.list()
        assert (summary["status"], summary["ready"], summary["skipped"]) == ("completed", 1, 0)
    finally:
        app.runs.close()
        app.scores.close()
        app.events.close()
    reopened = open_review(root, store)
    try:
        rows = reopened.scene_details(scene, run)["outputs"]
        legacy, = [row for row in rows if row["stacker"] == old_stacker]
        versioned, = [row for row in rows if row["stacker"] != old_stacker]
        assert legacy["rating"]["grade"] == 4 and "stacker_version" not in legacy
        assert legacy["method"] == old_method and legacy["options"] == old_options
        assert versioned["status"] == "ready" and len(versioned["stacker_version"]) == 64
        assert versioned["rating"] is None and np.all(tifffile.imread(path) == 0.5)
    finally:
        reopened.scores.close()
        reopened.events.close()


def test_review_accepts_machine_hostname_and_same_http_origin(tmp_path, monkeypatch):
    monkeypatch.setattr("bokehforge.review.server.gethostname", lambda: "review-node")
    root = tmp_path / "data"
    write_scene(root, 0.25)
    with ReviewServer(("0.0.0.0", 0)) as server:
        server.app = open_review(root, tmp_path / "review")
        worker = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        worker.start()
        port = server.server_port

        def request(host, origin=None, path="/api/catalog"):
            headers = {"Host": host}
            if origin is not None:
                headers["Origin"] = origin
            client = HTTPConnection("127.0.0.1", port, timeout=3)
            try:
                client.request("GET", path, headers=headers)
                response = client.getresponse()
                return response.status, response.read()
            finally:
                client.close()

        try:
            authority = f"review-node:{port}"
            status, body = request(authority, f"http://{authority}")
            assert status == 200 and json.loads(body)["status"] == "ready"
            assert request(f"127.0.0.1:{port}")[0] == 200
            assert request(f"localhost:{port}")[0] == 200
            assert request(f"other-site.test:{port}")[0] == 403
            assert request(authority, f"http://other-site.test:{port}")[0] == 403
            assert request(authority, path="/api/events")[0] == 403
            assert request(authority, f"http://other-site.test:{port}", "/api/events")[0] == 403
            assert request(authority, f"http://{authority}", "/api/events")[0] == 400
        finally:
            server.shutdown()
            worker.join()


@pytest.mark.parametrize("next_request", [b"", b"GET /"], ids=["idle", "incomplete"])
def test_review_logs_timeouts_only_after_request_starts(next_request, monkeypatch, capsys):
    monkeypatch.setattr(review_server.Handler, "timeout", 0.5)
    with ReviewServer(("127.0.0.1", 0)) as server:
        client = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
        try:
            client.request("GET", "/")
            server.handle_request()
            response = client.getresponse()
            assert response.status == 200 and not response.will_close
            response.read()
            if next_request:
                client.sock.sendall(next_request)
            assert client.sock.recv(1) == b""
        finally:
            client.close()
    stderr = capsys.readouterr().err
    if next_request:
        assert "Request timed out" in stderr
    else:
        assert stderr == ""


def test_review_does_not_log_reset_keep_alive_connections(capsys):
    with ReviewServer(("127.0.0.1", 0)) as server:
        server.daemon_threads = False
        client = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
        try:
            client.request("GET", "/")
            server.handle_request()
            response = client.getresponse()
            assert response.status == 200 and not response.will_close
            response.read()
            linger = pack("HH" if sys.platform == "win32" else "ii", 1, 0)
            client.sock.setsockopt(SOL_SOCKET, SO_LINGER, linger)
        finally:
            client.close()
    assert capsys.readouterr().err == ""


def test_review_still_logs_route_failures(monkeypatch, capsys):
    def fail(*_):
        raise TimeoutError("Catalog operation timed out")

    monkeypatch.setattr(review_server.Handler, "get", fail)
    with ReviewServer(("127.0.0.1", 0)) as server:
        client = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
        try:
            client.request("GET", "/api/catalog")
            server.handle_request()
            response = client.getresponse()
            assert response.status == 500
            assert json.loads(response.read()) == {"error": "Catalog operation timed out"}
        finally:
            client.close()
    stderr = capsys.readouterr().err
    assert "Catalog operation timed out" in stderr
    assert '"GET /api/catalog HTTP/1.1" 500' in stderr


def test_rating_websocket_migrates_and_replays_saves_without_overwriting_newer_edits(tmp_path, monkeypatch):
    root, store = tmp_path / "data", tmp_path / "review"
    write_scene(root, 0.25)
    store.mkdir()
    with sqlite3.connect(store / "ratings.sqlite3") as db:
        db.execute("""
            CREATE TABLE ratings (
                run_id TEXT NOT NULL, scene_id TEXT NOT NULL, stacker TEXT NOT NULL,
                grade INTEGER NOT NULL CHECK (grade BETWEEN 1 AND 5),
                comment TEXT NOT NULL, updated_at TEXT NOT NULL,
                PRIMARY KEY (run_id, scene_id, stacker)
            )
        """)
        db.execute("INSERT INTO ratings VALUES ('old', 'scene', 'pancake', 4, 'legacy', '2026-01-01T00:00:00+00:00')")

    with ReviewServer(("127.0.0.1", 0)) as server:
        server.app = open_review(root, store)
        monkeypatch.setattr(server.app, "artifact", lambda form, key: None)
        worker = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        worker.start()
        choice = {"run": "run", "scene": server.app.scenes[0]["id"], "stacker": "pancake"}
        draft = {**choice, "grade": None, "comment": "Look at the edges 🔍", "expected": None}
        try:
            with ReviewStream(server.server_port) as client, ReviewStream(server.server_port) as observer:
                legacy = client.request("ratings.read", {"run": "old", "scene": "scene"})["data"]["ratings"]["pancake"]
                assert legacy["grade"] == 4 and legacy["comment"] == "legacy"
                saved = client.request("ratings.save", draft)["data"]
                assert saved["grade"] is None and saved["comment"] == draft["comment"]
                observer.expect("ratings", lambda state: state["revision"] == saved["revision"])

            with ReviewStream(server.server_port) as client:
                client.expect("ratings", lambda state: state["revision"] == saved["revision"])
                replay = client.request("ratings.save", draft)["data"]
                assert replay["updated_at"] == saved["updated_at"]
                newer = client.request("ratings.save", {
                    **draft, "grade": 5, "comment": "Crisp detail", "expected": saved["updated_at"],
                })["data"]
                assert newer["updated_at"] > saved["updated_at"]
                rejected = client.request("ratings.save", draft)
                assert rejected["error"] == "This rating changed elsewhere."
                assert rejected["data"]["conflict"]["comment"] == newer["comment"]
                persisted = client.request("ratings.read", choice)["data"]["ratings"]["pancake"]
                assert persisted["grade"] == 5 and persisted["updated_at"] == newer["updated_at"]
        finally:
            server.shutdown()
            worker.join()


def test_review_image_caches_and_revalidates_without_decoding(tmp_path, monkeypatch):
    root, store = tmp_path / "data", tmp_path / "review"
    write_scene(root, 0.25)
    app = open_review(root, store)
    first = app.catalog.scene(app.catalog.scene_ids[0]).frame_ids[0]
    query = {"size": "panel", "frame": first}
    mime, original = app.image(query)
    assert mime in {"image/png", "image/webp"}
    assert Image.open(BytesIO(original)).size == (8, 6)

    def unexpected_inventory(*_args):
        raise AssertionError("A warm review should reuse its verified scene index")

    with monkeypatch.context() as patch:
        patch.setattr(lazy, "_native_inventory", unexpected_inventory)
        warmed = open_review(root, store)
    assert warmed.catalog.scene_ids == app.catalog.scene_ids
    assert warmed.catalog.frame(first) == app.catalog.frame(first)

    def unexpected_decode(*_args):
        pytest.fail("A warm preview should not read the original")

    monkeypatch.setattr(warmed.frame_decoder, "decode", unexpected_decode)
    assert warmed.image(query) == (mime, original)

    with ReviewServer(("127.0.0.1", 0)) as server:
        server.app = warmed
        worker = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        worker.start()
        client = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
        path = f"/api/image?size=panel&frame={first}&v={warmed.image_version}"
        try:
            client.request("GET", path)
            response = client.getresponse()
            assert response.status == 200 and response.read() == original
            assert "private" in response.headers["Cache-Control"]
            assert "immutable" in response.headers["Cache-Control"]
            etag = response.headers["ETag"]

            client.request("GET", path, headers={"If-None-Match": "W/" + etag})
            response = client.getresponse()
            assert response.status == 304 and response.read() == b""
            assert response.headers["ETag"] == etag
        finally:
            client.close()
            server.shutdown()
            worker.join()

    write_scene(root, 0.5)
    changed = open_review(root, store)
    assert changed.image(query)[1] != original


@pytest.mark.parametrize("change", ["cache", "manifest", "native"])
def test_review_rebuilds_an_invalid_scene_index(tmp_path, monkeypatch, change):
    root, store = tmp_path / "data", tmp_path / "review"
    write_scene(root, 0.25)
    cold = open_review(root, store)
    scene_id = cold.catalog.scene_ids[0]
    with monkeypatch.context() as patch:
        inventory = lazy._native_inventory
        scans = []

        def record_scan(*args):
            scans.append(args[1]["id"])
            return inventory(*args)

        patch.setattr(lazy, "_native_inventory", record_scan)
        if change == "cache":
            index_path, = (store / catalog.INDEX_DIRECTORY).glob("*.index")
            index_path.write_bytes(index_path.read_bytes()[:-1])
        elif change == "manifest":
            manifest = root / "raw/Demo/download-manifest.json"
            manifest.write_text(json.dumps({**json.loads(manifest.read_text()), "transfer": "srgb_assumed"}))
        else:
            native = root / "raw/Demo/other/frame0.tif"
            content = native.read_bytes()
            native.write_bytes(content[:-1] + bytes([content[-1] ^ 1]))

        reopened = open_review(root, store, expected_status="error" if change == "native" else "ready")
        assert scans == ["Demo"]
    if change == "native":
        assert "mismatched source SHA-256" in reopened.catalog_status["error"]
        assert not reopened.scenes
    elif change == "manifest":
        assert reopened.catalog.scene(scene_id).metadata["recipe"]["transfer"] == "srgb_assumed"
    else:
        assert reopened.catalog.scene(scene_id) == cold.catalog.scene(scene_id)


def test_review_opens_cached_scenes_while_another_dataset_is_verified(tmp_path, monkeypatch):
    root, store = tmp_path / "data", tmp_path / "review"
    write_scene(root, 0.25)
    original = open_review(root, store)
    write_scene(root, 0.5, dataset="Another")
    config = original.args.config
    config.write_text(json.dumps({"datasets": [{"id": "Another"}, {"id": "Demo"}]}))
    verify = Event()
    inventory = lazy._native_inventory

    def pause_verification(raw, source, progress):
        assert source["id"] == "Another"
        progress("verifying")
        assert verify.wait(8), "The review did not expose its cached scenes"
        return inventory(raw, source, progress)

    monkeypatch.setattr(lazy, "_native_inventory", pause_verification)
    with ReviewServer(("127.0.0.1", 0)) as server:
        server.app = Review(Namespace(**{**vars(original.args), "dataset": None}))
        worker = Thread(target=server.serve_forever)
        worker.start()
        try:
            with ReviewStream(server.server_port) as events:
                partial = events.expect("catalog", lambda data: bool(data.get("scenes")))
                assert partial["status"] == "indexing"
                assert partial["scenes"] == original.scenes
                events.expect("catalog-progress", lambda data: data and data["phase"] == "verifying")
                frame = partial["scenes"][0]["first_frame"]
                assert server.app.image({"frame": frame, "size": "panel"})[1]
                verify.set()
                completed = events.expect("catalog", lambda data: data["status"] == "ready")
                assert {scene["dataset"] for scene in completed["scenes"]} == {"Another", "Demo"}
        finally:
            verify.set()
            server.shutdown()
            worker.join()


@pytest.mark.parametrize("valid_checksum", [True, False])
def test_review_pushes_catalog_progress_and_replays_the_current_step(tmp_path, monkeypatch, valid_checksum):
    root = tmp_path / "data"
    native = root / "raw/Demo/source.zip"
    native.parent.mkdir(parents=True)
    chunk = 4 * 1024 * 1024
    with BytesIO() as frame:
        Image.new("RGB", (4, 3)).save(frame, "PNG")
        with ZipFile(native, "w") as archive:
            archive.writestr("readme.txt", b" " * chunk)
            archive.writestr("stack/1.png", frame.getvalue())
            archive.writestr("stack/2.png", frame.getvalue())
    checksum = sha256(native.read_bytes()) if valid_checksum else sha256(b"wrong")
    native.with_name("download-manifest.json").write_text(json.dumps({
        "id": "Demo", "status": "available", "layout": "archive_stacks", "reference_type": "none",
        "files": [{"path": native.name, "sha256": checksum.hexdigest()}],
    }))
    config = tmp_path / "sources.json"
    config.write_text(json.dumps({"datasets": [{"id": "Demo"}]}))
    store = tmp_path / "review"
    store.mkdir()

    finish_verification, finish_archive = Event(), Event()
    digest, inventory = lazy.digest, lazy._archive_inventory

    def pause_after_first_chunk(path, *, progress):
        def update(received):
            progress(received)
            if received == chunk:
                assert finish_verification.wait(6), "Checksum test did not release the reader"
        return digest(path, progress=update)

    def pause_after_first_entry(asset, relative, progress):
        def update(*, completed, total):
            progress(completed=completed, total=total)
            if completed == 1:
                assert finish_archive.wait(6), "Archive test did not release the reader"
        yield from inventory(asset, relative, update)

    monkeypatch.setattr(lazy, "digest", pause_after_first_chunk)
    monkeypatch.setattr(lazy, "_archive_inventory", pause_after_first_entry)
    monkeypatch.setattr(review_server, "monotonic", count().__next__)
    with ReviewServer(("127.0.0.1", 0)) as server:
        server.app = Review(Namespace(root=root, store=store, dataset=["Demo"], config=config, lock=None,
                                      no_attention=True, pancake=None, lapstack=None, openfocus=None))
        worker = Thread(target=server.serve_forever)
        worker.start()
        try:
            with ReviewStream(server.server_port) as events:
                verifying = events.expect("catalog-progress", lambda item: item and item["completed"] == chunk)
                assert verifying == {"phase": "verifying", "dataset": "Demo", "file": "source.zip",
                                     "completed": chunk, "total": native.stat().st_size}

            with ReviewStream(server.server_port) as events:
                assert events.expect("catalog-progress", lambda item: bool(item)) == verifying
                finish_verification.set()
                if valid_checksum:
                    inspecting = events.expect("catalog-progress", lambda item: item and item["phase"] == "archive"
                                               and item["completed"] == 1)
                    assert inspecting["total"] == 3
                    finish_archive.set()
                final = events.expect("catalog", lambda item: item["status"] != "indexing")
                assert events.expect("catalog-progress", lambda item: item is None) is None
                if valid_checksum:
                    assert final["status"] == "ready" and len(final["scenes"]) == 1
                else:
                    assert final["status"] == "error" and "mismatched source SHA-256" in final["error"]
        finally:
            finish_verification.set()
            finish_archive.set()
            server.shutdown()
            worker.join()


def test_review_downloads_missing_data_while_existing_scenes_remain_open(tmp_path):
    gate = Event()
    stream = BytesIO()
    tifffile.imwrite(stream, np.full((1024, 1024, 3), 128, np.uint8), photometric="rgb")
    source = stream.getvalue()
    chunk = 1024 * 1024

    class Origin(BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Length", str(len(source)))
            self.end_headers()
            self.wfile.write(source[:chunk])
            sleep(0.6)
            self.wfile.write(source[chunk:2 * chunk])
            if gate.wait(10):
                self.wfile.write(source[2 * chunk:])

        def log_message(self, *args):
            pass

    root = tmp_path / "data"
    store = tmp_path / "review"
    store.mkdir()
    write_scene(root, 0.25)

    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as origin, ReviewServer(("127.0.0.1", 0)) as server:
        url = f"http://127.0.0.1:{origin.server_port}/frame"
        config = tmp_path / "sources.json"
        config.write_text(json.dumps({"defaults": {"reserve_gib": 0}, "datasets": [
            {"id": "Demo"},
            {"id": "New", "name": "New scenes", "provider": "files", "layout": "directory_stacks",
             "transfer": "srgb_assumed", "reference_type": "none",
             "files": [{"path": f"stack/{name}.tif", "url": url, "size": len(source),
                        "sha256": sha256(source).hexdigest()} for name in ("near", "far")]},
        ]}))
        server.app = Review(Namespace(root=root, store=store, dataset=["Demo", "New"], config=config, lock=None, no_attention=True,
                                      pancake=None, lapstack=None, openfocus=None))
        origin_thread = Thread(target=origin.serve_forever, daemon=True)
        review_thread = Thread(target=server.serve_forever, daemon=True)
        origin_thread.start()
        review_thread.start()

        def request(path, method="GET"):
            client = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
            try:
                payload = "{}" if method == "POST" else None
                client.request(method, path, body=payload, headers={"Content-Type": "application/json"})
                response = client.getresponse()
                return response.status, json.loads(response.read())
            finally:
                client.close()

        try:
            with ReviewStream(server.server_port) as events:
                before = events.expect("catalog", lambda item: item["status"] == "ready")
                events.expect("download", lambda item: not item["indexing"])
                assert before["missing"] == {"New": "New scenes"}
                assert set(before["datasets"]) == {"Demo"}
                assert request("/api/download", "POST")[0] == 202
                assert request("/api/download", "POST")[0] == 409
                live = events.expect("download", lambda item: item["received"] > 0 and item["rate"])
                assert live["status"] == "running"
                assert live["total"] == len(source) * 2
                assert 0 < live["received"] < live["total"]
                assert live["seconds_remaining"] > 0
                assert not (root / "raw/New/download-manifest.json").exists()
                assert request("/api/scene?scene=" + before["scenes"][0]["id"])[0] == 200

                gate.set()
                after = events.expect("catalog", lambda item: item["status"] == "ready" and not item["missing"])
                finished = events.expect("download", lambda item: item["status"] == "complete")
                assert set(after["datasets"]) == {"Demo", "New"}
                assert after["revision"] > before["revision"]
                assert finished["received"] == finished["total"]
                assert {item["dataset"] for item in after["scenes"]} == {"Demo", "New"}

            # A reconnect receives snapshots even after the source has gone idle.
            with ReviewStream(server.server_port) as events:
                assert events.expect("catalog", lambda item: item["revision"] == after["revision"]) == after
                assert events.expect("download", lambda item: not item["indexing"])["status"] == "complete"
        finally:
            gate.set()
            server.app.downloads.close()
            server.shutdown()
            origin.shutdown()
            review_thread.join()
            origin_thread.join()


def test_running_review_keeps_one_version_of_static_assets(tmp_path, monkeypatch):
    for filename, _ in review_server.ASSETS.values():
        asset = tmp_path / filename
        asset.parent.mkdir(parents=True, exist_ok=True)
        asset.write_text("old " + filename)
    monkeypatch.setattr(review_server, "STATIC", tmp_path)
    payload = b"const savedAsset = 'saved Gaussian PLY';\n" * 100
    (tmp_path / "app.js").write_bytes(payload)

    with ReviewServer(("127.0.0.1", 0)) as server:
        (tmp_path / "app.js").write_text("new app")
        worker = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        worker.start()
        client = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
        try:
            client.request("GET", "/app.js", headers={"Accept-Encoding": "gzip, deflate"})
            response = client.getresponse()
            assert response.status == 200
            assert response.getheader("Content-Encoding") == "gzip"
            assert response.getheader("Vary") == "Accept-Encoding"
            assert decompress(response.read()) == payload
            etag = response.getheader("ETag")
            client.request("GET", "/app.js", headers={"If-None-Match": etag})
            response = client.getresponse()
            assert response.status == 304
            assert response.getheader("Vary") == "Accept-Encoding"
            assert response.read() == b""
            client.request("GET", "/app.js", headers={"Accept-Encoding": "gzip;q=0, *;q=1"})
            response = client.getresponse()
            assert response.status == 200
            assert response.getheader("Content-Encoding") is None
            assert response.read() == payload
        finally:
            client.close()
            server.shutdown()
            worker.join()


def test_development_asset_reload_pushes_the_revision_served_in_html(tmp_path, monkeypatch):
    static = tmp_path / "static"
    static.mkdir()
    (static / "index.html").write_text("<html><head></head></html>")
    script = static / "app.js"
    script.write_text("old script")
    monkeypatch.setattr(review_server, "STATIC", static)
    monkeypatch.setattr(review_server, "ASSETS", {
        "/": ("index.html", "text/html"), "/app.js": ("app.js", "text/javascript"),
    })
    root = tmp_path / "data"
    write_scene(root, 0.25)
    with ReviewServer(("127.0.0.1", 0)) as server:
        server.refresh_assets()
        server.app = open_review(root, tmp_path / "review", reload_revision=server.reload_revision)
        worker = Thread(target=server.serve_forever)
        worker.start()
        client = HTTPConnection("127.0.0.1", server.server_port, timeout=3)

        def read(path):
            client.request("GET", path)
            response = client.getresponse()
            assert response.status == 200
            return response.read()

        try:
            with ReviewStream(server.server_port) as events:
                assert events.receive() == {"event": "reload", "data": server.reload_revision}
                original = server.reload_revision
                assert f'content="{original}"'.encode() in read("/")
                script.write_text("new script")
                server.refresh_assets()
                updated = events.expect("reload", lambda revision: revision != original)
                assert f'content="{updated}"'.encode() in read("/")
                assert read("/app.js") == b"new script"
                server.refresh_assets()
            with ReviewStream(server.server_port) as events:
                assert events.expect("reload", bool) == updated
        finally:
            client.close()
            server.shutdown()
            worker.join()


def test_development_reload_waits_for_an_active_evaluation(tmp_path, monkeypatch):
    rendering, finish, waiting = Event(), Event(), Event()

    def render(tool, frames, work, log, stop, measure):
        rendering.set()
        assert finish.wait(5)
        return work / frames[0]

    monkeypatch.setattr(runs, "_render", render)
    root = tmp_path / "data"
    write_scene(root, 0.25)
    app = open_review(root, tmp_path / "review")
    evaluation = {"scope": "scene", "scene": app.scenes[0]["id"], "stackers": ["pancake"]}
    app.start(evaluation)
    join = app.runs.worker.join

    def join_job():
        waiting.set()
        join()

    monkeypatch.setattr(app.runs.worker, "join", join_job)
    reloader = Thread(target=app.wait_for_jobs)
    try:
        assert rendering.wait(5)
        reloader.start()
        assert waiting.wait(5)
        assert reloader.is_alive()
        with pytest.raises(RuntimeError, match="waiting to reload"):
            app.start(evaluation)
    finally:
        finish.set()
        join(5)
        if reloader.ident is not None:
            reloader.join(5)
        app.scores.close()
        app.events.close()
    assert not reloader.is_alive()
    assert app.runs.list()[0]["status"] == "completed"


def test_review_serves_bundled_fonts_and_notices():
    fonts = ("IBMPlexMono-Regular.ttf", "IBMPlexMono-SemiBold.ttf",
             "SpaceGrotesk-Regular.ttf", "SpaceGrotesk-SemiBold.ttf")
    with ReviewServer(("127.0.0.1", 0)) as server:
        worker = Thread(target=server.serve_forever)
        worker.start()
        client = HTTPConnection("127.0.0.1", server.server_port, timeout=3)
        try:
            client.request("GET", "/style.css")
            stylesheet = client.getresponse().read().decode()
            for font in fonts:
                path = f"/fonts/{font}"
                assert f'url("{path}")' in stylesheet
                client.request("GET", path)
                response = client.getresponse()
                assert response.status == 200 and response.headers["Content-Type"] == "font/ttf"
                assert response.read().startswith(b"\x00\x01\x00\x00")
            for notice in ("IBMPlexMono-OFL.txt", "SpaceGrotesk-OFL.txt"):
                client.request("GET", f"/fonts/{notice}")
                response = client.getresponse()
                assert response.status == 200
                assert b"SIL OPEN FONT LICENSE" in response.read()
        finally:
            client.close()
            server.shutdown()
            worker.join()


def test_linux_lists_stackers_and_rejects_invalid_settings(tmp_path, monkeypatch):
    monkeypatch.setattr(_zerene.platform, "system", lambda: "Linux")
    monkeypatch.setattr(Path, "home", classmethod(lambda cls: tmp_path))
    monkeypatch.setenv("WINEPREFIX", str(tmp_path / "empty-prefix"))
    root, store = tmp_path / "data", tmp_path / "review"
    write_scene(root, 0.25)
    app = open_review(root, store)
    tools = {tool["id"]: tool for tool in app.catalog_data()["stackers"]}
    assert set(tools) == {"pancake", "lapstack", "openfocus", "zerene", "helicon"}
    assert not tools["zerene"]["available"]
    assert not tools["helicon"]["available"] and "Wine" in tools["helicon"]["setup_hint"]
    for stacker in ("pancake", "lapstack", "openfocus"):
        assert tools[stacker]["options"]["device"]["default"] == "auto"
    alignment = tools["pancake"]["options"]["alignment"]
    assert alignment["default"] == "auto"
    assert alignment["choices"] == {"auto": "Auto", "off": "Off"}
    crop = tools["pancake"]["options"]["crop"]
    assert crop["default"] is True
    assert crop["method_defaults"] == {"exposure_fusion": False}
    assert tools["openfocus"]["options"]["alignment"]["default"] == "openfocus"

    pancake = app.runs.stackers["pancake"]
    frames = ["frames/000000.tif", "frames/000001.tif"]
    assert "--auto-crop" in pancake.command(frames, "pancake.tif")
    assert "--auto-crop" not in pancake.with_options({"crop": False}).command(frames, "pancake.tif")
    exposure = pancake.with_options({"method": "exposure_fusion"})
    assert "--auto-crop" not in exposure.command(frames, "pancake.tif")
    openfocus = app.runs.stackers["openfocus"]
    for options, expected in (({}, "openfocus"), ({"alignment": "none"}, "none")):
        command = openfocus.with_options(options).command(frames, "openfocus.tif")
        assert command[command.index("--align") + 1] == expected

    form = {"scope": "scene", "scene": app.scenes[0]["id"], "stackers": ["lapstack"]}
    for retired in ("focus-stack", "shinestacker"):
        with pytest.raises(ValueError, match="supported stacker"):
            app.start({**form, "stackers": [retired]})
    with pytest.raises(ValueError, match="selected stacking programs"):
        app.start({**form, "options": {"pancake": {"device": "cpu"}}})
    with pytest.raises(ValueError, match="Invalid settings"):
        app.start({**form, "options": {"lapstack": {"flag": "--align-only"}}})
    for align in ("true", 1, None):
        with pytest.raises(ValueError, match="Align frames"):
            app.start({**form, "options": {"lapstack": {"align": align}}})
    assert app.runs.list() == []


@pytest.mark.parametrize(
    ("system", "display"),
    [("Darwin", None), ("Linux", ":0"), ("Linux", None), ("Windows", None)],
    ids=["macos", "linux-desktop", "linux-headless", "windows"],
)
def test_helicon_uses_the_local_installation_and_saves_a_reviewable_stack(tmp_path, monkeypatch, system, display):
    home = tmp_path / "User Home"
    programs = tmp_path / "Program Files"
    data_home = home / ".local/share"
    prefix = data_home / "wineprefixes/helicon-focus"
    monkeypatch.setattr(_helicon.platform, "system", lambda: system)
    monkeypatch.setattr(Path, "home", classmethod(lambda cls: home))
    monkeypatch.setenv("ProgramFiles", str(programs))
    monkeypatch.delenv("ProgramW6432", raising=False)
    monkeypatch.setenv("XDG_DATA_HOME", str(data_home))
    monkeypatch.delenv("WINEPREFIX", raising=False)
    monkeypatch.delenv("WINELOADER", raising=False)
    monkeypatch.setattr(_x11, "which", lambda program: None)
    if display is None:
        monkeypatch.delenv("DISPLAY", raising=False)
    else:
        monkeypatch.setenv("DISPLAY", display)
    headless = system == "Linux" and display is None
    installed = {
        "Darwin": home / "Applications/HeliconFocus.app/Contents/MacOS/HeliconFocus",
        "Linux": prefix / "drive_c/Program Files/Helicon Software/Helicon Focus 9/HeliconFocus.exe",
        "Windows": programs / "Helicon Software/Helicon Focus 9/HeliconFocus.exe",
    }[system]
    installed.parent.mkdir(parents=True)
    installed.write_bytes(b"Helicon test binary")
    installed.chmod(0o644 if system == "Linux" else 0o755)
    if system != "Darwin":
        older = installed.parent.with_name("Helicon Focus 8") / installed.name
        older.parent.mkdir()
        older.write_bytes(b"Older Helicon test binary")
        older.chmod(installed.stat().st_mode)
    command_prefix = [str(installed)]
    if system == "Linux":
        wine = prefix / "runtime/bin/wine"
        wine.parent.mkdir(parents=True)
        for executable in (wine, wine.with_name("wineserver")):
            executable.touch()
            executable.chmod(0o755)
        monkeypatch.setattr(_helicon, "which", lambda program: str(wine) if program == str(wine) else None)
        command_prefix.insert(0, str(wine))

    def local_helicon(command, work, log, stop, label, *, timeout, env):
        assert command == [*command_prefix, "-silent", "-noprogress", "frames", "-save:helicon.tif",
                           "-mp:1", "-sp:5", "-sort:asc", "-rp:12", "-va:0", "-ha:0", "-ra:0", "-ma:0"]
        assert timeout == 3600 and label == "Helicon Focus"
        if system == "Linux":
            assert env["WINEPREFIX"] == str(prefix)
            assert env["WINELOADER"] == str(wine)
            assert env["WINESERVER"] == str(wine.with_name("wineserver"))
        else:
            assert env is None
        first, second = sorted((work / "frames").iterdir())
        assert [first.name, second.name] == ["000000.tif", "000001.tif"]
        assert tifffile.imread(first).dtype == np.uint16
        copyfile(first, work / "helicon.tif")
        log.parent.mkdir(parents=True)
        log.write_text("Helicon test log")

    monkeypatch.setattr(runs, "run_logged", local_helicon)
    root, store = tmp_path / "data", tmp_path / "Review Store"
    write_scene(root, 0.25)
    app = open_review(root, store)
    if headless:
        missing = next(tool for tool in app.catalog_data()["stackers"] if tool["id"] == "helicon")
        assert not missing["available"] and "Xvfb" in missing["setup_hint"]
        xvfb_runner = str(tmp_path / "xvfb-run")
        programs = {"xvfb-run": xvfb_runner, "Xvfb": "/usr/bin/Xvfb", "xauth": "/usr/bin/xauth"}
        monkeypatch.setattr(_x11, "which", programs.get)
        command_prefix[:0] = [xvfb_runner, "-a", "-f", "helicon-Xauthority"]
    tool = next(tool for tool in app.catalog_data()["stackers"] if tool["id"] == "helicon")
    assert tool["available"] and tool["options"]["method"]["default"] == "b"
    scene = app.scenes[0]["id"]
    options = {"method": "b", "align": False, "radius": 12, "smoothing": 5}
    job = app.start({"scope": "scene", "scene": scene, "stackers": ["helicon"], "options": {"helicon": options}})
    app.runs.worker.join(timeout=5)
    assert not app.runs.worker.is_alive()
    summary, = app.runs.list()
    assert summary["status"] == "completed" and summary["ready"] == 1, summary
    assert summary["options"]["helicon"] == options
    choice = {"run": job, "scene": scene, "stacker": "helicon"}
    pixels = tifffile.imread(app.artifact(choice, "image"))
    assert pixels.dtype == np.float32 and np.allclose(pixels, 0.25, atol=2e-5)
    app.rate({**choice, "grade": 4})
    result, = app.scene_details(scene, job)["outputs"]
    assert result["rating"]["grade"] == 4


def test_helicon_pyramid_ignores_radius_and_reports_a_missing_tiff(tmp_path, monkeypatch):
    monkeypatch.setattr(_helicon.platform, "system", lambda: "Darwin")
    bundle = tmp_path / "Custom Helicon.app"
    installed = bundle / "Contents/MacOS/HeliconFocus"
    installed.parent.mkdir(parents=True)
    installed.touch()
    installed.chmod(0o755)
    assert _helicon.available(_helicon.candidates(str(bundle))) == str(installed)

    tool = Stacker("helicon", "Helicon Focus", "Method B", (), executable=str(installed))
    method_c = tool.with_options({"method": "c", "radius": 10})
    assert method_c.options == tool.with_options({"method": "c", "radius": 30}).options

    def no_delivery(command, *_args, **_kwargs):
        assert "-mp:2" in command and not any(arg.startswith("-rp:") for arg in command)

    monkeypatch.setattr(runs, "run_logged", no_delivery)
    with pytest.raises(ValueError, match="did not save a TIFF"):
        runs._render(method_c, [], tmp_path, tmp_path / "helicon.log", None, None)


@pytest.mark.parametrize(
    ("system", "display"),
    [("Darwin", None), ("Linux", ":0"), ("Linux", None), ("Windows", None)],
    ids=["macos", "linux-desktop", "linux-headless", "windows"],
)
def test_zerene_uses_a_local_batch_and_normalizes_the_output(tmp_path, monkeypatch, system, display):
    home = tmp_path / "User Home"
    appdata = tmp_path / "AppData"
    monkeypatch.setattr(_zerene.platform, "system", lambda: system)
    monkeypatch.setattr(Path, "home", classmethod(lambda cls: home))
    monkeypatch.setattr(_x11, "which", lambda program: None)
    monkeypatch.setenv("APPDATA", str(appdata))
    if display is None:
        monkeypatch.delenv("DISPLAY", raising=False)
    else:
        monkeypatch.setenv("DISPLAY", display)
    headless = system == "Linux" and display is None
    xvfb_runner = str(tmp_path / "xvfb-run")
    preferences = {
        "Darwin": home / "Library/Preferences/ZereneStacker",
        "Linux": home / ".ZereneStacker",
        "Windows": appdata / "ZereneStacker",
    }[system]
    preferences.mkdir(parents=True)
    java = preferences / ("java.exe" if system == "Windows" else "java")
    java.touch()
    launch = preferences / "zerenstk.launchcmd"
    java_launcher = java.with_name("javaw.exe") if system == "Windows" else java
    recorded = f'"{java_launcher}" -classpath "Local Zerene Jar" {_zerene.MAIN_CLASS} -ignored'
    launch.write_text(recorded, encoding="utf-16" if system == "Windows" else "utf-8")
    if system == "Windows":
        def windows_argv(text):
            assert text == recorded
            return [str(java_launcher), "-classpath", "Local Zerene Jar", _zerene.MAIN_CLASS, "-ignored"]

        monkeypatch.setattr(_zerene, "_windows_argv", windows_argv)

    def local_java(command, work, log, stop, label, *, timeout):
        if headless:
            assert command[:4] == [xvfb_runner, "-a", "-f", str(Path("zerene/Xauthority"))]
            command = command[4:]
        assert command[:3] == [str(java), "-classpath", "Local Zerene Jar"]
        assert ("-Dapple.awt.BackgroundOnly=true" in command) == (system == "Darwin")
        assert "-ignored" not in command and timeout == 3600
        batch, first, second = command[command.index("-batchScript") + 1:]
        assert first == str(work / "frames/000000.tif")
        assert second == str(work / "frames/000001.tif")
        assert tifffile.imread(first).dtype == np.uint16
        task = ET.parse(batch).find(".//Task")
        assert task.find("TaskIndicatorCode").attrib["value"] == "2"
        preferences = {entry.tag: entry.attrib["value"] for entry in task.find("Preferences")}
        assert preferences["DepthMapControl.ContrastThresholdPercentile"] == "67.5"
        assert preferences["DepthMapControl.EstimationRadius"] == "13"
        assert preferences["DepthMapControl.SmoothingRadius"] == "5"
        assert preferences["AlignmentControl.AddNewFilesAsAlreadyAligned"] == "true"
        output = Path(task.find("OutputImagesDesignatedFolder").attrib["value"])
        copyfile(first, output / "Zerene_dmap.tif")
        log.parent.mkdir(parents=True)
        log.write_text("Zerene test log")

    monkeypatch.setattr(runs, "run_logged", local_java)
    root, store = tmp_path / "data", tmp_path / "review"
    write_scene(root, 0.25)
    app = open_review(root, store)
    if headless:
        missing = next(tool for tool in app.catalog_data()["stackers"] if tool["id"] == "zerene")
        assert not missing["available"] and "Xvfb" in missing["setup_hint"]
        programs = {"xvfb-run": xvfb_runner, "Xvfb": "/usr/bin/Xvfb", "xauth": "/usr/bin/xauth"}
        monkeypatch.setattr(_x11, "which", programs.get)
    tool = next(tool for tool in app.catalog_data()["stackers"] if tool["id"] == "zerene")
    assert tool["available"] and tool["options"]["method"]["default"] == "pmax"
    scene = app.scenes[0]["id"]
    options = {"method": "dmap", "align": False, "dmap_percentile": 67.5, "dmap_estimation_radius": 13}
    job = app.start({"scope": "scene", "scene": scene, "stackers": ["zerene"], "options": {"zerene": options}})
    app.runs.worker.join(timeout=5)
    assert not app.runs.worker.is_alive()
    summary, = app.runs.list()
    assert summary["status"] == "completed", summary
    assert summary["options"]["zerene"] == {**options, "dmap_smoothing_radius": 5}
    choice = {"run": job, "scene": scene, "stacker": "zerene"}
    pixels = tifffile.imread(app.artifact(choice, "image"))
    assert pixels.dtype == np.float32 and np.allclose(pixels, 0.25, atol=2e-5)
    app.rate({**choice, "grade": 4})
    result, = app.scene_details(scene, job)["outputs"]
    assert result["rating"]["grade"] == 4


def test_review_pushes_and_caches_the_unweighted_benchmark_score(tmp_path, monkeypatch):
    root, store = tmp_path / "data", tmp_path / "review"
    raw = root / "raw/Demo"
    folder = raw / "a1_0"
    folder.mkdir(parents=True)
    inputs = [f"image_ap_1.40_fd_{distance:.2f}.png" for distance in INFINIGEN_DISTANCES]
    files = []
    for name in [*inputs, "image_all_in_focus.png"]:
        image = folder / name
        Image.fromarray(np.full((6, 8, 3), 64, dtype=np.uint8)).save(image)
        files.append({"path": image.relative_to(raw).as_posix(), "sha256": sha256(image.read_bytes()).hexdigest()})
    (raw / "download-manifest.json").write_text(json.dumps({
        "id": "Demo", "status": "available", "layout": "infinigen_defocus", "transfer": "linear",
        "reference_type": "rendered_all_in_focus", "files": files,
    }))

    def render(tool, frames, work, log, stop, measure):
        delivery = work / "generated.tif"
        tifffile.imwrite(delivery, np.full((6, 8, 3), 32000, dtype=np.uint16), photometric="rgb")
        return delivery

    started, gate = Event(), Event()
    calls = []
    score_saved = scores.score_saved_output

    def delayed_score(catalog, scene, path, *, details, **options):
        calls.append(details)
        started.set()
        assert gate.wait(5)
        return score_saved(catalog, scene, path, details=details, device="cpu", **options)

    monkeypatch.setattr(runs, "_render", render)
    monkeypatch.setattr(scores, "score_saved_output", delayed_score)
    app = open_review(root, store)
    reopened = None
    try:
        scene = app.scenes[0]["id"]
        run = app.start({"scope": "scene", "scene": scene, "stackers": ["pancake"]})
        assert started.wait(5)
        active, = app.runs.list()
        assert active["status"] == "running" and active["scoring"] == "pancake"
        assert active["explain_score"]
        gate.set()
        app.runs.worker.join(timeout=5)
        assert not app.runs.worker.is_alive()
        completed, = app.runs.list()
        assert completed["status"] == "completed" and completed["diagnostics_failed"] == 0
        batch = app.runs.directory(run) / "batches" / completed["batch_id"]
        timing = json.loads((batch / "timings" / f"{scene}.json").read_text())["outputs"]["pancake"]
        assert 0 < timing["diagnostic_json_seconds"] <= timing["scoring_seconds"]

        result, = app.scene_details(scene, run)["outputs"]
        assert result["status"] == "ready"
        assert result["benchmark"]["status"] == "ok"
        assert "recorded_benchmark" not in result
        saved_explanation = json.loads((app.runs.directory(run) / result["score_explanation_path"]).read_text())
        assert len(saved_explanation["placements"][0]["comparison"]["tile_grids"]) == 8
        assert saved_explanation["detail_level"] == "full"
        score = result["benchmark"]["score"]
        assert 0 < score < 100
        assert result["benchmark"]["profile"] == SCORE_VERSION
        assert result["artifact_revision"] == result["benchmark"]["artifact_revision"]
        assert calls == ["full"]
        comparison = result["benchmark"]["explanation"]["placements"][0]["comparison"]
        assert len(comparison["families"]) == 6 and "tile_grids" not in comparison
        path = app.artifact({"run": run, "scene": scene, "stacker": "pancake"}, "image")
        report = tmp_path / "benchmark"
        assert bench(["--root", str(root), "--config", str(root / "sources.json"), "--candidate-dir",
                      str(path.parents[1]), "--output", str(report), "--device", "cpu", "--no-attention"]) == 0
        benchmark_row, = json.loads((report / "report.json").read_text())["scenes"]
        assert benchmark_row["scene_score"] == score
        assert benchmark_row["alignment"] == result["benchmark"]["alignment"]

        reopened = open_review(root, store)
        assert reopened.scene_details(scene, run)["outputs"][0]["benchmark"] == result["benchmark"]
        assert reopened.scores.worker is None

        query = {"run": run, "scene": scene, "stacker": "pancake",
                 "rev": result["benchmark"]["artifact_revision"], "family": "tone", "side": "8"}
        with reopened.events.subscribe() as (reader, writer):
            reader.settimeout(5)
            assert reopened.score_tiles(query)["status"] == "pending"
            while ("scores", 1) not in map(event_payload, reopened.events.take(reader, writer)):
                pass
        tiles = reopened.score_tiles(query)
        assert tiles["artifact_revision"] == query["rev"]
        assert tiles["family"] == "tone" and tiles["grid"]["x_edges"] == [0, 8]
        assert len(tiles["grid"]["values"]) == 1 and tiles["grid"]["values"][0] > 0
        assert "grids" not in tiles and "explanation" not in tiles
        other = reopened.score_tiles({**query, "family": "color", "side": "32"})
        assert other["family"] == "color" and other["grid"]["tile_size"] == 32
        assert calls == ["full"]

        crop = path.with_suffix(".replacement.tif")
        tifffile.imwrite(crop, tifffile.imread(path)[:, :-1], photometric="rgb")
        crop.replace(path)
        assert reopened.score_tiles(query)["status"] == "stale"
        with pytest.raises(ValueError, match="evaluation image changed"):
            reopened.image(query)
        with reopened.events.subscribe() as (reader, writer):
            reader.settimeout(5)
            assert reopened.scene_details(scene, run)["outputs"][0]["benchmark"]["status"] == "pending"
            while ("scores", 2) not in map(event_payload, reopened.events.take(reader, writer)):
                pass
        cropped, = reopened.scene_details(scene, run)["outputs"]
        assert cropped["benchmark"]["status"] == "ok"
        assert 0 < cropped["benchmark"]["score"] < score
        assert cropped["benchmark"]["alignment"]["placements"][0]["coverage"] == 7 / 8
        assert calls == ["full", "summary"]

        reopened.scores.close()
        receipt = path.parents[2] / "scores" / f"{scene}.json"
        saved = json.loads(receipt.read_text())
        saved["identity"][0] = "reference-fidelity-v3"
        saved["result"]["profile"] = "reference-fidelity-v3"
        receipt.write_text(json.dumps(saved))
        reopened = open_review(root, store)
        with reopened.events.subscribe() as (reader, writer):
            reader.settimeout(5)
            assert reopened.scene_details(scene, run)["outputs"][0]["benchmark"]["status"] == "pending"
            while ("scores", 1) not in map(event_payload, reopened.events.take(reader, writer)):
                pass
        assert reopened.scene_details(scene, run)["outputs"][0]["benchmark"] == cropped["benchmark"]
        assert calls == ["full", "summary", "summary"]
    finally:
        gate.set()
        app.scores.close()
        if reopened is not None:
            reopened.scores.close()
