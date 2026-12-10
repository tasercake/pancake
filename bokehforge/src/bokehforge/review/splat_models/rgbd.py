"""Build surface-oriented Gaussian splats from calibrated RGB-D observations."""

import json
import os
from pathlib import Path
from shutil import copyfile

import numpy as np
from scipy.spatial.transform import Rotation

from text_models import stage, write_json


PROPERTIES = ("x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
              "rot_0", "rot_1", "rot_2", "rot_3")


def normalized(vectors):
    return vectors / np.maximum(1e-12, np.linalg.norm(vectors, axis=-1, keepdims=True))


def calibration(path):
    data = json.loads(path.read_text(encoding="utf-8"))
    matrix = np.asarray(data["camera_to_world"], dtype=np.float32)
    window = np.asarray(data["perspective_window"], dtype=np.float32)
    if matrix.shape != (4, 4) or window.shape != (4,) or not np.isfinite(matrix).all() or not np.isfinite(window).all():
        raise ValueError(f"Invalid perspective calibration in {path}")
    left, right, bottom, top = window
    if not (right > left and top > bottom):
        raise ValueError(f"The perspective window is empty in {path}")
    if not np.allclose(matrix[:3, :3].T @ matrix[:3, :3], np.eye(3), atol=.002) or np.linalg.det(matrix[:3, :3]) < 0:
        raise ValueError(f"The camera-to-world matrix must contain a proper rotation in {path}")
    return matrix, window


def color_image(folder):
    path = folder / "color.npy"
    if path.is_file():
        return np.load(path, mmap_mode="r", allow_pickle=False)[..., :3]
    path = folder / "linear.exr"
    os.environ.setdefault("OPENCV_IO_ENABLE_OPENEXR", "1")
    import cv2

    bgr = cv2.imread(str(path), cv2.IMREAD_COLOR | cv2.IMREAD_ANYDEPTH)
    if bgr is None:
        raise ValueError(f"Supply color.npy or linear.exr in {folder}")
    return bgr[:, :, ::-1]


def unproject(folder, matrix, window, canonical, settings, phase):
    left, right, bottom, top = window
    z = np.load(folder / "depth.npy", allow_pickle=False, mmap_mode="r")
    if z.ndim != 2 or min(z.shape) < 3 or max(z.shape) > 8192:
        raise ValueError(f"Depth in {folder} needs a 2D array between 3 and 8192 pixels per side")
    color = color_image(folder)
    if color.shape != (*z.shape, 3):
        raise ValueError(f"RGB and depth dimensions differ in {folder}")
    height, width = z.shape
    u = left + (right - left) * ((np.arange(width, dtype=np.float32) + .5) / width)
    v = top - (top - bottom) * ((np.arange(height, dtype=np.float32) + .5) / height)
    valid = np.isfinite(z) & (z > 0)
    z = np.where(valid, z, 0).astype(np.float32)
    local = np.stack((z * u[None, :], z * v[:, None], -z), axis=-1)
    xyz = local @ matrix[:3, :3].T + matrix[:3, 3]
    dx, dy = xyz[1:-1, 2:] - xyz[1:-1, :-2], xyz[:-2, 1:-1] - xyz[2:, 1:-1]
    pitch = z[1:-1, 1:-1] * (right - left) / width
    step = settings["continuity"] * pitch
    take = valid[1:-1, 1:-1] & (np.linalg.norm(dx, axis=-1) < step) & (np.linalg.norm(dy, axis=-1) < step)
    take &= valid[1:-1, :-2] & valid[1:-1, 2:] & valid[:-2, 1:-1] & valid[2:, 1:-1]
    take &= np.isfinite(color[1:-1, 1:-1]).all(axis=-1)
    stride = settings["stride"]
    lattice = np.zeros_like(take)
    lattice[phase // stride::stride, phase % stride::stride] = True
    take &= lattice
    p = xyz[1:-1, 1:-1][take]
    tangent = normalized(dx[take])
    normal = normalized(np.cross(tangent, dy[take]))
    to_eye = normalized(matrix[:3, 3] - p)
    normal[np.sum(normal * to_eye, axis=-1) < 0] *= -1
    orientation = np.stack((tangent, normalized(np.cross(normal, tangent)), normal), axis=2)
    weight = settings["view_weight"]
    priority = weight * np.sum(normal * normalized(canonical - p), axis=-1) + (1 - weight) * np.sum(normal * to_eye, axis=-1)
    useful = np.linalg.norm(normal, axis=1) > .5
    return tuple(arr[useful] for arr in (p, color[1:-1, 1:-1][take], orientation, priority, pitch[take]))


def write_cloud(path, observations, settings):
    pos, rgb, rotation, priority, pitch = (np.concatenate(maps) for maps in zip(*observations, strict=True))
    if len(pos) < 16:
        raise ValueError("The selected views contain too few continuous depth samples")
    voxel = float(np.median(pitch) * settings["voxel"])
    order = np.argsort(-priority, kind="stable")
    cells = np.floor((pos[order] - pos.min(axis=0)) / voxel).astype(np.int64)
    _, best = np.unique(cells, axis=0, return_index=True)
    keep = order[np.sort(best)]
    p, rgb, rot, pitch = (column[keep] for column in (pos, rgb, rotation, pitch))
    cloud = np.empty((len(p), len(PROPERTIES)), dtype="<f4")
    cloud[:, :3] = p + rot[:, :, 2] * pitch[:, None] * settings.get("mesh_offset", 0)
    cloud[:, 3:6] = (np.clip(rgb, 0, 16) - .5) / .28209479177
    cloud[:, 6] = settings["opacity"]
    cloud[:, 7:10] = np.log(pitch[:, None] * [settings["footprint"], settings["footprint"], settings["thickness"]])
    cloud[:, 10:] = Rotation.from_matrix(rot).as_quat(scalar_first=True)
    with path.open("wb") as out:
        header = f"ply\nformat binary_little_endian 1.0\nelement vertex {len(cloud)}\n"
        out.write((header + "".join(f"property float {name}\n" for name in PROPERTIES) + "end_header\n").encode())
        cloud.tofile(out)
    return len(cloud), voxel


def copy_mesh(path, output, s):
    with path.open("rb") as stream:
        if stream.read(4) != b"glTF":
            raise ValueError("The backing mesh must be a binary glTF (.glb)")
    copyfile(path, output / "backing.glb")
    return {"scale": s["mesh_scale"], "translation": s["mesh_translation"], "rotation": s["mesh_rotation"]}


def observation_order(folder):
    try:
        angle = float(folder.name)
    except ValueError:
        angle = np.nan
    return (0, angle, folder.name) if np.isfinite(angle) else (1, 0, folder.name)


def reconstruct(job, output):
    s = job["settings"]
    source = Path(s["observations"])
    folders = [source / f"{angle:g}" for angle in s["views"]]
    if not folders:
        folders = sorted((folder for folder in source.iterdir() if (folder / "camera.json").is_file()),
                         key=observation_order)
        if not folders:
            raise ValueError("The RGB-D project needs at least one calibrated observation folder")
    calibrations = [calibration(folder / "camera.json") for folder in folders]
    reference_file = source / "camera.json"
    reference = calibration(reference_file) if reference_file.is_file() else None
    canonical = reference[0][:3, 3] if reference else np.mean([matrix[:3, 3] for matrix, _ in calibrations], axis=0)
    phase = job["seed"] % s["stride"]**2 if s["vary_sampling"] else 0
    surfaces = []
    for i, (folder, (matrix, window)) in enumerate(zip(folders, calibrations, strict=True), 1):
        stage(f"Unprojecting calibrated observation {i} of {len(folders)}")
        surfaces.append(unproject(folder, matrix, window, canonical, s, phase))
    stage("Fusing and writing the surface Gaussians")
    count, voxel = write_cloud(output / "source.ply", surfaces, s)
    named = [(f"Observation {folder.name}{'°' if observation_order(folder)[0] == 0 else ''}", pose)
             for folder, pose in zip(folders, calibrations, strict=True)]
    if reference:
        named.insert(0, ("Reference camera", reference))
    write_json(output / "trajectory.json", {"space": "source", "cameras": [{
        "label": name, "position": matrix[:3, 3].tolist(),
        "quaternion_wxyz": Rotation.from_matrix(matrix[:3, :3]).as_quat(scalar_first=True).tolist(),
        "intrinsics_normalized": [1 / float(window[1] - window[0]), 1 / float(window[3] - window[2]), .5, .5],
    } for name, (matrix, window) in named]})
    return {"gaussians": count, "voxel_size": voxel, "up": "z", "trajectory": "trajectory.json",
            "observations": [folder.name for folder in folders]}
