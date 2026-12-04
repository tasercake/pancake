"""Cover the visible camera-space depths with Cycles' paraxial focus model."""

from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class FocusSweep:
    planes_m: tuple[float, ...]
    geometry_range_m: tuple[float, float]
    infinite_background: bool
    rail: bool

    @property
    def working_distance_m(self):
        return self.planes_m[-1] if self.rail else None


def _cover(depths, before, after):
    """Keep both endpoints and greedily cover the remaining occupied depths."""
    near, far = float(depths[0]), float(depths[-1])
    if near == far:
        raise ValueError("The reference contains only one focus depth")
    first = int(depths.searchsorted(near + after, side="right"))
    last = int(depths.searchsorted(far - before, side="left"))
    planes = [near]
    while first < last:
        plane = float(depths[first]) + before
        planes.append(plane)
        first = int(depths.searchsorted(plane + after, side="right"))
    return (*planes, far)


def plan_focus_sweep(z_depth, *, clip_end, width, focal_mm, sensor_mm, aperture, aperture_ratio=1, rail=False,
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
    # Leave room for the camera's float32 focus distance and rail transforms.
    radius = 0.999 * blur_px / diameter
    if rail and not infinity:
        # The reference is at the forwardmost pose. All slice cameras
        # retreat from it, keeping the reference footprint in the field of view.
        reciprocal = 1 / far
        before = radius * far / (reciprocal + radius)
        after = radius * far / (reciprocal - radius) if radius < reciprocal else float("inf")
        planes = _cover(depth, before, after)
    else:
        # Increasing -1/z orders the planes near to far. Empty sky is infinity.
        rail = False
        diopters = -1 / depth
        if infinity:
            diopters = np.append(diopters, 0.0)
        infinity_focus = max(far * 2, 1000 / radius)
        planes = tuple(-1 / d if d else infinity_focus for d in _cover(diopters, radius, radius))
    return FocusSweep(planes, (near, far), infinity, rail)
