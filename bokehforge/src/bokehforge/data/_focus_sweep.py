"""Cover the visible camera-space depths with Cycles' paraxial focus model."""

from dataclasses import dataclass
from math import exp
from random import Random

import numpy as np


MIN_SWEEP_FRAMES = 2
MAX_SWEEP_FRAMES = 150
SWEEP_MODE = 15
SWEEP_SIZES = tuple(range(MIN_SWEEP_FRAMES, MAX_SWEEP_FRAMES + 1))
# Concentrate the draw around a practical stack length, with a longer right
# tail and some probability for every supported size.
SWEEP_WEIGHTS = tuple(
    exp(-abs(size - SWEEP_MODE) / (8 if size < SWEEP_MODE else 7)) + .008 + (size == SWEEP_MODE)
    for size in SWEEP_SIZES
)


@dataclass(frozen=True)
class FocusSweep:
    planes_m: tuple[float, ...]
    geometry_range_m: tuple[float, float]
    infinite_background: bool


def sample_sweep_size(seed, scenario, max_frames=MAX_SWEEP_FRAMES):
    if not MIN_SWEEP_FRAMES <= max_frames <= MAX_SWEEP_FRAMES:
        raise ValueError(f"The maximum sweep size must be {MIN_SWEEP_FRAMES} to {MAX_SWEEP_FRAMES}")
    end = max_frames - MIN_SWEEP_FRAMES + 1
    rng = Random(f"BokehForge focus sweep {seed} {scenario}")
    return rng.choices(SWEEP_SIZES[:end], weights=SWEEP_WEIGHTS[:end])[0]


def _visible_geometry(z_depth, clip_end):
    z_depth = np.asarray(z_depth)
    depth = z_depth[np.isfinite(z_depth) & (z_depth > 0) & (z_depth <= clip_end)]
    if not depth.size:
        raise ValueError("No visible geometry in the reference Z pass")
    return depth, depth.size < z_depth.size


def _blur_scale(width, focal_mm, sensor_mm, aperture_ratio):
    return width * focal_mm**2 / (1000 * sensor_mm) * max(1, 1 / aperture_ratio)


def fit_focus_sweep(z_depth, *, clip_end, width, focal_mm, sensor_mm, aperture, aperture_ratio=1, frame_count):
    """Fit exactly this many focal planes and stop down to cover the full bracket."""
    if frame_count not in SWEEP_SIZES:
        raise ValueError(f"A focus sweep must contain {MIN_SWEEP_FRAMES} to {MAX_SWEEP_FRAMES} frames")
    depth, infinity = _visible_geometry(z_depth, clip_end)
    near, far = float(depth.min()), float(depth.max())
    start, end = -1 / near, 0.0 if infinity else -1 / far
    # Keep frames distinguishable in Blender's float32 focus distance even
    # when every visible surface falls on the same plane.
    minimum_span = abs(start) * (frame_count - 1) * 4 * np.finfo(np.float32).eps
    end = max(end, start + minimum_span)
    interval = (end - start) / (frame_count - 1)
    scale = _blur_scale(width, focal_mm, sensor_mm, aperture_ratio)
    # Uniform spacing in reciprocal depth covers even the unoccupied gaps.
    # Allow for rounding of the optical settings and the distant sky plane.
    aperture = max(aperture, scale * interval / (2 * .995))
    diopters = np.linspace(start, end, frame_count)
    if infinity:
        distant = max(2 * far, -2 / diopters[-2], 1000 * scale / aperture)
        diopters[-1] = -1 / distant
    planes = tuple(float(-1 / diopter) for diopter in diopters)
    return FocusSweep(planes, (near, far), infinity), aperture


def _cover(depths, radius):
    """Keep both endpoints and greedily cover the remaining occupied depths."""
    near, far = float(depths[0]), float(depths[-1])
    if near == far:
        raise ValueError("The reference contains only one focus depth")
    first = int(depths.searchsorted(near + radius, side="right"))
    last = int(depths.searchsorted(far - radius, side="left"))
    planes = [near]
    while first < last:
        plane = float(depths[first]) + radius
        planes.append(plane)
        first = int(depths.searchsorted(plane + radius, side="right"))
    return (*planes, far)


def plan_focus_sweep(z_depth, *, clip_end, width, focal_mm, sensor_mm, aperture, aperture_ratio=1,
                     blur_px=1.0):
    """Find focal planes with at most one pixel of defocus by default.

    Cycles applies the perspective camera aperture to a plane perpendicular
    to the optical axis. The largest blur diameter in pixels is the aperture
    diameter times the projected focal length and the reciprocal-depth gap.
    """
    depth, infinity = _visible_geometry(z_depth, clip_end)
    depth = depth.astype(np.float64, copy=False)
    depth.sort()
    near, far = float(depth[0]), float(depth[-1])
    diameter = _blur_scale(width, focal_mm, sensor_mm, aperture_ratio) / aperture
    # Leave room for the camera's float32 focus distance.
    radius = 0.999 * blur_px / diameter
    # Increasing -1/z orders the planes near to far. Empty sky is infinity.
    diopters = -1 / depth
    if infinity:
        diopters = np.append(diopters, 0.0)
    infinity_focus = max(far * 2, 1000 / radius)
    planes = tuple(-1 / d if d else infinity_focus for d in _cover(diopters, radius))
    return FocusSweep(planes, (near, far), infinity)
