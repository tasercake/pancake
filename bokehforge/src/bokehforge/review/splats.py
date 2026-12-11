"""Stackroom's saved splat library and serial generation queue."""

from collections import deque
from contextlib import suppress
from datetime import datetime, timezone
import json
import os
from pathlib import Path
from secrets import randbits, token_hex
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import RLock, Thread

from filelock import FileLock, Timeout

from .splat_library import SplatLibrary, file_revision, read_object
from .splat_models.prompt import EXAMPLE_PROMPTS, export_asset, prompt_request
from .splat_models.runtime import ModelRuntime
from .splat_render import SplatViews


WORKER = Path(__file__).with_name("splat_models") / "worker.py"
SETUP = WORKER.with_name("setup.py")
ACTIVE = {"queued", "running", "stopping"}
JOB_STATUSES = ACTIVE | {"completed", "failed", "cancelled", "interrupted"}


def atomic_json(path, value):
    pending = path.with_suffix(".pending")
    pending.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n", encoding="utf-8")
    pending.replace(path)


class Splats:
    def __init__(self, args, events):
        self.events = events
        self.store = Path(getattr(args, "splat_store", None) or args.root / ".bokehforge/splats").expanduser().resolve()
        self.device_lock = args.root / ".bokehforge/splat-generation.lock"
        self.runtime = ModelRuntime(self.store, getattr(args, "splat_model_archive", None),
                                    getattr(args, "splat_model_python", None))
        paths = [path.expanduser().resolve() for path in getattr(args, "splat_root", None) or []]
        self.library = SplatLibrary(self.store, paths)
        self.views = SplatViews(getattr(args, "splat_media_python", None),
                                getattr(args, "splat_stun_server", None), getattr(args, "splat_turn_server", None))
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
        self._restore()
        self._publish()

    def _restore(self):
        for path in sorted((self.store / "jobs").glob("*.json")):
            job = read_object(path)
            status = job.get("status")
            if (job.get("id") != path.stem or not isinstance(job.get("created"), str)
                    or not isinstance(job.get("label"), str) or type(job.get("count")) is not int
                    or not isinstance(status, str) or status not in JOB_STATUSES):
                continue
            if status in ACTIVE:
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

    def generation(self):
        return {"examples": EXAMPLE_PROMPTS}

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
        return {**asset.data, "bytes": state.st_size, "ply_version": file_revision(state), "mesh_version": mesh_version}

    def render(self, handler, asset_id, version, mesh_version):
        asset = self.detail(asset_id)
        if version != asset["ply_version"] or mesh_version != asset["mesh_version"]:
            raise KeyError("The Gaussian asset changed. Refresh the library.")
        self.views.serve(handler, asset)

    def file(self, asset_id, part):
        with self.lock:
            return self.library.get(asset_id).file(part)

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
            self.revision = token_hex(8)
            self.serial = 0
            self.last_asset = None
            self._publish()
        return self.assets()

    def start(self, form):
        subject = prompt_request(form)
        with self.lock:
            if self.closed:
                raise ValueError("Stackroom is closing")
            job_id = token_hex(12)
            if "seed" not in subject:
                subject["seed"] = randbits(32)
            job = {**subject, "id": job_id, "method": "Text-to-splat",
                   "status": "queued", "completed": 0, "count": 1,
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
                            self._state(job, status="failed", error=str(exc))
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
                if self.runtime.needs_setup():
                    self._setup(job, stream)
                self._generate(job, destination, stream)
        except Timeout as exc:
            raise RuntimeError("Another Stackroom server is generating splats in this workspace") from exc

    def _generate(self, job, destination, log):
        log.write(f"Text-to-splat · seed {job['seed']}\n")
        with TemporaryDirectory(prefix=".building-", dir=destination) as staging:
            output = Path(staging)
            request = output / "request.json"
            atomic_json(request, {"job": {
                "prompt": job["prompt"], "seed": job["seed"], "model_paths": self.runtime.job_settings(),
            }})
            if not self._run_process(job, [str(self.runtime.python), str(WORKER), str(request)],
                                     output, log, "Preparing generation"):
                return
            with self.lock:
                if job["status"] != "running":
                    return
                self._state(job, stage="Calibrating the splat")
            export_asset(output, job)
            with self.lock:
                if job["status"] != "running":
                    return
                request.unlink()
                finished = destination / "00000001"
                output.replace(finished)
                asset_id = self.library.add_generated(finished / "source.ply")
                self.serial += 1
                self.last_asset = asset_id
                self._state(job, status="completed", completed=1, last_asset=asset_id, stage="Asset saved")

    def _setup(self, job, log):
        self.runtime.archive.mkdir(parents=True, exist_ok=True)
        try:
            with FileLock(self.runtime.archive / ".stackroom-setup.lock", timeout=0):
                if self.runtime.needs_setup():
                    command = [sys.executable, str(SETUP), str(self.runtime.archive)]
                    if not self.runtime.managed:
                        command.extend(["--python", str(self.runtime.python)])
                    self._run_process(job, command, self.runtime.archive, log, "Setting up splat generation")
        except Timeout as exc:
            raise RuntimeError("Another Stackroom server is setting up this model archive") from exc

    def _run_process(self, job, command, cwd, log, stage):
        env = self.runtime.environment()
        with self.lock:
            if job["status"] != "running":
                return False
            self._state(job, stage=stage)
            process = subprocess.Popen(
                command, cwd=cwd, stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace",
                env=env, start_new_session=os.name == "posix",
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
                return False
            if code:
                raise RuntimeError(last_line or f"Generator exited with code {code}")
            return True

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
        self.views.close()
        if worker is not None:
            worker.join()
