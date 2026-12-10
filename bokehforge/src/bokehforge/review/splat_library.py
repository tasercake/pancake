"""Index saved Gaussian PLYs and their optional calibrated views."""

from dataclasses import dataclass
from hashlib import sha256
import json
from math import atan, degrees, isfinite
from pathlib import Path

import numpy as np


GAUSSIAN_PROPERTIES = {
    "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity",
    "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
}


@dataclass(frozen=True)
class PlyHeader:
    count: int
    encoding: str
    offset: int
    fields: tuple
    vertex_first: bool

    @property
    def sh_degree(self):
        fields = sum(name.startswith("f_rest_") for name, _ in self.fields)
        return {0: 0, 9: 1, 24: 2, 45: 3, 72: 4}.get(fields)


def ply_header(path):
    with path.open("rb") as source:
        return read_ply_header(source)


def read_ply_header(source):
    fields = []
    count = 0
    occupied = False
    vertex_first = False
    vertex = False
    encoding = ""
    if source.readline(128).strip() != b"ply":
        raise ValueError("Expected a PLY file")
    remaining = 128 * 1024
    while remaining > 0:
        line = source.readline(remaining)
        remaining -= len(line)
        parts = line.decode("ascii").split()
        if parts == ["end_header"]:
            break
        if not line:
            raise ValueError("Missing PLY header terminator")
        if len(parts) == 3 and parts[0] == "format":
            encoding = parts[1]
        if len(parts) == 3 and parts[0] == "element":
            vertex = parts[1] == "vertex"
            if vertex:
                count = int(parts[2])
                vertex_first = not occupied
            occupied |= int(parts[2]) > 0
        if vertex and len(parts) >= 3 and parts[0] == "property":
            fields.append((parts[-1], parts[1]))
    else:
        raise ValueError("PLY header is too large")
    if count <= 0 or not GAUSSIAN_PROPERTIES <= {name for name, kind in fields if kind != "list"}:
        raise ValueError("Expected a 3D Gaussian PLY with colors, opacities, scales and rotations")
    return PlyHeader(count, encoding, source.tell(), tuple(fields), vertex_first)


PLY_SCALARS = {
    "char": "i1", "uchar": "u1", "short": "i2", "ushort": "u2", "int": "i4", "uint": "u4",
    "float": "f4", "double": "f8", "int8": "i1", "uint8": "u1", "int16": "i2", "uint16": "u2",
    "int32": "i4", "uint32": "u4", "float32": "f4", "float64": "f8",
}


def write_render_ply(source, output, header):
    """Convert vertex-first PLYs to the little-endian format PlayCanvas reads."""
    if (header.encoding not in {"ascii", "binary_big_endian"} or not header.vertex_first
            or any(kind not in PLY_SCALARS for _, kind in header.fields)):
        raise ValueError("The GPU renderer needs a scalar, vertex-first Gaussian PLY.")
    source.seek(0)
    comments = [line for line in source.read(header.offset).splitlines() if line.startswith(b"comment ")]
    output.write(b"ply\nformat binary_little_endian 1.0\n")
    for comment in comments:
        output.write(comment + b"\n")
    output.write(f"element vertex {header.count}\n".encode())
    for name, kind in header.fields:
        output.write(f"property {kind} {name}\n".encode())
    output.write(b"end_header\n")
    target_type = np.dtype([(name, "<" + PLY_SCALARS[kind]) for name, kind in header.fields])
    source_type = target_type.newbyteorder(">") if header.encoding != "ascii" else target_type
    for offset in range(0, header.count, 65_536):
        count = min(65_536, header.count - offset)
        if header.encoding == "ascii":
            rows = np.loadtxt(source, dtype=source_type, max_rows=count, ndmin=1)
        else:
            rows = np.fromfile(source, dtype=source_type, count=count)
        if len(rows) != count:
            raise ValueError("Truncated Gaussian PLY.")
        rows.astype(target_type, copy=False).tofile(output)


def ply_count(path):
    return ply_header(path).count


def file_revision(stat):
    identity = (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns)
    return sha256(str(identity).encode()).hexdigest()[:24]


def read_object(path):
    try:
        if path is not None and path.stat().st_size <= 8 * 1024 * 1024:
            value = json.loads(path.read_text(encoding="utf-8"))
            if isinstance(value, dict):
                return value
    except (OSError, ValueError, UnicodeError):
        pass
    return {}


def vector(value, length):
    if isinstance(value, list) and len(value) == length:
        if all(type(item) in (int, float) and abs(item) < 1e20 and isfinite(item) for item in value):
            return value
    return None


def camera(position, rotation, fov, aspect, label):
    if vector(position, 3) and vector(rotation, 4) and any(rotation) and 0 < fov < 178:
        return {"position": position, "quaternion": rotation, "fov": fov,
                "aspect": aspect if isfinite(aspect) and aspect > 0 else 1, "label": str(label)}
    return None


def camera_views(ply, metadata, descriptor):
    views = []
    capture_file = descriptor.get("capture")
    capture = read_object(Path(capture_file) if capture_file else ply.parent / "capture" / "capture.json")
    center = vector(capture.get("source_center"), 3)
    origin = vector(capture.get("camera_location_m"), 3)
    scale, width, height, gate, focal = (capture.get(key, 0) for key in
        ("positions_to_metres", "width_px", "height_px", "sensor_width_mm", "conjugate_length_mm"))
    if center and origin and all(type(item) in (int, float) and 0 < item < 1e20 for item in (scale, width, height, gate, focal)):
        position = [c + p / scale for c, p in zip(center, origin, strict=True)]
        capture_pose = camera(position, capture.get("camera_rotation_wxyz"),
                              degrees(2 * atan(gate * height / (2 * focal * width))), width / height, "Photographic view")
        if capture_pose:
            views.append(capture_pose)

    trajectory_file = descriptor.get("trajectory")
    trajectory = read_object(Path(trajectory_file) if trajectory_file else ply.with_name("trajectory.json"))
    normalization = metadata.get("camera_translation_scale")
    resolution = vector(trajectory.get("resolution"), 3)
    poses = trajectory.get("cameras", [])
    if not isinstance(poses, list):
        return views
    for index, pose in enumerate(poses[:192], 1):
        if not isinstance(pose, dict):
            continue
        position = vector(pose.get("position"), 3)
        if position is None:
            continue
        if trajectory.get("space") != "source" and type(normalization) in (int, float) and 0 < normalization < 1e20:
            position = [p * normalization / (normalization + .01) for p in position]
        intrinsics = vector(pose.get("intrinsics_px"), 4)
        normalized = pose.get("intrinsics_normalized")
        aspect = 1
        if intrinsics and intrinsics[1] > 0 and resolution and resolution[1] > 0:
            fov = degrees(2 * atan(resolution[1] / (2 * intrinsics[1])))
            aspect = resolution[2] / resolution[1]
        elif isinstance(normalized, list) and len(normalized) >= 2 and (row := vector(normalized[1], 3)) and row[1] > 0:
            fov = degrees(2 * atan(.5 / row[1]))
            if (first := vector(normalized[0], 3)) and first[0] > 0:
                aspect = row[1] / first[0]
        elif (values := vector(normalized, 4)) and values[1] > 0:
            fov = degrees(2 * atan(.5 / values[1]))
            if values[0] > 0:
                aspect = values[1] / values[0]
        else:
            fov = 45
        view = camera(position, pose.get("quaternion_wxyz"), fov, aspect, pose.get("label", f"Source camera {index}"))
        if view:
            views.append(view)
    return views


@dataclass(frozen=True)
class SplatAsset:
    id: str
    path: Path
    mesh: Path | None
    data: dict

    def file(self, part):
        if part == "ply":
            return self.path
        if part == "mesh" and self.mesh is not None:
            return self.mesh
        raise KeyError("Splat asset file unavailable")


def load_asset(path, descriptor):
    metadata = read_object(path.with_name("generation.json"))
    method = descriptor.get("method", metadata.get("model", "Saved PLY"))
    # Keep IDs stable when a registered directory is copied to a new mount.
    identity = descriptor.get("id", str(path.resolve()))
    asset_id = sha256(str(identity).encode()).hexdigest()[:24]
    mesh = descriptor.get("mesh")
    mesh = Path(mesh) if isinstance(mesh, str) else path.with_name("backing.glb")
    if mesh.suffix.lower() != ".glb" or not mesh.is_file():
        mesh = None
    stat = path.stat()
    header = ply_header(path)
    views = camera_views(path, metadata, descriptor)
    data = {
        "id": asset_id,
        "label": str(descriptor.get("label", metadata.get("label", path.stem)))[:160],
        "method": str(method)[:120],
        "seed": descriptor.get("seed", metadata.get("seed")),
        "gaussians": header.count, "sh_degree": header.sh_degree,
        "bytes": stat.st_size, "ply_version": file_revision(stat), "mesh": mesh is not None,
        "mesh_version": file_revision(mesh.stat()) if mesh is not None else None,
        "filename": path.name, "views": views,
        "up": descriptor.get("up", metadata.get("up", "y" if method in {"flashworld", "vist3a"} else "z")),
        "direction": vector(metadata.get("camera_direction"), 3),
        "orbit_center": vector(metadata.get("orbit_center"), 3),
        "mesh_transform": metadata.get("mesh_transform", {}),
    }
    return SplatAsset(asset_id, path, mesh, data)


class SplatLibrary:
    def __init__(self, store, extra_roots):
        self.store = store
        self.extra_roots = extra_roots
        self.assets = {}
        self.unavailable = []

    def scan(self):
        candidates = []
        manifest = read_object(self.store / "library.json")
        for entry in manifest.get("assets", []):
            if isinstance(entry, dict) and isinstance(entry.get("ply"), str):
                candidates.append((self.store / entry["ply"], entry))
        candidates.extend((path, {"id": str(path.relative_to(self.store))})
                          for path in sorted((self.store / "generated").glob("*/*/source.ply"))
                          if not path.parent.name.startswith("."))
        for root in self.extra_roots:
            paths = [root] if root.is_file() else sorted(root.rglob("*.ply"))
            candidates.extend((path, {}) for path in paths)
        assets, seen, unavailable = {}, set(), []
        for path, entry in candidates:
            try:
                stat = path.stat()
                key = (stat.st_dev, stat.st_ino)
                if key in seen:
                    continue
                asset = load_asset(path, entry)
            except (OSError, ValueError) as exc:
                if entry:
                    unavailable.append(f"{entry.get('label', path.name)} · {exc}")
                continue
            seen.add(key)
            assets[asset.id] = asset
        self.assets, self.unavailable = assets, unavailable

    def add_generated(self, path):
        asset = load_asset(path, {"id": str(path.relative_to(self.store))})
        self.assets[asset.id] = asset
        return asset.id

    def get(self, asset_id):
        if asset_id not in self.assets:
            raise KeyError("Gaussian splat is unavailable")
        return self.assets[asset_id]

    def list(self):
        return [asset.data for asset in self.assets.values()]
