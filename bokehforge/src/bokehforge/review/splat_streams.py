"""Build and reuse paged Spark representations of large Gaussian PLYs."""

from collections import deque
import json
import logging
from pathlib import Path
from shutil import copyfile
from tempfile import TemporaryDirectory
from threading import Lock, Thread

from filelock import FileLock, Timeout
import numpy as np

from .splat_library import file_revision, ply_header, read_object, vector
from .stacker_setup import EXE, RunSignal, RunStopped, executable, run_logged


SPARK_VERSION = "2.4.0"
MIN_SPLATS = 65_536
SCALARS = {
    "char": "i1", "uchar": "u1", "short": "i2", "ushort": "u2", "int": "i4", "uint": "u4",
    "float": "f4", "double": "f8", "int8": "i1", "uint8": "u1", "int16": "i2", "uint16": "u2",
    "int32": "i4", "uint32": "u4", "float32": "f4", "float64": "f8",
}
LOG = logging.getLogger(__name__)


def binary_bounds(path, stop):
    header = ply_header(path)
    order = {"binary_little_endian": "<", "binary_big_endian": ">"}.get(header.encoding)
    if not order or not header.vertex_first or any(kind not in SCALARS for _, kind in header.fields):
        return None
    dtype = np.dtype([(name, order + SCALARS[kind]) for name, kind in header.fields])
    lower, upper = np.full(3, np.inf), np.full(3, -np.inf)
    with path.open("rb") as source:
        source.seek(header.offset)
        for offset in range(0, header.count, 262_144):
            if stop.is_set():
                raise RunStopped()
            count = min(262_144, header.count - offset)
            rows = np.fromfile(source, dtype=dtype, count=count)
            if len(rows) != count:
                raise ValueError("Truncated Gaussian PLY")
            xyz = np.stack((rows["x"], rows["y"], rows["z"]), axis=-1, dtype=np.float64)
            finite = np.isfinite(xyz).all(axis=1, keepdims=True)
            lower = np.minimum(lower, xyz.min(axis=0, where=finite, initial=np.inf))
            upper = np.maximum(upper, xyz.max(axis=0, where=finite, initial=-np.inf))
    if not np.isfinite(lower).all():
        raise ValueError("No finite Gaussian centers")
    return [lower.tolist(), upper.tolist()]


class SplatStreams:
    def __init__(self, store, tool=None):
        self.directory = store / "viewer-cache" / f"spark-{SPARK_VERSION}"
        local_tool = store / "tools" / f"spark-{SPARK_VERSION}" / "bin" / ("build-lod" + EXE)
        self.tool = executable(tool.expanduser() if tool is not None else local_tool)
        if tool is not None and self.tool is None:
            raise ValueError(f"Spark build-lod is not executable: {tool}")
        self.stop = RunSignal()
        self.lock = Lock()
        self.queue = deque()
        self.pending = set()
        self.worker = None

    def paths(self, asset):
        base = self.directory / asset.id / asset.data["ply_version"]
        return base.with_suffix(".rad"), base.with_suffix(".json")

    @staticmethod
    def supports(asset):
        return asset.data["gaussians"] >= MIN_SPLATS and asset.data["sh_degree"] in (0, 1, 2, 3)

    def ready(self, asset):
        if not self.supports(asset):
            return None
        path, metadata = self.paths(asset)
        data = read_object(metadata)
        bounds = data.get("bounds")
        if not isinstance(bounds, list) or len(bounds) != 2 or not all(vector(row, 3) for row in bounds):
            return None
        try:
            stat = path.stat()
            if data.get("bytes") != stat.st_size or file_revision(asset.path.stat()) != asset.data["ply_version"]:
                return None
        except OSError:
            return None
        return {"version": file_revision(stat), "bounds": bounds}

    def file(self, asset, version):
        record = self.ready(asset)
        if record is None or record["version"] != version:
            raise KeyError("Streamed splat is unavailable")
        return self.paths(asset)[0]

    def build(self, asset):
        if not self.supports(asset) or self.ready(asset):
            return False
        if self.tool is None:
            raise ValueError(f"Install Spark {SPARK_VERSION} build-lod or pass --splat-lod-tool")
        path, metadata = self.paths(asset)
        path.parent.mkdir(parents=True, exist_ok=True)
        try:
            with FileLock(path.with_suffix(".lock"), timeout=0):
                if self.ready(asset) or file_revision(asset.path.stat()) != asset.data["ply_version"]:
                    return False
                bounds = binary_bounds(asset.path, self.stop)
                if bounds is None:
                    return False
                with TemporaryDirectory(dir=path.parent, prefix=".building-") as temp:
                    work = Path(temp)
                    source = work / "source.ply"
                    try:
                        source.symlink_to(asset.path.resolve())
                    except OSError:
                        copyfile(asset.path, source)
                    run_logged([self.tool, "--quick", "--gsplat", "--rad", str(source)], work,
                               path.with_suffix(".log"), self.stop, "Spark splat encoding")
                    result = work / "source-lod.rad"
                    with result.open("rb") as stream:
                        if stream.read(4) != b"RAD0":
                            raise ValueError("Spark encoder did not produce a RAD stream")
                    if file_revision(asset.path.stat()) != asset.data["ply_version"]:
                        return False
                    record = work / "stream.json"
                    record.write_text(json.dumps({"bounds": bounds, "bytes": result.stat().st_size}), encoding="utf-8")
                    result.replace(path)
                    record.replace(metadata)
                    return True
        except Timeout:
            # Another Stackroom instance is already preparing this revision.
            return False

    def prepare(self, assets):
        if self.tool is None:
            return
        with self.lock:
            if self.stop.is_set():
                return
            for asset in assets:
                key = (asset.id, asset.data["ply_version"])
                if self.supports(asset) and key not in self.pending and self.ready(asset) is None:
                    self.queue.append((key, asset))
                    self.pending.add(key)
            if self.queue and self.worker is None:
                self.worker = Thread(target=self._run, name="stackroom-splat-streams", daemon=True)
                self.worker.start()

    def _run(self):
        while True:
            with self.lock:
                if self.stop.is_set() or not self.queue:
                    self.worker = None
                    return
                key, asset = self.queue.popleft()
            try:
                self.build(asset)
            except RunStopped:
                return
            except (OSError, ValueError, RuntimeError) as exc:
                LOG.warning("Could not prepare streamed splat %s: %s", asset.id, exc)
            finally:
                with self.lock:
                    self.pending.discard(key)

    def close(self):
        self.stop.set()
        with self.lock:
            worker = self.worker
        if worker is not None:
            worker.join()
