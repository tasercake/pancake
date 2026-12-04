"""Cover the visible camera-space depths with Cycles' paraxial focus model."""

from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class FocusSweep:
    planes_m: tuple[float, ...]
    geometry_range_m: tuple[float, float]
    infinite_background: bool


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
    z_depth = np.asarray(z_depth)
    depth = z_depth[np.isfinite(z_depth) & (z_depth > 0) & (z_depth <= clip_end)].astype(np.float64)
    if not depth.size:
        raise ValueError("No visible geometry in the reference Z pass")
    infinity = depth.size < z_depth.size
    depth.sort()
    near, far = float(depth[0]), float(depth[-1])
    aperture_mm = focal_mm / aperture * max(1, 1 / aperture_ratio)
    diameter = width * focal_mm * aperture_mm / (1000 * sensor_mm)
    # Leave room for the camera's float32 focus distance.
    radius = 0.999 * blur_px / diameter
    # Increasing -1/z orders the planes near to far. Empty sky is infinity.
    diopters = -1 / depth
    if infinity:
        diopters = np.append(diopters, 0.0)
    infinity_focus = max(far * 2, 1000 / radius)
    planes = tuple(-1 / d if d else infinity_focus for d in _cover(diopters, radius))
    return FocusSweep(planes, (near, far), infinity)
