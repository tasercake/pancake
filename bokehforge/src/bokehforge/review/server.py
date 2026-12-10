"""Serve Stackroom over HTTP."""

import argparse
from contextlib import suppress
from dataclasses import dataclass
from functools import partial
from gzip import compress
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from ipaddress import ip_address
import json
from os import fstat
from pathlib import Path
import re
from secrets import token_hex
from socket import gethostname, socket
import sys
from tempfile import TemporaryFile
from threading import Lock, Thread
from time import monotonic
from urllib.parse import parse_qs, urlsplit

from ..bench import has_benchmark_reference
from ..data._config import DEFAULT_CONFIG, data_root
from ..data._synth import DATASET_SYNTH, SYNTH_NAME
from .catalog import CachedIndex, local_sources, SceneIndex
from .downloads import Downloads
from .events import Events
from .images import (
    DecodedFrames, PREVIEW_VERSION, PreviewCache, ReviewFrameDecoder, SIZES,
    output_identity, output_pixels, output_revision, preview, preview_mime,
)
from .ratings import RatingConflict, Ratings, UNCONDITIONAL
from .runs import Runs, lock_store
from .scores import Scores
from .splat_library import file_revision, read_ply_header, write_render_ply
from .splats import Splats
from .stacker_setup import REPO
from .stackers import configured_stackers
from .websocket import MessageError, serve_websocket

STATIC = Path(__file__).with_name("static")
ASSETS = {"/": ("index.html", "text/html; charset=utf-8"),
          "/splats": ("splats.html", "text/html; charset=utf-8"),
          "/splats.js": ("splats.js", "text/javascript; charset=utf-8"),
          "/splat-viewer.js": ("splat-viewer.js", "text/javascript; charset=utf-8"),
          "/splat-render.js": ("splat-render.js", "text/javascript; charset=utf-8"),
          "/splat-render.html": ("splat-render.html", "text/html; charset=utf-8"),
          "/splats.css": ("splats.css", "text/css; charset=utf-8"),
          "/appearance.js": ("appearance.js", "text/javascript; charset=utf-8"),
          "/app.js": ("app.js", "text/javascript; charset=utf-8"),
          "/view-state.js": ("view-state.js", "text/javascript; charset=utf-8"),
          "/rail.js": ("rail.js", "text/javascript; charset=utf-8"),
          "/rating-autosave.js": ("rating-autosave.js", "text/javascript; charset=utf-8"),
          "/workspace-socket.js": ("workspace-socket.js", "text/javascript; charset=utf-8"),
          "/score-explanation.js": ("score-explanation.js", "text/javascript; charset=utf-8"),
          "/score-overlay.js": ("score-overlay.js", "text/javascript; charset=utf-8"),
          "/heatmap-colors.js": ("heatmap-colors.js", "text/javascript; charset=utf-8"),
          "/style.css": ("style.css", "text/css; charset=utf-8"),
          "/fonts/IBMPlexMono-Regular.ttf": ("fonts/IBMPlexMono-Regular.ttf", "font/ttf"),
          "/fonts/IBMPlexMono-SemiBold.ttf": ("fonts/IBMPlexMono-SemiBold.ttf", "font/ttf"),
          "/fonts/SpaceGrotesk-Regular.ttf": ("fonts/SpaceGrotesk-Regular.ttf", "font/ttf"),
          "/fonts/SpaceGrotesk-SemiBold.ttf": ("fonts/SpaceGrotesk-SemiBold.ttf", "font/ttf"),
          "/fonts/IBMPlexMono-OFL.txt": ("fonts/IBMPlexMono-OFL.txt", "text/plain; charset=utf-8"),
          "/fonts/SpaceGrotesk-OFL.txt": ("fonts/SpaceGrotesk-OFL.txt", "text/plain; charset=utf-8")}
ALL_INTERFACES = "0.0.0.0"
CLIENT_DISCONNECTS = (BrokenPipeError, ConnectionAbortedError, ConnectionResetError)


def accepts_gzip(header):
    qualities = {}
    for choice in header.split(","):
        coding, *parameters = choice.lower().split(";")
        quality = 1.0
        for parameter in parameters:
            name, _, value = parameter.partition("=")
            if name.strip() == "q":
                try:
                    quality = float(value)
                except ValueError:
                    quality = 0.0
        qualities[coding.strip()] = quality
    return qualities.get("gzip", qualities.get("*", 0.0)) > 0


def etag_matches(header, etag):
    tag = etag.removeprefix("W/")
    return any(value.strip().removeprefix("W/") in {tag, "*"} for value in header.split(","))


@dataclass(frozen=True)
class StaticAsset:
    mime: str
    body: bytes
    gzipped: bytes | None
    etag: str

    @classmethod
    def prepare(cls, mime, body):
        gzipped = compress(body, compresslevel=6, mtime=0) if len(body) >= 1024 else None
        return cls(mime, body, gzipped if gzipped and len(gzipped) < len(body) else None,
                   f'W/"{sha256(body).hexdigest()}"')


def file_range(header, size):
    match = re.fullmatch(r"bytes=(\d{0,20})-(\d{0,20})", header.strip())
    if match is None or not any(match.groups()) or size == 0:
        raise ValueError("Invalid byte range")
    start, end = match.groups()
    first = int(start) if start else max(0, size - int(end))
    last = min(size - 1, int(end)) if start and end else size - 1
    if first > last:
        raise ValueError("Byte range is outside the file")
    return first, last


class CatalogPending(RuntimeError):
    pass


class Review:
    def __init__(self, args, *, reload_revision=None):
        self.args = args
        self._catalog_state = (None, {"status": "indexing", "root": str(args.root), "revision": 0, "missing": {}})
        self.catalog_lock = Lock()
        self.jobs_lock = Lock()
        self.draining_jobs = False
        self.indexing = False
        self.refresh_requested = False
        self.events = Events()
        if reload_revision is not None:
            self.events.publish("reload", lambda: reload_revision)
        self.splats = Splats(args, self.events)
        self.scores = Scores(self.publish_scores, attention=not getattr(args, "no_attention", False))
        self.runs = Runs(args.store, configured_stackers(args), self.publish_runs, record_score=self.scores.record)
        self.ratings = Ratings(args.store)
        self.rating_lock = Lock()
        self.rating_revision = 0
        self.image_version = token_hex(8)
        self.previews = PreviewCache(args.store)
        self.decoded = DecodedFrames()
        self.frame_decoder = ReviewFrameDecoder()
        self.downloads = Downloads(args.root, args.config or DEFAULT_CONFIG, args.lock,
                                   self.refresh_catalog, self.publish_download)
        self.publish_runs()
        self.publish_scores()
        self.events.publish("ratings", self.rating_state)
        self.events.publish("catalog", self.catalog_data)
        self.refresh_catalog()

    @property
    def catalog(self):
        return self._catalog_state[0]

    @property
    def catalog_status(self):
        return self._catalog_state[1]

    @property
    def scenes(self):
        return self.catalog_status.get("scenes", [])

    def catalog_data(self):
        return {**self.catalog_status, "stackers": self.runs.tooling(), "image_version": self.image_version}

    def publish_runs(self):
        self.events.publish("runs", self.runs.list)

    def publish_scores(self):
        self.events.publish("scores", lambda: self.scores.revision)

    def publish_download(self):
        self.events.publish("download", self.download_status)

    def refresh_catalog(self):
        with self.catalog_lock:
            self.refresh_requested = True
            if not self.indexing:
                self.indexing = True
                Thread(target=self._index, daemon=True, name="bokehforge-catalog").start()
        self.publish_download()

    def _index(self):
        while True:
            with self.catalog_lock:
                self.refresh_requested = False
            self._load()
            with self.catalog_lock:
                pending = self.refresh_requested
                if not pending:
                    self.events.publish("catalog-progress", lambda: None)
                self.indexing = pending
            self.publish_download()
            if not pending:
                return

    def _load(self):
        last_task, last_update = None, 0

        def progress(phase, *, dataset=None, file=None, completed=None, total=None):
            nonlocal last_task, last_update
            task = (phase, dataset, total is not None)
            now = monotonic()
            # Large datasets can yield thousands of updates. Changes of phase,
            # dataset, or progress mode still reach the UI immediately.
            if task == last_task and now - last_update < 0.25:
                return
            last_task, last_update = task, now
            self.events.publish("catalog-progress", lambda: {
                "phase": phase, "dataset": dataset, "file": file, "completed": completed, "total": total,
            })

        try:
            progress("discovering")
            present, missing, errors = local_sources(self.args, progress)
        except Exception as exc:
            catalog, status = self._catalog_state
            self._publish_catalog(catalog, {**status, "status": "ready" if self.scenes else "error",
                                            "missing": {}, "error": str(exc)})
            return

        ready, pending = {}, {}
        for dataset_id, source in present.items():
            try:
                index = CachedIndex(self.args.store, source)
                catalog = index.load()
                if catalog is None:
                    pending[dataset_id] = index
                else:
                    ready[dataset_id] = catalog
            except Exception as exc:
                errors[dataset_id] = str(exc)

        if ready and pending:
            self._publish_indexes(ready, present, missing, errors, indexing=True)
        for position, (dataset_id, index) in enumerate(pending.items(), 1):
            try:
                ready[dataset_id] = index.build(self.args, partial(progress, dataset=dataset_id))
            except Exception as exc:
                errors[dataset_id] = str(exc)
                continue
            if position < len(pending):
                self._publish_indexes(ready, present, missing, errors, indexing=True)
        self._publish_indexes(ready, present, missing, errors)

    def _publish_indexes(self, indexes, sources, missing, errors, *, indexing=False):
        catalog = SceneIndex.combine(indexes) if indexes else None
        entries = []
        if catalog is not None:
            for scene_id in catalog.scene_ids:
                scene = catalog.scene(scene_id)
                entries.append({
                    "id": scene.id, "name": scene.metadata["source_scene_id"],
                    "dataset": scene.metadata["dataset_id"], "frames": len(scene.frame_ids),
                    "first_frame": scene.frame_ids[0],
                    "first_reference": next(iter(scene.reference_ids), None),
                    "preview_frame": scene.frame_ids[len(scene.frame_ids) // 2],
                })
        if indexing:
            status = "indexing"
        elif entries:
            status = "ready"
        elif errors:
            status = "error"
        else:
            status = "missing" if missing and not indexes else "empty"
        summary = {"status": status, "missing": missing, "scenes": entries,
                   "datasets": {dataset_id: sources[dataset_id].name for dataset_id in sorted(indexes)}}
        if errors:
            summary["error"] = "\n".join(f"{dataset_id}: {error}" for dataset_id, error in errors.items())
        self._publish_catalog(catalog, summary)

    def _publish_catalog(self, catalog, status):
        summary = {**status, "root": str(self.args.root), "revision": self.catalog_status["revision"] + 1}
        self._catalog_state = (catalog, summary)
        self.events.publish("catalog", self.catalog_data)

    def download_status(self):
        catalog = self.catalog_status
        return {**self.downloads.snapshot(), "indexing": self.indexing,
                "catalog_revision": catalog["revision"], "missing": catalog["missing"],
                "catalog_error": catalog.get("error")}

    def start_download(self):
        if self.indexing:
            raise RuntimeError("Wait for Stackroom to check the local datasets")
        with self.jobs_lock:
            self.check_job_start()
            self.downloads.start(tuple(self.catalog_status["missing"]))
        return self.download_status()

    def require_catalog(self):
        catalog, status = self._catalog_state
        if catalog is None:
            raise CatalogPending(status.get("error", "The scene catalog is unavailable"))
        return catalog

    def scene_details(self, scene_id, run_id):
        catalog = self.require_catalog()
        scene = catalog.scene(scene_id)
        ratings = self.ratings.get(run_id, scene.id) if run_id else {}
        outputs = self.runs.scene_results(run_id, catalog, scene)
        benchmark_supported = has_benchmark_reference(scene)
        for result in outputs:
            ready = result["status"] == "ready"
            result["rating"] = ratings.get(result["stacker"]) if ready else None
            if not ready:
                continue
            directory = self.runs.directory(run_id)
            if benchmark_supported:
                benchmark = self.scores.get(catalog, scene, directory, result)
                result["benchmark"] = benchmark
                result["artifact_revision"] = benchmark.get("artifact_revision")
            else:
                with suppress(OSError):
                    result["artifact_revision"] = output_revision(output_identity(directory / result["image"]))
            result.pop("recorded_benchmark", None)
        return {"frames": [self.frame_info(catalog, frame_id) for frame_id in scene.frame_ids],
                "references": [self.frame_info(catalog, frame_id) for frame_id in scene.reference_ids],
                "reference_type": scene.metadata["reference_type"],
                "reference_semantics": scene.metadata["reference_semantics"],
                "outputs": outputs}

    @staticmethod
    def frame_info(catalog, frame_id):
        frame = catalog.frame(frame_id)
        return {"id": frame_id, "name": frame.source_path.split("/")[-1].split("::")[-1],
                "page": frame.page + 1, **frame.metadata}

    def artifact(self, query, key):
        catalog = self.require_catalog()
        scene = catalog.scene(query["scene"])
        run_id = query["run"]
        for row in self.runs.scene_results(run_id, catalog, scene):
            if row["stacker"] == query["stacker"] and key in row:
                return self.runs.directory(run_id) / row[key]
        raise KeyError(f"Evaluation {key} unavailable")

    def _score_output(self, query):
        catalog = self.require_catalog()
        scene = catalog.scene(query["scene"])
        if not has_benchmark_reference(scene):
            raise KeyError("Benchmark overlays require a supported RGB ground-truth image")
        run_id = query["run"]
        result = next((row for row in self.runs.scene_results(run_id, catalog, scene)
                       if row["stacker"] == query["stacker"] and row["status"] == "ready"), None)
        if result is None:
            raise KeyError("Evaluation output unavailable")
        return catalog, scene, self.runs.directory(run_id), result

    def score_tiles(self, query):
        return self.scores.tiles(*self._score_output(query), query["rev"], query["family"], int(query["side"]))

    def score_attention(self, query):
        return self.scores.attention_overlay(*self._score_output(query), query["rev"])

    def image_target(self, query):
        catalog = self.require_catalog()
        variant = query.get("size", "fit")
        if variant not in SIZES:
            raise ValueError("Unknown image size")
        if "frame" in query:
            frame_id = query["frame"]
            frame = catalog.frame(frame_id)
            recipe = catalog.scene(frame.scene_id).metadata["recipe_sha256"]
            identity = (frame.asset_sha256, frame.source_sha256, frame.page, recipe)
            def read():
                return self.frame_decoder.decode(frame).data
        else:
            path = self.artifact(query, "image")
            identity = output_identity(path)
            if "rev" in query and query["rev"] != output_revision(identity):
                raise ValueError("The evaluation image changed. Reload its scene for the current version.")
            def read():
                pixels = output_pixels(path)
                if output_identity(path) != identity:
                    raise ValueError("The evaluation image changed while loading.")
                return pixels
        return variant, identity, read

    def image(self, query):
        """Render an image for internal callers."""
        variant, identity, read = self.image_target(query)
        key = self.image_key(variant, identity)
        return preview_mime(variant), self.image_body(key, variant, identity, read)

    @staticmethod
    def image_key(variant, identity):
        parts = (PREVIEW_VERSION, variant, preview_mime(variant), identity)
        return sha256(json.dumps(parts).encode()).hexdigest()

    def image_body(self, key, variant, identity, read, background=False):
        return self.previews.render(
            key, lambda: preview(self.decoded.get(identity, read), variant),
            background=background or variant == "thumb", persistent=variant != "native",
        )

    def start(self, form):
        catalog = self.require_catalog()
        kind = form["scope"]
        if kind == "scene":
            scene = catalog.scene(form["scene"])
            scene_ids = [scene.id]
            label = scene.metadata["source_scene_id"]
        elif kind == "scenes":
            selected = self._selection(form["scenes"], "scenes")
            for scene_id in selected:
                catalog.scene(scene_id)
            scene_ids = [scene_id for scene_id in catalog.scene_ids if scene_id in selected]
            label = f"{len(scene_ids)} selected scenes"
        elif kind in ("dataset", "datasets"):
            selected = self._selection([form["dataset"]] if kind == "dataset" else form["datasets"], "datasets")
            datasets = {scene_id: catalog.scene(scene_id).metadata["dataset_id"] for scene_id in catalog.scene_ids}
            if selected.difference(datasets.values()):
                raise ValueError("Select indexed datasets")
            scene_ids = [scene_id for scene_id in catalog.scene_ids
                         if datasets[scene_id] in selected]
            if len(selected) == 1:
                dataset_id, = selected
                label = self.catalog_status.get("datasets", {}).get(dataset_id, dataset_id)
            else:
                label = f"{len(selected)} selected datasets"
        elif kind == "all":
            label = "All datasets"
            scene_ids = catalog.scene_ids
        else:
            raise ValueError("Unknown evaluation scope")
        if not scene_ids:
            raise ValueError("No scenes found for this scope")
        stackers = form["stackers"]
        if not isinstance(stackers, list) or any(not isinstance(key, str) for key in stackers):
            raise ValueError("Stackers must be a list of supported IDs")
        options = form.get("options", {})
        if not isinstance(options, dict):
            raise ValueError("Stacker settings must be an object")
        with self.jobs_lock:
            self.check_job_start()
            return self.runs.start(catalog, scene_ids, stackers, {"type": kind, "label": label}, options,
                                   run_id=form.get("run"))

    @staticmethod
    def _selection(value, name):
        if not isinstance(value, list) or not value or any(not isinstance(key, str) for key in value):
            raise ValueError(f"Select one or more {name}")
        return set(value)

    def check_job_start(self):
        if self.draining_jobs:
            raise RuntimeError("Stackroom is waiting to reload")

    def wait_for_jobs(self):
        with self.jobs_lock:
            self.draining_jobs = True
            workers = (self.runs.worker, self.downloads.worker)
        running = [worker for worker in workers if worker is not None and worker.is_alive()]
        if running:
            print("Stackroom reload · waiting for the current evaluation or download", flush=True)
        for worker in running:
            worker.join()

    def rating_state(self):
        return {"version": self.image_version, "revision": self.rating_revision}

    def rate(self, form):
        self.artifact(form, "image")
        expected = form.get("expected", UNCONDITIONAL)
        if expected is not UNCONDITIONAL and expected is not None and not isinstance(expected, str):
            raise ValueError("Invalid rating version")
        with self.rating_lock:
            rating = self.ratings.save(form["run"], form["scene"], form["stacker"], form["grade"],
                                       form.get("comment", ""), expected=expected)
            self.rating_revision += 1
            self.events.publish("ratings", self.rating_state)
            return {**rating, **self.rating_state()}

    def scene_ratings(self, run, scene):
        with self.rating_lock:
            return {"ratings": self.ratings.get(run, scene), **self.rating_state()}

    def socket_rate(self, form):
        if "expected" not in form:
            raise ValueError("Supply the last saved rating version")
        try:
            return self.rate(form)
        except RatingConflict as exc:
            raise MessageError(str(exc), {"conflict": exc.rating}) from exc


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 10
    disable_nagle_algorithm = True

    def handle_one_request(self):
        # Waiting for the first byte is idle time. Once a request starts, let
        # the standard handler report any timeout while reading or serving it.
        try:
            pending = self.rfile.peek(1)
        except TimeoutError:
            pending = b""
        if pending:
            super().handle_one_request()
        else:
            self.close_connection = True

    def do_GET(self):
        self.handle_request(self.get)

    def do_POST(self):
        self.close_connection = True
        self.handle_request(self.post)

    def handle_request(self, route):
        host = self.headers.get("Host", "").lower()
        port = self.server.server_port
        destination = self.connection.getsockname()[0]
        names = self.server.review_hosts | {destination}
        if ip_address(destination).is_loopback:
            names.add("localhost")
        # Trust the literal destination of this connection and configured names.
        # A hostname that merely resolves here could be used for DNS rebinding.
        if port == 80:
            host = host.removesuffix(":80")
        else:
            names = {f"{name}:{port}" for name in names}
        if host not in names:
            self.json(403, {"error": "Use this computer's hostname or IP address and the review port"})
            return
        origin = self.headers.get("Origin")
        if origin is not None and origin != f"http://{host}":
            self.json(403, {"error": "Cross-origin request refused"})
            return
        self.review_host = host
        try:
            parts = urlsplit(self.path)
            route(parts.path, {key: values[-1] for key, values in parse_qs(parts.query).items()})
        except CLIENT_DISCONNECTS:
            raise
        except KeyError as exc:
            self.json(404, {"error": str(exc.args[0])})
        except CatalogPending as exc:
            self.json(503, {"error": str(exc)})
        except (ValueError, TypeError) as exc:
            self.json(400, {"error": str(exc)})
        except Exception as exc:
            self.log_error("%s", exc)
            self.json(500, {"error": str(exc)})

    def get(self, path, query):
        asset = self.server.assets.get(path)
        if asset is not None:
            self.send_static(asset)
            return
        app = self.server.app
        if path == "/api/events":
            if self.headers.get("Origin") is None:
                self.json(403, {"error": "Workspace events require a same-origin browser request"})
                return
            serve_websocket(self, app.events, {
                "ratings.read": lambda form: app.scene_ratings(form["run"], form["scene"]),
                "ratings.save": app.socket_rate,
            })
        elif path == "/api/catalog":
            self.json(200, app.catalog_data())
        elif path == "/api/download":
            self.json(200, app.download_status())
        elif path == "/api/runs":
            self.json(200, app.runs.list())
        elif path == "/api/scene":
            self.json(200, app.scene_details(query["scene"], query.get("run")))
        elif path == "/api/score-tiles":
            result = app.score_tiles(query)
            self.json(202 if result["status"] == "pending" else 200, result)
        elif path == "/api/score-attention":
            result = app.score_attention(query)
            self.json(202 if result["status"] == "pending" else 200, result)
        elif path == "/api/image":
            self.send_image(app, query)
        elif path == "/api/log":
            log = app.artifact(query, "log")
            with log.open("rb") as handle:
                handle.seek(max(0, log.stat().st_size - 24000))
                body = handle.read().decode("utf-8", errors="replace").encode()
            self.send(200, "text/plain; charset=utf-8", body)
        elif path == "/api/ratings.csv":
            self.send(200, "text/csv; charset=utf-8", app.ratings.export_csv().encode(),
                      filename="stackroom-ratings.csv")
        elif path == "/api/splats":
            self.json(200, app.splats.assets())
        elif path == "/api/splats/methods":
            self.json(200, app.splats.methods())
        elif path == "/api/splats/asset":
            self.json(200, app.splats.detail(query["id"]))
        elif path == "/api/splats/render":
            if self.headers.get("Origin") is None:
                self.json(403, {"error": "The splat viewport requires a same-origin connection."})
                return
            app.splats.render(self, query["id"], query.get("v"), query.get("mesh"))
        elif path == "/api/splats/worker":
            app.splats.views.local_worker(self, query["session"]).serve_worker(self)
        elif path == "/api/splats/still":
            session = app.splats.views.get(query["session"])
            self.send(200, "image/webp", session.still(int(query["revision"]), query["quality"]))
        elif path == "/api/splats/file":
            self.send_splat_file(app, query)
        elif path == "/api/splats/log":
            self.send(200, "text/plain; charset=utf-8", app.splats.log(query["id"]))
        else:
            raise KeyError("Page not found")

    def send_static(self, asset):
        gzipped = asset.gzipped is not None and accepts_gzip(self.headers.get("Accept-Encoding", ""))
        body = asset.gzipped if gzipped else asset.body
        unchanged = etag_matches(self.headers.get("If-None-Match", ""), asset.etag)
        self.send_headers(304 if unchanged else 200, asset.mime, 0 if unchanged else len(body),
                          cache="private, no-cache", etag=asset.etag,
                          content_encoding="gzip" if gzipped else None,
                          vary="Accept-Encoding" if asset.gzipped is not None else None)
        if not unchanged:
            self.wfile.write(body)

    def send_splat_file(self, app, query):
        part = query.get("part", "ply")
        requested_version = query.get("v")
        session = None
        if "session" in query:
            session = app.splats.views.local_worker(self, query["session"])
            if query["id"] != session.asset["id"]:
                raise KeyError("The renderer is viewing a different asset")
        file = app.splats.file(query["id"], part)
        filename = f"{query['id']}{file.suffix.lower()}" if query.get("download") == "1" else None
        mime = "model/gltf-binary" if part == "mesh" else "application/octet-stream"
        try:
            stream = file.open("rb")
        except FileNotFoundError as exc:
            raise KeyError("Splat asset file unavailable") from exc
        with stream:
            stat = fstat(stream.fileno())
            size, revision = stat.st_size, file_revision(stat)
            if session is not None:
                expected = session.asset["mesh_version" if part == "mesh" else "ply_version"]
                if requested_version != expected or revision != expected:
                    raise KeyError("The Gaussian asset changed while opening the viewport")
                if part == "ply":
                    header = read_ply_header(stream)
                    if header.encoding != "binary_little_endian":
                        with TemporaryFile() as converted:
                            write_render_ply(stream, converted, header)
                            converted_size = converted.tell()
                            self.send_headers(200, mime, converted_size)
                            self.connection.sendfile(converted, offset=0, count=converted_size)
                        return
                    stream.seek(0)
            etag = f'"{revision}"'
            if filename:
                cache = "no-store"
            elif requested_version == revision:
                cache = "private, max-age=86400, immutable"
            else:
                cache = "private, max-age=0, must-revalidate"
            if etag_matches(self.headers.get("If-None-Match", ""), etag):
                self.send_headers(304, mime, 0, cache=cache, etag=etag, accept_ranges=True)
                return
            byte_range = self.headers.get("Range")
            if byte_range and self.headers.get("If-Range", etag) == etag:
                try:
                    start, end = file_range(byte_range, size)
                except ValueError:
                    self.send_headers(416, mime, 0, cache="no-store", content_range=f"bytes */{size}", accept_ranges=True)
                    return
                count = end - start + 1
                self.send_headers(206, mime, count, filename=filename, cache=cache, etag=etag,
                                  content_range=f"bytes {start}-{end}/{size}", accept_ranges=True)
            else:
                start, count = 0, size
                self.send_headers(200, mime, size, filename=filename, cache=cache, etag=etag, accept_ranges=True)
            if count:
                self.connection.sendfile(stream, offset=start, count=count)

    def send_image(self, app, query):
        variant, identity, read = app.image_target(query)
        key = app.image_key(variant, identity)
        etag = f'"{key}"'
        cache = ("private, max-age=86400, immutable" if query.get("v") == app.image_version
                 else "private, max-age=0, must-revalidate")
        if etag_matches(self.headers.get("If-None-Match", ""), etag):
            self.send(304, preview_mime(variant), b"", cache=cache, etag=etag)
            return
        background = self.headers.get("X-BokehForge-Prefetch") == "1"
        body = app.image_body(key, variant, identity, read, background)
        self.send(200, preview_mime(variant), body, cache=cache, etag=etag)

    def post(self, path, _query):
        if self.headers.get_content_type() != "application/json":
            self.json(415, {"error": "Send an application/json request"})
            return
        size = int(self.headers.get("Content-Length", 0))
        if not 0 < size <= (2 * 1024 * 1024 if path == "/api/runs" else 32768):
            raise ValueError("Invalid request size")
        form = json.loads(self.rfile.read(size))
        if not isinstance(form, dict):
            raise ValueError("Expected a JSON object")
        app = self.server.app
        if path == "/api/runs":
            try:
                run_id = app.start(form)
            except CatalogPending:
                raise
            except RuntimeError as exc:
                self.json(409, {"error": str(exc)})
                return
            self.json(201, {"id": run_id})
        elif path == "/api/download":
            try:
                status = app.start_download()
            except RuntimeError as exc:
                self.json(409, {"error": str(exc)})
                return
            self.json(202, status)
        elif path == "/api/cancel":
            app.runs.cancel(form["run"], form.get("batch"))
            self.json(200, {"stopping": True})
        elif path == "/api/ratings":
            try:
                self.json(200, app.rate(form))
            except RatingConflict as exc:
                self.json(409, {"error": str(exc), "rating": exc.rating})
        elif path == "/api/splats/batches":
            self.json(202, app.splats.start(form))
        elif path == "/api/splats/cancel":
            self.json(200, app.splats.cancel(form["id"]))
        elif path == "/api/splats/refresh":
            self.json(200, app.splats.refresh())
        else:
            raise KeyError("Page not found")

    def json(self, status, payload):
        self.send(status, "application/json; charset=utf-8", json.dumps(payload).encode())

    def send(self, status, mime, body, filename=None, *, cache="no-store", etag=None):
        self.send_headers(status, mime, len(body), filename=filename, cache=cache, etag=etag)
        self.wfile.write(body)

    def send_headers(self, status, mime, size, *, filename=None, cache="no-store", etag=None,
                     content_range=None, accept_ranges=False, content_encoding=None, vary=None):
        self.send_response(status)
        if status != 304:
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(size))
            if content_encoding is not None:
                self.send_header("Content-Encoding", content_encoding)
        self.send_header("Cache-Control", cache)
        if vary is not None:
            self.send_header("Vary", vary)
        if self.close_connection:
            self.send_header("Connection", "close")
        if etag is not None:
            self.send_header("ETag", etag)
        if accept_ranges:
            self.send_header("Accept-Ranges", "bytes")
        if content_range is not None:
            self.send_header("Content-Range", content_range)
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        policy = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
        if mime.startswith("text/html") and hasattr(self, "review_host"):
            policy += f"; connect-src 'self' ws://{self.review_host}"
            if urlsplit(self.path).path == "/splats":
                policy += " data: blob:; worker-src 'self' blob:; script-src 'self' 'wasm-unsafe-eval'; img-src 'self' blob: data:"
        self.send_header("Content-Security-Policy", policy)
        if filename:
            self.send_header("Content-Disposition", f'attachment; filename="{filename}"')
        self.end_headers()

    def log_request(self, code="-", size="-"):
        if str(code).startswith("5"):
            super().log_request(code, size)


def read_assets():
    return {url: (mime, (STATIC / filename).read_bytes()) for url, (filename, mime) in ASSETS.items()}


class ReviewServer(ThreadingHTTPServer):
    def __init__(self, address):
        # Serve one asset snapshot for the lifetime of the Python process, even
        # if the checkout is updated while this version is running.
        self._reload_source = read_assets()
        self.assets = {url: StaticAsset.prepare(*source) for url, source in self._reload_source.items()}
        self.reload_revision = None
        self.hostname = gethostname().lower()
        self.review_hosts = {self.hostname, address[0].lower()} - {ALL_INTERFACES}
        super().__init__(address, Handler)

    def refresh_assets(self):
        assets = read_assets()
        if self.reload_revision is not None and assets == self._reload_source:
            return
        revision = token_hex(8)
        marker = f'<meta name="stackroom-reload" content="{revision}">'.encode()
        prepared = {}
        for url, source in assets.items():
            mime, body = source
            if mime.startswith("text/html"):
                body = body.replace(b"</head>", marker + b"\n</head>", 1)
            elif source == self._reload_source.get(url):
                prepared[url] = self.assets[url]
                continue
            prepared[url] = StaticAsset.prepare(mime, body)
        self.assets = prepared
        self._reload_source = assets
        self.reload_revision = revision
        if hasattr(self, "app"):
            self.app.events.publish("reload", lambda: revision)

    def handle_error(self, request, client_address):
        if not isinstance(sys.exception(), CLIENT_DISCONNECTS):
            super().handle_error(request, client_address)

    def server_close(self):
        if hasattr(self, "app"):
            self.app.splats.close()
            self.app.scores.close()
            self.app.events.close()
        super().server_close()


def main(argv=None, *, reload_worker=None):
    argv = sys.argv[1:] if argv is None else argv
    parser = argparse.ArgumentParser(prog="bokehforge review",
                                     description="Stackroom, focus stack review by BokehForge")
    workspace = parser.add_argument_group("Workspace")
    workspace.add_argument("--root", type=Path,
                           help="Dataset directory (default: the shared BokehForge data location)")
    workspace.add_argument("--store", type=Path, default=REPO / "artifacts/bokehforge-review",
                           help="Local evaluations and ratings directory")
    workspace.add_argument("--dataset", action="append",
                           help=f"Limit to a dataset ID, repeatable. Use '{DATASET_SYNTH}' for {SYNTH_NAME}")
    workspace.add_argument("--config", type=Path, default=DEFAULT_CONFIG, help="Dataset source configuration")
    workspace.add_argument("--lock", type=Path, help="Optional source snapshot")
    workspace.add_argument("--no-attention", action="store_true", help="Disable inspection heatmaps and damage weighting")
    parser.add_argument("--reload", action="store_true", help="Reload Stackroom when source files change (development)")
    connection = parser.add_argument_group("Connection")
    connection.add_argument("--host", default=ALL_INTERFACES,
                            help="IPv4 bind address (default: 0.0.0.0, all interfaces)")
    connection.add_argument("--port", type=int, default=8765, help="HTTP port (default: 8765)")
    stackers = parser.add_argument_group("Stackers")
    stackers.add_argument("--pancake", help="Path to pancake-cli")
    stackers.add_argument("--lapstack", help="Path to the Lapstack CLI")
    stackers.add_argument("--openfocus", help="Path to openfocus")
    stackers.add_argument("--helicon", help="Path to the Helicon Focus executable or macOS app bundle")
    splats = parser.add_argument_group("Gaussian splats")
    splats.add_argument("--splat-store", type=Path, help="Splat library and generation directory under the shared data root by default")
    splats.add_argument("--splat-root", type=Path, action="append", help="Additional saved Gaussian PLY file or directory, repeatable")
    splats.add_argument("--splat-inputs", type=Path, help="Directory containing generation inputs")
    splats.add_argument("--splat-model-archive", type=Path, help="Root containing the pinned macro-splat model checkouts and snapshots")
    splats.add_argument("--splat-model-python", type=Path, help="Python executable in the CUDA model environment")
    splats.add_argument("--splat-media-python", type=Path,
                        help="Override the automatically selected Python for splat video")
    splats.add_argument("--splat-stun-server", help="Optional STUN server URI for WebRTC viewport connections")
    splats.add_argument("--splat-turn-server", help="Optional TURN server URI for WebRTC viewport connections")
    args = parser.parse_args(argv)
    if args.reload and reload_worker is None:
        from .reload import supervise
        if args.port == 0:
            # Keep a single browser URL across worker restarts.
            with socket() as listener:
                listener.bind((args.host, 0))
                argv = [*argv, "--port", str(listener.getsockname()[1])]
        return supervise(argv, STATIC, ASSETS)
    args.config = args.config.resolve()
    args.root = args.root.expanduser().resolve() if args.root is not None else data_root(args.config)
    if args.lock is not None:
        args.lock = args.lock.resolve()
    args.store = args.store.resolve()
    with lock_store(args.store), ReviewServer((args.host, args.port)) as server:
        if reload_worker is not None:
            server.refresh_assets()
        server.app = Review(args, reload_revision=server.reload_revision)
        if reload_worker is not None:
            reload_worker.start(server)
        port = server.server_port
        if args.host == ALL_INTERFACES:
            print(f"Stackroom · http://{server.hostname}:{port} · http://127.0.0.1:{port}", flush=True)
        else:
            print(f"Stackroom · http://{args.host}:{port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
        finally:
            server.app.downloads.close()
            server.app.runs.close()
    return reload_worker.exit_code if reload_worker is not None else 0
