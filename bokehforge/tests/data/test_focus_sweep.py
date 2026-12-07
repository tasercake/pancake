import numpy as np
import pytest

from bokehforge.data._focus_sweep import BLUE_WAVELENGTH_M, focus_sweep


def test_fixed_camera_covers_the_subject_in_diopters():
    near, far = .24, .46
    sweep = focus_sweep(near, far, width=3840, lens_mm=90, sensor_mm=36, aperture=8)
    planes = np.asarray(sweep.planes_m, dtype=np.float32)
    diopters = 1 / planes
    assert (planes[0], planes[-1]) == pytest.approx((near, far))
    spacing = np.diff(diopters)
    assert spacing == pytest.approx(np.full(spacing.shape, spacing[0]), abs=1e-6)
    scale = .09**2 / (.036/3840 * 8)
    depth = np.linspace(near, far, 2000)
    assert np.max(np.min(np.abs(1/depth[:, None] - diopters), axis=1)) * scale <= 1
    assert sweep.offsets_m == (0,) * len(planes)
    assert len(planes) == sweep.required_frames


def test_fixed_lens_rail_moves_the_camera_by_the_declared_offsets():
    near, far, working_distance = .0791, .0809, .08
    width, lens_mm, sensor_mm, aperture = 3840, 416, 6.4, 32
    sweep = focus_sweep(near, far, width=width, lens_mm=lens_mm, sensor_mm=sensor_mm,
                        aperture=aperture, travel_at_m=working_distance)
    assert np.asarray(sweep.offsets_m) + working_distance == pytest.approx(sweep.planes_m)
    depth = np.linspace(near, far, 2100)
    distances = depth[:, None] - sweep.offsets_m
    pitch = sensor_mm / (1000 * width)
    tolerance = max(pitch, .61 * BLUE_WAVELENGTH_M * aperture)
    circle_m = (lens_mm/1000)**2 / aperture * np.abs(1/distances - 1/working_distance)
    assert np.max(np.min(circle_m, axis=1)) <= tolerance
    assert len(sweep.planes_m) < 100


def test_objective_overlap_uses_the_object_space_cone_and_preserves_sparse_endpoints():
    near, far, working_distance = .01993, .02003, .02
    options = dict(width=3840, lens_mm=50, sensor_mm=4.8, aperture=57,
                   cone_tangent=.436, field_m=.00024, blur_m=.35e-6, travel_at_m=working_distance)
    complete = focus_sweep(near, far, **options)
    sparse = focus_sweep(near, far, max_frames=3, **options)
    assert np.diff(complete.planes_m).max() * .436 < .35e-6
    assert sparse.planes_m == pytest.approx((near, (near+far)/2, far))
    assert sparse.required_frames == len(complete.planes_m)
    assert len(sparse.planes_m) < sparse.required_frames


def test_flat_subject_uses_two_distinct_float32_focus_positions():
    sweep = focus_sweep(.2, .2, width=3840, lens_mm=90, sensor_mm=36, aperture=8)
    assert len(np.unique(np.asarray(sweep.planes_m, dtype=np.float32))) == 2
