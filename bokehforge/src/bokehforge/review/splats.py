"""Stackroom's saved splat library and serial generation queue."""

from collections import deque
from contextlib import suppress
from datetime import datetime, timezone
import json
import os
from pathlib import Path
from secrets import token_hex
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import RLock, Thread

from filelock import FileLock, Timeout

from .splat_library import SplatLibrary, file_revision, ply_count, read_object
from .splat_methods import DEFAULT_METHOD, METHODS, input_path, seed_at, validate_batch
from .splat_models.runtime import ModelRuntime
from .splat_cuda import CudaSplats
from .splat_streams import SplatStreams


WORKER = Path(__file__).with_name("splat_models") / "worker.py"
ACTIVE = {"queued", "running", "stopping"}


def atomic_json(path, value):
    pending = path.with_suffix(".pending")
    pending.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n", encoding="utf-8")
    pending.replace(path)


class Splats:
    def __init__(self, args, events):
        self.events = events
        self.store = Path(getattr(args, "splat_store", None) or args.root / ".bokehforge/splats").expanduser().resolve()
        self.inputs = Path(getattr(args, "splat_inputs", None) or self.store / "inputs").expanduser().resolve()
        self.device_lock = args.root / ".bokehforge/splat-generation.lock"
        self.runtime = ModelRuntime(self.store, getattr(args, "splat_model_archive", None),
                                    getattr(args, "splat_model_python", None))
        paths = [path.expanduser().resolve() for path in getattr(args, "splat_root", None) or []]
        self.library = SplatLibrary(self.store, paths)
        self.streams = SplatStreams(self.store, getattr(args, "splat_lod_tool", None))
        self.cuda = CudaSplats(self.store)
        self.lock = RLock()
        self.jobs = {}
        self.queue = deque()
        self.worker = None
        self.process = None
        self.current = None
        self.closed = False
        self.revision = token_hex(8)
        self.serial = 0
        self.last_asset = None
        self.library.scan()
        self.streams.prepare(self.library.assets.values())
        self._restore()
        self._publish()

    def _restore(self):
        for path in sorted((self.store / "jobs").glob("*.json")):
            job = read_object(path)
            if not job or job.get("id") != path.stem:
                continue
            if job["status"] in ACTIVE:
                finished = sum(1 for _ in (self.store / "generated" / job["id"]).glob("[0-9]*/source.ply"))
                job.update(status="interrupted", completed=finished, stage="Stackroom closed during this batch")
            self.jobs[job["id"]] = job

    def _public(self, job):
        return {key: job.get(key) for key in ("id", "method", "label", "count", "completed", "status", "stage",
                                               "created", "last_asset", "error")}

    def _publish(self):
        self.events.publish("splats", lambda: {
            "revision": self.revision, "serial": self.serial, "last_asset": self.last_asset,
            "assets": len(self.library.assets), "unavailable": len(self.library.unavailable),
            "jobs": [self._public(job) for job in sorted(self.jobs.values(), key=lambda job: job["created"], reverse=True)],
        })

    def methods(self):
        result = {}
        for key, method in METHODS.items():
            missing = self.runtime.missing(key)
            iris_missing = self.runtime.missing(key, iris=True) if key in {"triposplat", "idol"} else []
            result[key] = {**method, "missing": missing, "iris_missing": iris_missing}
        inputs = sorted(self.inputs.iterdir()) if self.inputs.is_dir() else []
        choices = {"observations": [], "image": [], "mesh": [], "trajectory": []}
        kinds = {".png": "image", ".jpg": "image", ".jpeg": "image", ".webp": "image", ".glb": "mesh", ".json": "trajectory"}
        for path in inputs:
            if not path.resolve().is_relative_to(self.inputs):
                continue
            if path.is_dir() and next(path.glob("*/depth.npy"), None) is not None:
                choices["observations"].append(path.name)
            elif path.is_file() and path.suffix.lower() in kinds:
                choices[kinds[path.suffix.lower()]].append(path.name)
        return {"default": DEFAULT_METHOD, "methods": result, "inputs": str(self.inputs), "choices": choices}

    def assets(self):
        with self.lock:
            summaries = [{k: v for k, v in asset.items() if k not in {"views", "mesh_transform", "direction"}}
                         for asset in self.library.list()]
            return {"revision": self.revision, "serial": self.serial, "assets": summaries,
                    "unavailable": self.library.unavailable}

    def detail(self, asset_id):
        with self.lock:
            asset = self.library.get(asset_id)
        try:
            state = asset.path.stat()
            mesh_version = file_revision(asset.mesh.stat()) if asset.mesh else None
        except FileNotFoundError as exc:
            raise KeyError("Splat asset file unavailable") from exc
        return {**asset.data, "bytes": state.st_size, "ply_version": file_revision(state), "mesh_version": mesh_version,
                "stream": self.streams.ready(asset), "cuda": self.cuda.available(asset)}

    def render_cuda(self, handler, asset_id, version):
        with self.lock:
            asset = self.library.get(asset_id)
        if not self.cuda.available(asset) or version != file_revision(asset.path.stat()):
            raise KeyError("This CUDA splat view is unavailable.")
        self.cuda.serve(handler, asset)

    def file(self, asset_id, part, version=None):
        with self.lock:
            asset = self.library.get(asset_id)
        if part == "stream":
            return self.streams.file(asset, version)
        return asset.file(part)

    def log(self, batch_id):
        with self.lock:
            if batch_id not in self.jobs:
                raise KeyError("Generation batch unavailable")
        path = self.store / "jobs" / f"{batch_id}.log"
        try:
            with path.open("rb") as stream:
                stream.seek(max(0, path.stat().st_size - 60000))
                return stream.read().decode("utf-8", errors="replace").encode("utf-8")
        except FileNotFoundError:
            return b"The batch has not logged any output.\n"

    def refresh(self):
        with self.lock:
            self.library.scan()
            self.streams.prepare(self.library.assets.values())
            self.revision = token_hex(8)
            self.serial = 0
            self.last_asset = None
            self._publish()
        return self.assets()

    def start(self, form):
        batch = validate_batch(form)
        method = batch["method"]
        missing = self.runtime.missing(method, iris=method in {"triposplat", "idol"} and not batch["settings"]["image"])
        if missing:
            raise ValueError(f"Install the pinned model runtime or checkpoint. Missing {missing[0]}")
        self._resolve_paths(batch, seed_at(batch, 0))
        with self.lock:
            if self.closed:
                raise ValueError("Stackroom is closing")
            job_id = token_hex(12)
            job = {**batch, "id": job_id, "status": "queued", "completed": 0,
                   "created": datetime.now(timezone.utc).isoformat(), "stage": "Waiting for the generator"}
            (self.store / "jobs").mkdir(parents=True, exist_ok=True)
            self._save(job)
            self.jobs[job_id] = job
            self.queue.append(job_id)
            self._publish()
            if self.worker is None:
                self.worker = Thread(target=self._run, name="stackroom-splats", daemon=True)
                self.worker.start()
            return self._public(job)

    def _save(self, job):
        atomic_json(self.store / "jobs" / f"{job['id']}.json", job)

    def _state(self, job, **changes):
        job.update(changes)
        try:
            self._save(job)
        finally:
            self._publish()

    def _resolve_paths(self, job, seed):
        settings = dict(job["settings"])
        for key, spec in METHODS[job["method"]]["fields"].items():
            if spec["kind"] == "path" and settings[key]:
                settings[key] = str(input_path(self.inputs, key, settings[key], seed))
        return settings

    def _run(self):
        while True:
            with self.lock:
                if self.closed or not self.queue:
                    self.worker = None
                    return
                job = self.jobs[self.queue.popleft()]
                if job["status"] != "queued":
                    continue
                self.current = job["id"]
                job["status"] = "running"
            try:
                self._batch(job)
            except Exception as exc:
                with self.lock:
                    if job["status"] != "stopping":
                        with suppress(OSError):
                            self._state(job, status="failed", stage="Generation failed", error=str(exc))
            finally:
                with self.lock:
                    if job["status"] == "stopping":
                        status = "interrupted" if self.closed else "cancelled"
                        with suppress(OSError):
                            self._state(job, status=status, stage="Generation stopped")
                    self.current = None
                    self.process = None

    def _batch(self, job):
        destination = self.store / "generated" / job["id"]
        destination.mkdir(parents=True, exist_ok=True)
        self.device_lock.parent.mkdir(parents=True, exist_ok=True)
        log = self.store / "jobs" / f"{job['id']}.log"
        try:
            with FileLock(self.device_lock, timeout=0), log.open("a", encoding="utf-8", buffering=1) as stream:
                for index in range(job["count"]):
                    with self.lock:
                        if job["status"] != "running":
                            return
                        self._state(job, stage=f"Preparing asset {index + 1} of {job['count']}")
                    self._generate(job, index, destination, stream)
                with self.lock:
                    if job["status"] == "running":
                        self._state(job, status="completed", stage="Batch completed")
        except Timeout as exc:
            raise RuntimeError("Another Stackroom server is generating splats in this workspace") from exc

    def _generate(self, job, index, destination, log):
        seed = seed_at(job, index)
        method = job["method"]
        label = job["label"] if job["count"] == 1 else f"{job['label']} · {index + 1}"
        python = sys.executable if method in {"rgbd", "rgbd-mesh"} else self.runtime.python
        log.write(f"\nAsset {index + 1} / {job['count']} · {method} · seed {seed}\n")
        with TemporaryDirectory(prefix=".building-", dir=destination) as staging:
            output = Path(staging)
            request = output / "request.json"
            recipe = {"method": method, "seed": seed, "label": label, "prompt": job["prompt"],
                      "settings": self._resolve_paths(job, seed), "requested_settings": job["settings"]}
            atomic_json(request, {"job": recipe, "runtime": self.runtime.job_settings()})
            with self.lock:
                if job["status"] != "running":
                    return
                process = subprocess.Popen(
                    [str(python), str(WORKER), str(request)], cwd=output, stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace",
                    env=self.runtime.environment(), start_new_session=os.name == "posix",
                )
                self.process = process
            last_line = ""
            try:
                with process.stdout as stdout:
                    for line in stdout:
                        if line.strip():
                            last_line = line.strip()[:1200]
                        log.write(line)
                        if line.startswith("STACKROOM_STAGE "):
                            with self.lock:
                                if job["status"] == "running":
                                    self._state(job, stage=line.removeprefix("STACKROOM_STAGE ").strip())
                code = process.wait()
            finally:
                if process.poll() is None:
                    self._stop_process(process)
            with self.lock:
                self.process = None
                if job["status"] != "running":
                    return
                if code:
                    raise RuntimeError(last_line or f"Generator exited with code {code}")
                ply_count(output / "source.ply")
                if not (output / "generation.json").is_file():
                    raise RuntimeError("The generator exited without a receipt")
                request.unlink()
                finished = destination / f"{index + 1:08d}"
                output.replace(finished)
                asset_id = self.library.add_generated(finished / "source.ply")
                self.streams.prepare([self.library.get(asset_id)])
                self.serial += 1
                self.last_asset = asset_id
                self._state(job, completed=index + 1, last_asset=asset_id, stage="Asset saved")

    def cancel(self, job_id):
        with self.lock:
            if job_id not in self.jobs:
                raise KeyError("Generation batch unavailable")
            job = self.jobs[job_id]
            if job["status"] == "queued":
                self._state(job, status="cancelled", stage="Batch cancelled")
            elif job["status"] == "running":
                self._state(job, status="stopping", stage="Stopping generation")
                self._terminate()
            return self._public(job)

    def _terminate(self):
        if self.process is not None:
            Thread(target=self._stop_process, args=(self.process,), daemon=True).start()

    @staticmethod
    def _stop_process(process):
        with suppress(ProcessLookupError):
            if os.name == "posix":
                os.killpg(process.pid, signal.SIGTERM)
            else:
                process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            with suppress(ProcessLookupError):
                if os.name == "posix":
                    os.killpg(process.pid, signal.SIGKILL)
                else:
                    process.kill()

    def close(self):
        with self.lock:
            self.closed = True
            for job_id in self.queue:
                job = self.jobs[job_id]
                if job["status"] == "queued":
                    with suppress(OSError):
                        self._state(job, status="interrupted", stage="Stackroom closed before generation started")
            if self.current is not None:
                job = self.jobs[self.current]
                if job["status"] in {"running", "stopping"}:
                    with suppress(OSError):
                        self._state(job, status="stopping", stage="Stackroom is stopping generation")
                    self._terminate()
            worker = self.worker
        self.streams.close()
        if worker is not None:
            worker.join()
