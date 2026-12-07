"""Sample a physical subject bracket at fixed optics."""

from dataclasses import dataclass
from math import ceil

import numpy as np


MIN_SWEEP_FRAMES = 2
BLUE_WAVELENGTH_M = 460e-9


@dataclass(frozen=True)
class FocusSweep:
    planes_m: tuple[float, ...]
    offsets_m: tuple[float, ...]
    required_frames: int


def _spacing(near, far, interval, limit):
    required = max(MIN_SWEEP_FRAMES, 1 + ceil((far - near) / interval))
    count = required if limit is None else min(required, limit)
    return np.linspace(near, far, count), required


def focus_sweep(near, far, *, width, lens_mm, sensor_mm, aperture, aperture_ratio=1,
                travel_at_m=None, cone_tangent=None, field_m=None, blur_m=None, max_frames=None):
    """Derive the exposure count, or sample the same bracket sparsely on request.

    Distances are axial in the reference camera. For a rail or stage, offsets
    translate the camera along its forward axis at a fixed focus setting.
    The bound is on additional geometric defocus at the nearest exposure.
    """
    far = max(far, float(np.nextafter(np.float32(near), np.float32(np.inf))))
    tolerance = .995  # Allow for Blender storing focus distance in float32.
    if cone_tangent is not None:
        # An objective's optical bandwidth sets the finer useful spacing
        # limit when the detector oversamples its diffraction spot.
        diameter = max(field_m / width, blur_m or 0)
        radius = tolerance * diameter / (2 * cone_tangent)
        planes, required = _spacing(near, far, 2 * radius, max_frames)
    else:
        allowance_m = max(sensor_mm / (1000 * width), .61 * BLUE_WAVELENGTH_M * aperture)
        scale = (lens_mm / 1000)**2 * max(1, 1 / aperture_ratio) / (allowance_m * aperture)
        reciprocal_radius = tolerance / scale
        if travel_at_m is None:
            diopters, required = _spacing(-1 / near, -1 / far, 2 * reciprocal_radius, max_frames)
            planes = -1 / diopters
        else:
            depth_radius = reciprocal_radius * travel_at_m**2 / (1 + reciprocal_radius * travel_at_m)
            planes, required = _spacing(near, far, 2 * depth_radius, max_frames)
    offsets = np.zeros_like(planes) if travel_at_m is None else planes - travel_at_m
    return FocusSweep(tuple(float(plane) for plane in planes),
                      tuple(float(offset) for offset in offsets), required)
