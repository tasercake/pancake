"""Local evaluation batches and their durable, per-scene results."""

from contextlib import contextmanager
from dataclasses import replace
from datetime import datetime, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import re
from tempfile import TemporaryDirectory
from threading import Lock, Thread
from time import monotonic
from uuid import uuid4

from ..bench import has_benchmark_reference
from . import _helicon, _x11, _zerene
from .images import normalize_output, stage_frame
from .stacker_setup import RunSignal, RunStopped, StackerSetup, run_logged
from .timing import measure_seconds

RUN_ID = re.compile(r"\d{8}T\d{12}Z-[a-f0-9]{8}")


def _now():
    return datetime.now(timezone.utc)


def _read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def _write(path, payload):
    path.parent.mkdir(parents=True, exist_ok=True)
    pending = path.with_suffix(".tmp")
    pending.write_text(json.dumps(payload, ensure_ascii=False) + "\n", encoding="utf-8")
    pending.replace(path)


# These source revisions produce equivalent RGB pixels for Stackroom. Match exact
# triples so unverified converter, loader, or helper changes invalidate old runs.
_RECIPE_CODE_FIELDS = ("converter_sha256", "loader_sha256", "shared_helpers_sha256")
_COMPATIBLE_RECIPE_CODE = (
    # First full-reference benchmark release.
    ("f0b9ebf6223225b9ebd0810cbe450a5bd2ecbf3c38955a8be025745f118fc20b",
     "fa756299117c6a728d941742abafe6afab5c88c1ee282e80b102c53e083dedb6",
     "809aeadd11408d266ca92ced254ee61e45a4bf4d2f1ffbb588e456e2f8ca97b6"),
    # Catalog selection update, also shipped in the initial Rust scorer.
    ("f0b9ebf6223225b9ebd0810cbe450a5bd2ecbf3c38955a8be025745f118fc20b",
     "402b8fd8c03e6b23ce67aa9b981c9798312d7f1109fbab0e0f387938c93940d7",
     "809aeadd11408d266ca92ced254ee61e45a4bf4d2f1ffbb588e456e2f8ca97b6"),
    # Live catalog progress on main.
    ("f0b9ebf6223225b9ebd0810cbe450a5bd2ecbf3c38955a8be025745f118fc20b",
     "e086629e6a1963b5eb89f647dcb19c0326b97adf00fa53d952f980bb0af36ce1",
     "473e4a8473d1422e9d94638e1c4b18e35984c822c40edddab84c08bff0ee154d"),
    # Native runtime with the equivalent PNG fast path, before catalog progress.
    ("2cb7a404d768a107fc03f2f54049559cae6127af8924190f5bd21aca42f377ac",
     "9af934c6991ea96d9935d43b932644c38f0a64aae7b927ad37522b6cb3e3061d",
     "809aeadd11408d266ca92ced254ee61e45a4bf4d2f1ffbb588e456e2f8ca97b6"),
    # Native runtime and live catalog progress together.
    ("2cb7a404d768a107fc03f2f54049559cae6127af8924190f5bd21aca42f377ac",
     "9b1b4ac560112b38254a3ff44d9a072dbd0a3865608c2d81aa20a7933592f85a",
     "473e4a8473d1422e9d94638e1c4b18e35984c822c40edddab84c08bff0ee154d"),
    # D29 aperture selection preserves the frames of every retained scene.
    ("5a57e04da5c8b1b5df6ff571104826812fee7fc678c6a5caa21c6d49844f8c54",
     "9b1b4ac560112b38254a3ff44d9a072dbd0a3865608c2d81aa20a7933592f85a",
     "473e4a8473d1422e9d94638e1c4b18e35984c822c40edddab84c08bff0ee154d"),
    # New dataset layouts and EXR support preserve existing PNG and TIFF frames.
    ("64439c4205e3a278db010927a7b8937ebb24f1dfbfbc780c0b4dc50fcc370c88",
     "e4b9521f17877f379701b2e171f03ec1cc0f2304e7d1d1ce0a89f3f5f2c0b75d",
     "473e4a8473d1422e9d94638e1c4b18e35984c822c40edddab84c08bff0ee154d"),
    # Omitting fully opaque alpha leaves the RGB pixels used by Stackroom intact.
    ("487a38c135581a1f94d687c0aa73098de4ade16000e6a990ef30664183b93902",
     "e4b9521f17877f379701b2e171f03ec1cc0f2304e7d1d1ce0a89f3f5f2c0b75d",
     "473e4a8473d1422e9d94638e1c4b18e35984c822c40edddab84c08bff0ee154d"),
    # Retiring the ZEDD layout preserves frames for the supported layouts.
    ("82b699fe11431af7b845e2e8385b9b7e0399bbd67ee6a047c4bfa265e919a834",
     "e4b9521f17877f379701b2e171f03ec1cc0f2304e7d1d1ce0a89f3f5f2c0b75d",
     "473e4a8473d1422e9d94638e1c4b18e35984c822c40edddab84c08bff0ee154d"),
)


def scene_fingerprint(catalog, scene, *, recipe_sha256=None):
    files = [(frame_id, catalog.frame(frame_id).source_sha256)
             for frame_id in (*scene.frame_ids, *scene.reference_ids)]
    return sha256(json.dumps([recipe_sha256 or scene.metadata["recipe_sha256"], files]).encode()).hexdigest()


def compatible_scene_fingerprints(catalog, scene):
    fingerprints = {scene_fingerprint(catalog, scene)}
    recipe = scene.metadata["recipe"]
    current = tuple(recipe.get(key) for key in _RECIPE_CODE_FIELDS)
    if current in _COMPATIBLE_RECIPE_CODE:
        for previous in _COMPATIBLE_RECIPE_CODE:
            if previous == current:
                continue
            old_recipe = recipe | dict(zip(_RECIPE_CODE_FIELDS, previous, strict=True))
            old_sha256 = sha256(json.dumps(old_recipe, sort_keys=True).encode()).hexdigest()
            fingerprints.add(scene_fingerprint(catalog, scene, recipe_sha256=old_sha256))
    return fingerprints


@contextmanager
def lock_store(directory):
    """Keep two server processes from treating each other's live runs as interrupted."""
    directory.mkdir(parents=True, exist_ok=True)
    with (directory / ".lock").open("a+b") as handle:
        try:
            if os.name == "nt":
                import msvcrt
                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as exc:
            raise RuntimeError(f"Another Stackroom server is using {directory}") from exc
        yield


def _render(tool, frames, work, log, stop, measure):
    if tool.id == "zerene":
        preferences = _zerene.preferences_directory()
        destination = work / "zerene"
        destination.mkdir()
        batch = destination / "batch.xml"
        options = dict(tool.options)
        method = options.pop("method")
        _zerene.write_batch(batch, destination, (method,), **options)
        command = _zerene.batch_command(_zerene.launch_command(preferences), batch, (work / frame for frame in frames))
        command = _x11.with_display(command, Path("zerene/Xauthority"))
        with _zerene.batch_lock(preferences):
            run_logged(command, work, log, stop, tool.label, timeout=3600)
        return _zerene.batch_output(destination, method)
    delivery = f"{tool.id}.tif"
    if tool.id == "helicon":
        command, env = _helicon.launch(tool.command(frames, delivery))
        command = _x11.with_display(command, "helicon-Xauthority")
        run_logged(command, work, log, stop, tool.label, timeout=3600, env=env)
        output = work / delivery
        if not output.is_file() or output.stat().st_size == 0:
            raise ValueError("Helicon Focus did not save a TIFF. See the stacker log.")
        return output

    def pancake_progress(line):
        if match := re.fullmatch(rb"progress (\d{1,12})/(\d{1,12})\s*", line):
            completed, total = map(int, match.groups())
            if 0 <= completed <= total and total:
                measure(completed, total)

    run_logged(tool.command(frames, delivery), work, log, stop, tool.label,
               on_output=pancake_progress if tool.id == "pancake" else None)
    return work / delivery


class Runs:
    def __init__(self, store, stackers, on_change=lambda: None, *, record_score=None):
        self.root = store / "runs"
        self.stackers = stackers
        self.setup = StackerSetup(store)
        self.worker = None
        self.active = None
        self.stop = RunSignal()
        self.on_change = on_change
        self.record_score = record_score
        self.lock = Lock()
        for manifest in self.root.glob("*/run.json"):
            path = self._job_directory(manifest.parent, _read(manifest)) / "progress.json"
            progress = _read(path)
            if progress["status"] == "running":
                _write(path, {**progress, "status": "interrupted", "finished_at": _now().isoformat(),
                              "current_scene": None, "current_stacker": None, "phase": None, "steps": None})

    def tooling(self):
        return [{"id": tool.id, "label": tool.label, "method": tool.method,
                 "available": self.setup.available(tool) is not None,
                 "options": tool.describe_options(),
                 **({"setup_hint": tool.setup_hint} if tool.setup_hint else {})}
                for tool in self.stackers.values()]

    def list(self):
        summaries = []
        for path in sorted(self.root.glob("*/run.json"), reverse=True):
            run = _read(path)
            batch, progress = self._latest_job(path.parent, run)
            summary = {**run, **batch, **progress}
            summaries.append({key: value for key, value in summary.items()
                              if key not in {"scene_ids", "variants", "latest_batch", "output_ids"}})
        return summaries

    @staticmethod
    def _job_directory(base, run):
        return base / "batches" / run["latest_batch"] if "latest_batch" in run else base

    def _latest_job(self, base, run):
        job = self._job_directory(base, run)
        batch = run if job == base else _read(job / "batch.json")
        return batch, _read(job / "progress.json")

    def directory(self, run_id):
        if not isinstance(run_id, str) or not RUN_ID.fullmatch(run_id):
            raise ValueError("Invalid evaluation run ID")
        return self.root / run_id

    def scene_results(self, run_id, catalog, scene):
        if not run_id:
            return []
        base = self.directory(run_id)
        if not (base / "run.json").is_file():
            raise KeyError("Evaluation run not found")
        run = _read(base / "run.json")
        batch, progress = self._latest_job(base, run)
        variants = self._variants(run)
        pending = {}
        if scene.id in run.get("scene_ids", ()):
            previous = progress if batch is run else _read(base / "progress.json")
            pending.update(self._pending(run, previous))
        if batch is not run and scene.id in batch["scene_ids"]:
            pending.update(self._pending(batch, progress))

        fingerprints = None
        rows, outside = [], []
        for output_id, variant in (pending | variants).items():
            path = base / output_id / "results" / f"{scene.id}.json"
            if output_id in variants and path.is_file():
                row = _read(path)
                if fingerprints is None:
                    fingerprints = compatible_scene_fingerprints(catalog, scene)
                if row["scene_fingerprint"] not in fingerprints:
                    row = {"status": "different_source"}
                elif row["status"] == "ready" and not (base / row["image"]).is_file():
                    row = {"status": "missing_file"}
                elif row["status"] == "unfinished" and output_id in pending:
                    row = pending[output_id]
            elif output_id in pending:
                row = pending[output_id]
            else:
                outside.append({"stacker": output_id, **variant, "status": "outside_scope"})
                continue
            rows.append({"stacker": output_id, **variant, **row})
        return rows or outside

    @staticmethod
    def _variants(run):
        if "variants" in run:
            return run["variants"]
        # Older evaluations used the stacker name as the output ID and did not record a build version.
        return {key: {"stacker_name": key, "method": run.get("methods", {}).get(key),
                      "options": run.get("options", {}).get(key, {})}
                for key in run["stackers"]}

    @staticmethod
    def _pending(batch, progress):
        rows = {}
        status = "pending" if progress["status"] == "running" else "unfinished"
        for key in batch["stackers"]:
            output_id = (progress["output_ids"].get(key, f"{key}@{batch['batch_id']}")
                         if "batch_id" in batch else key)
            error = progress.get("setup_errors", {}).get(key)
            rows[output_id] = {"stacker_name": key, "method": batch.get("methods", {}).get(key),
                               "options": batch.get("options", {}).get(key, {}),
                               **({"status": "failed", **error} if error else {"status": status})}
        return rows

    @staticmethod
    def _output_id(variants, tool, version):
        for key, entry in variants.items():
            if (entry["stacker_name"], entry.get("stacker_version"), entry["options"]) == (
                tool.id, version, tool.options
            ):
                return key
        digest = sha256(json.dumps([version, tool.options], sort_keys=True).encode()).hexdigest()
        # Keep the conventional path for the first version of a program in an evaluation.
        key = tool.id if tool.id not in variants else f"{tool.id}@{digest}"
        variants[key] = {"stacker_name": tool.id, "stacker_version": version,
                         "method": tool.method, "options": tool.options}
        return key

    def start(self, catalog, scene_ids, stacker_ids, scope, options=None, *, run_id=None):
        if options is None:
            options = {}
        with self.lock:
            if self.active is not None:
                raise RuntimeError("Stacking is already in progress")
            if not stacker_ids or any(key not in self.stackers for key in stacker_ids):
                raise ValueError("Select at least one supported stacker")
            if not isinstance(options, dict) or options.keys() - set(stacker_ids):
                raise ValueError("Settings must belong to the selected stacking programs")
            tools = [self.stackers[key].with_options(options.get(key, {})) for key in dict.fromkeys(stacker_ids)]
            started_clock = monotonic()
            started = _now()
            if run_id is None:
                run_id = started.strftime("%Y%m%dT%H%M%S%fZ-") + uuid4().hex[:8]
                base = self.directory(run_id)
                base.mkdir(parents=True, exist_ok=False)
                run = {"schema_version": 2, "id": run_id, "created_at": started.isoformat(), "variants": {},
                       "input_format": "16-bit SDR sRGB TIFF", "output_format": "float32 linear-sRGB RGB TIFF"}
            else:
                base = self.directory(run_id)
                if not (base / "run.json").is_file():
                    raise KeyError("Evaluation run not found")
                run = _read(base / "run.json")
                run.update(schema_version=2, variants=self._variants(run))
            batch_id = uuid4().hex
            run["latest_batch"] = batch_id
            job = self._job_directory(base, run)
            batch = {"batch_id": batch_id, "started_at": started.isoformat(),
                     "scope": scope, "scene_ids": scene_ids,
                     "stackers": [tool.id for tool in tools],
                     "methods": {tool.id: tool.method for tool in tools},
                     "options": {tool.id: tool.options for tool in tools},
                     "explain_score": self.record_score is not None}
            progress = {"status": "running", "total": len(scene_ids) * len(tools),
                        "ready": 0, "skipped": 0, "failed": 0, "diagnostics_failed": 0,
                        "current_scene": None, "current_stacker": None, "phase": "preparing", "steps": None,
                        "setup_errors": {}, "prepared": [], "output_ids": {},
                        "timings": {"stacker_setup_seconds": {}}}
            _write(job / "batch.json", batch)
            _write(job / "progress.json", progress)
            _write(base / "run.json", run)
            self.on_change()
            self.active = (run_id, batch_id)
            self.stop.clear()
            self.worker = Thread(target=self._worker,
                                 args=(base, job, run, catalog, scene_ids, tools, progress, started_clock),
                                 name="bokehforge-stacking")
            self.worker.start()
            return run_id

    def cancel(self, run_id, batch_id=None):
        with self.lock:
            if (self.active is None or run_id != self.active[0]
                    or (batch_id is not None and batch_id != self.active[1])):
                raise ValueError("This stacking batch is no longer running")
            self.stop.set()

    def close(self):
        if self.worker is not None:
            self.stop.set()
            self.worker.join()

    def _check_stop(self):
        if self.stop.is_set():
            raise RunStopped()

    def _save_progress(self, job, progress):
        _write(job / "progress.json", progress)
        self.on_change()

    def _worker(self, base, job, run, catalog, scene_ids, tools, progress, started_clock):
        timings = progress["timings"]
        try:
            with measure_seconds(timings, "setup_seconds"):
                tools = self._prepare_tools(base, job, run, tools, len(scene_ids), progress)
            for scene_id in scene_ids if tools else ():
                self._check_stop()
                scene_timings = {"outputs": {}}
                try:
                    with measure_seconds(scene_timings, "wall_seconds"):
                        progress.update(current_scene=scene_id, phase="checking", steps=None, current_stacker=None)
                        self._save_progress(job, progress)
                        self._evaluate_scene(base, job, catalog, catalog.scene(scene_id), tools, progress, scene_timings)
                finally:
                    _write(job / "timings" / f"{scene_id}.json", scene_timings)
            progress["status"] = "completed_with_errors" if progress["failed"] or progress["diagnostics_failed"] else "completed"
        except RunStopped:
            progress["status"] = "cancelled"
        except Exception as exc:
            progress.update(status="error", error=str(exc))
        finally:
            timings["wall_seconds"] = monotonic() - started_clock
            progress.update(finished_at=_now().isoformat(), current_scene=None, current_stacker=None,
                            setup=None, scoring=None, phase=None, steps=None)
            with self.lock:
                self.active = None
                self._save_progress(job, progress)

    def _prepare_tools(self, base, job, run, tools, scene_count, progress):
        ready = []
        setup_timings = progress["timings"]["stacker_setup_seconds"]
        self.setup.refresh_pins()
        for tool in tools:
            self._check_stop()
            log = job / f"{tool.id}-setup.log"

            def tell(message):
                progress["setup"] = {"stacker": tool.id, "message": message}
                self._save_progress(job, progress)

            try:
                with measure_seconds(setup_timings, tool.id):
                    path = self.setup.prepare(tool, log, self.stop, tell)
                    tell(f"Identifying the installed {tool.label} build")
                    version = self.setup.version(tool, path)
                    self._check_stop()
                output_id = self._output_id(run["variants"], tool, version)
                ready.append((output_id, replace(tool, executable=path)))
                progress["prepared"].append(tool.id)
            except RunStopped:
                raise
            except Exception as exc:
                log.parent.mkdir(parents=True, exist_ok=True)
                with log.open("a", encoding="utf-8") as stream:
                    stream.write(f"\n{exc}\n")
                progress["setup_errors"][tool.id] = {
                    "error": f"Could not set up {tool.label}. {exc}",
                    "log": log.relative_to(base).as_posix(),
                }
                progress["failed"] += scene_count
                self._save_progress(job, progress)
        progress["setup"] = None
        _write(base / "run.json", run)
        progress["output_ids"] = {tool.id: output_id for output_id, tool in ready}
        self._save_progress(job, progress)
        return ready

    def _evaluate_scene(self, base, job, catalog, scene, tools, progress, timings):
        output_timings = timings["outputs"]
        fingerprints = None
        pending = []
        for output_id, tool in tools:
            path = base / output_id / "results" / f"{scene.id}.json"
            previous = _read(path) if path.is_file() else {}
            if previous.get("status") == "ready" and (base / previous["image"]).is_file():
                if fingerprints is None:
                    fingerprints = compatible_scene_fingerprints(catalog, scene)
                if previous["scene_fingerprint"] in fingerprints:
                    progress["skipped"] += 1
                    output_timings[output_id] = {"status": "skipped"}
                    continue
            pending.append((path, output_id, tool))
        if not pending:
            self._save_progress(job, progress)
            return

        fingerprint = scene_fingerprint(catalog, scene)
        last_update = 0.0

        def measure(completed, total):
            nonlocal last_update
            now = monotonic()
            if completed == total or now - last_update >= 0.15:
                progress["steps"] = {"completed": completed, "total": total}
                last_update = now
                self._save_progress(job, progress)

        progress.update(phase="staging", steps={"completed": 0, "total": len(scene.frame_ids)})
        self._save_progress(job, progress)
        with TemporaryDirectory(prefix="work-", dir=base) as scratch:
            work = Path(scratch)
            (work / "frames").mkdir()
            frames = []
            input_error = None
            with measure_seconds(timings, "staging_seconds"):
                try:
                    for ordinal, frame_id in enumerate(scene.frame_ids):
                        self._check_stop()
                        path = f"frames/{ordinal:06d}.tif"
                        with measure_seconds(timings, "decode_seconds"):
                            pixels = catalog.decode(frame_id).data
                        with measure_seconds(timings, "tiff_seconds"):
                            stage_frame(work / path, pixels)
                        del pixels
                        frames.append(path)
                        measure(len(frames), len(scene.frame_ids))
                except RunStopped:
                    raise
                except Exception as exc:
                    input_error = f"Could not prepare {frame_id}: {exc}"

            for result, output_id, tool in pending:
                self._check_stop()
                row = {"scene_id": scene.id, "stacker": output_id, "scene_fingerprint": fingerprint}
                output = output_timings[output_id] = {}
                if input_error:
                    row.update(status="failed", error=input_error)
                else:
                    log = base / output_id / "logs" / f"{scene.id}.log"
                    dest = base / output_id / "images" / f"{scene.id}.tif"
                    try:
                        progress.update(phase="stacking", current_stacker=tool.id, steps=None)
                        last_update = 0.0
                        self._save_progress(job, progress)
                        with measure_seconds(output, "stacking_seconds"):
                            delivery = _render(tool, frames, work, log, self.stop, measure)
                        self._check_stop()
                        progress.update(phase="saving", steps=None)
                        self._save_progress(job, progress)
                        # Publish an incomplete receipt before replacing a stale delivery.
                        if result.is_file():
                            _write(result, {**row, "status": "unfinished"})
                        with measure_seconds(output, "saving_seconds"):
                            pixel_metadata = normalize_output(delivery, dest)
                        row.update(status="ready", image=dest.relative_to(base).as_posix(), **pixel_metadata)
                    except RunStopped:
                        output["status"] = "cancelled"
                        raise
                    except Exception as exc:
                        row.update(status="failed", error=str(exc))
                    if log.is_file():
                        row["log"] = log.relative_to(base).as_posix()
                output["status"] = row["status"]
                _write(result, row)
                if self.record_score and row["status"] == "ready" and has_benchmark_reference(scene):
                    progress.update(phase="scoring", scoring=tool.id)
                    self._save_progress(job, progress)
                    with measure_seconds(output, "scoring_seconds"):
                        row.update(self.record_score(catalog, scene, base, row, timings=output))
                    progress["scoring"] = None
                    progress["diagnostics_failed"] += int("score_explanation_error" in row)
                    _write(result, row)
                progress[row["status"]] += 1
                self._save_progress(job, progress)
