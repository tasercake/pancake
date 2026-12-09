"""Sample a physical subject bracket at fixed optics."""

from dataclasses import dataclass
from math import ceil, hypot, sqrt

import numpy as np


MIN_SWEEP_FRAMES = 2
BLUE_WAVELENGTH_M = 460e-9
GREEN_WAVELENGTH_MM = .000550


@dataclass(frozen=True)
class FocusSweep:
    planes_m: tuple[float, ...]
    offsets_m: tuple[float, ...]
    required_frames: int


def sensor_filter(width, sensor_mm, working_aperture):
    """Approximate the in-focus diffraction core and the sensor footprint."""
    pitch_mm = sensor_mm / width
    airy_fwhm_px = 1.028 * GREEN_WAVELENGTH_MM * working_aperture / pitch_mm
    if airy_fwhm_px <= .25:
        return "BOX", 1., airy_fwhm_px
    # Match the Airy core to a Gaussian and add the variance of a unit-width
    # pixel box. Cycles' Gaussian filter width is four standard deviations.
    sigma_px = hypot(airy_fwhm_px / 2.35482, 1 / sqrt(12))
    return "GAUSSIAN", 4 * sigma_px, airy_fwhm_px


def _spacing(near, far, interval, limit):
    required = max(MIN_SWEEP_FRAMES, 1 + ceil((far - near) / interval))
    count = required if limit is None else min(required, limit)
    return np.linspace(near, far, count), required


def focus_sweep(near, far, *, width, lens_mm, sensor_mm, aperture, aperture_ratio=1,
                travel_at_m=None, max_frames=None):
    """Derive the exposure count, or sample the same bracket sparsely on request.

    Distances are axial in the reference camera. For a rail, offsets
    translate the camera along its forward axis at a fixed focus setting.
    The bound is on additional geometric defocus at the nearest exposure.
    """
    far = max(far, float(np.nextafter(np.float32(near), np.float32(np.inf))))
    tolerance = .995  # Allow for Blender storing focus distance in float32.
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
