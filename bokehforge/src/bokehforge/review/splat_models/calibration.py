"""Calibrate and compact learned 3DGS output without replacing its shape or radiance."""

from pathlib import Path

import numpy as np
from scipy.spatial.transform import Rotation

from ..splat_library import PLY_SCALARS, ply_header
from .harmonics import DC, basis, sampling_directions
from .runtime import MAX_GAUSSIANS


Y_UP_TO_Z_UP = np.array([[-1., 0., 0.], [0., 0., 1.], [0., 1., 0.]])


def raw_rows(path):
    header = ply_header(Path(path))
    if header.encoding != "binary_little_endian" or not header.vertex_first or not header.sh_degree:
        raise ValueError("Expected a binary 3DGS PLY with native directional RGB")
    dtype = np.dtype([(key, "<" + PLY_SCALARS[kind]) for key, kind in header.fields])
    rows = np.memmap(path, dtype=dtype, mode="r", offset=header.offset, shape=(header.count,))
    if header.offset + rows.nbytes != Path(path).stat().st_size:
        raise ValueError("The learned output has an unexpected PLY payload size")
    return rows, header.sh_degree


def fields(rows, keys):
    return np.column_stack([rows[key] for key in keys])


def directional(rows, input_degree, output_degree):
    original = (input_degree + 1)**2 - 1
    retained = (output_degree + 1)**2 - 1
    channels = [[f"f_rest_{color * original + i}" for i in range(retained)] for color in range(3)]
    return np.stack([fields(rows, names) for names in channels], axis=-1)


def coarse_bounds(points, opacity):
    core = points[opacity >= -3.9]
    if len(core) < max(256, len(points) // 30):
        core = points
    low, high = np.quantile(core, [.005, .995], axis=0)
    extent = float(np.max(high - low))
    if extent <= 1e-8:
        raise ValueError("The learned subject has degenerate extent")
    return low, high, extent


def select_rows(points, opacity, scales, config, extent):
    low, high, _ = coarse_bounds(points, opacity)
    # Remove isolated faint depth tails without cropping the main surface.
    inside = np.all((points >= low - .12 * extent) & (points <= high + .12 * extent), axis=1)
    return inside & (opacity >= config["minimum_opacity_logit"]) & (scales.max(axis=1) < np.log(.24 * extent))


def cap_samples(points, opacity, log_scales, count, seed):
    if len(points) <= count:
        return np.arange(len(points))
    span = max(float(np.ptp(points, axis=0).max()), 1e-8)
    cells = np.clip(((points - points.min(axis=0)) * (95 / span)).astype(np.int32), 0, 95)
    codes = (cells[:, 0] * 96 + cells[:, 1]) * 96 + cells[:, 2]
    occupancy = np.bincount(codes)[codes]
    # Alpha and projected footprint estimate contribution. Penalize redundant
    # samples within a voxel while preserving low-density connected details.
    log_area = np.sort(log_scales, axis=1)[:, 1:].sum(axis=1)
    local_area = np.exp(np.clip(log_area - np.median(log_area), -4, 3))
    alpha = np.exp(-np.logaddexp(0, -opacity))
    weight = (.08 + alpha) * np.sqrt(local_area) / np.sqrt(occupancy)
    rank = -np.log(np.random.default_rng(seed).uniform(1e-12, 1., len(points))) / weight
    return np.sort(np.argpartition(rank, count - 1)[:count])


def calibrate(raw, output, extent_m, seed, config, metadata):
    rows, input_degree = raw_rows(raw)
    degree = min(input_degree, config["max_sh_degree"])
    point = fields(rows, "xyz")
    quat = fields(rows, (f"rot_{i}" for i in range(4)))
    logs = fields(rows, (f"scale_{i}" for i in range(3)))
    dc = fields(rows, (f"f_dc_{i}" for i in range(3)))
    terms = directional(rows, input_degree, degree)
    opacity = np.asarray(rows["opacity"])
    finite = np.isfinite(np.column_stack((point, quat, logs, dc, opacity))).all(axis=1)
    finite &= np.isfinite(terms).all(axis=(1, 2)) & (np.linalg.norm(quat, axis=1) > 1e-7)
    finite &= np.linalg.norm(terms, axis=(1, 2)) > 1e-5
    ids = np.flatnonzero(finite)
    if len(ids) < 512:
        raise ValueError("The model returned too few finite directional Gaussians")
    _, _, rough_extent = coarse_bounds(point[ids], opacity[ids])
    keep = select_rows(point[ids], opacity[ids], logs[ids], config, rough_extent)
    if config["foreground"] == "connected":
        from .foreground import select

        origin = np.asarray(metadata.get("orbit_center", np.median(point[ids[keep]], axis=0)), dtype=np.float32)
        candidates = ids[keep]
        rgb = np.clip(.5 + DC * dc[candidates], 0, 1)
        selection = select(point[candidates], opacity[candidates], logs[candidates], rgb, origin,
                           {**config, "foreground_radius": rough_extent * .82,
                            "up_axis": 1 if metadata.get("up") == "y" else 2})
        if np.count_nonzero(selection) >= 512:
            keep[keep] = selection
    ids = ids[keep]
    if len(ids) < 512:
        raise ValueError("Foreground isolation left too few model Gaussians")
    ids = ids[cap_samples(point[ids], opacity[ids], logs[ids], config["max_gaussians"], seed)]
    # Source camera conventions for both learned workers are y-up and +Z front.
    rotation = Y_UP_TO_Z_UP if metadata.get("up") == "y" else np.eye(3)
    points = point[ids] @ rotation.T
    lower, upper = points.min(axis=0), points.max(axis=0)
    span = upper - lower
    if float(span.max()) <= 1e-8:
        raise ValueError("The retained subject has no measurable extent")
    scale = extent_m / float(span.max())
    center = (lower + upper) / 2
    center[2] = lower[2]
    points = (points - center) * scale
    orientation = (Rotation.from_matrix(rotation) * Rotation.from_quat(quat[ids], scalar_first=True)).as_quat(scalar_first=True)
    quadrature = sampling_directions(64)
    channels = (degree + 1)**2 - 1
    canonical = basis(quadrature)[:, 1:channels + 1]
    original = basis(quadrature @ rotation)[:, 1:channels + 1]
    sh_transform = np.linalg.lstsq(canonical, original, rcond=None)[0].astype(np.float32)
    sh = sh_transform @ terms[ids]
    # SH rotation is a change of coordinates, so the native angular energy is preserved.
    cap = np.log(extent_m * config["maximum_relative_sigma"])
    log_scales = np.minimum(logs[ids] + np.log(scale), cap)
    names = ("x", "y", "z", *(f"f_dc_{i}" for i in range(3)), *(f"f_rest_{i}" for i in range(3 * channels)),
             "opacity", *(f"scale_{i}" for i in range(3)), *(f"rot_{i}" for i in range(4)))
    header = ["ply", "format binary_little_endian 1.0", "comment Z-up metric 3D Gaussian splat",
              f"element vertex {len(ids)}", *(f"property float {name}" for name in names), "end_header", ""]
    with output.open("wb") as stream:
        stream.write("\n".join(header).encode("ascii"))
        for i in range(0, len(ids), 65536):
            batch = slice(i, i + 65536)
            rest = sh[batch].transpose(0, 2, 1).reshape(-1, 3 * channels)
            block = np.column_stack((points[batch], dc[ids[batch]], rest, opacity[ids[batch]],
                                     log_scales[batch], orientation[batch]))
            block.astype("<f4").tofile(stream)
    return span * scale, {"kept_gaussians": len(ids), "source_gaussians": len(rows), "sh_degree": degree,
                          "source_to_metres": scale, "bound_extent_m": float((span * scale).max())}
