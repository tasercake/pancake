import numpy as np
import pytest

from bokehforge.data._focus_sweep import plan_focus_sweep


def assert_coverage(depth, sweep, *, width, aperture):
    z = np.where((depth > 0) & (depth < 100), depth, np.inf)
    scale = 90**2 * width / (36 * 1000 * aperture)
    blur = np.full(z.shape, np.inf)
    for plane in sweep.planes_m:
        if sweep.rail:
            working = sweep.working_distance_m
            error = abs(1 / (z - (plane - working)) - 1 / working)
        else:
            error = abs(1 / z - 1 / plane)
        blur = np.minimum(blur, error * scale)
    assert blur.max() <= 1


def test_fixed_camera_covers_near_far_and_infinite_background():
    depth = np.r_[0, 0.08, np.linspace(0.17, 0.25, 999), 7.2, np.inf]
    sweep = plan_focus_sweep(depth, clip_end=100, width=3840, focal_mm=90, sensor_mm=36, aperture=8)
    assert sweep.planes_m[0] == pytest.approx(0.08)
    assert sweep.planes_m[-1] > 100
    assert sweep.geometry_range_m == pytest.approx((0.08, 7.2))
    assert sweep.infinite_background
    assert_coverage(depth, sweep, width=3840, aperture=8)


def test_aperture_and_resolution_change_count_without_shortening_the_bracket():
    depth = np.linspace(0.19, 0.42, 2000)
    options = dict(clip_end=100, focal_mm=90, sensor_mm=36)
    wide_open = plan_focus_sweep(depth, width=3840, aperture=4, **options)
    stopped_down = plan_focus_sweep(depth, width=3840, aperture=11, **options)
    preview = plan_focus_sweep(depth, width=640, aperture=11, **options)
    assert len(wide_open.planes_m) > len(stopped_down.planes_m) > len(preview.planes_m)
    for sweep, width, aperture in ((wide_open, 3840, 4), (stopped_down, 3840, 11), (preview, 640, 11)):
        assert (sweep.planes_m[0], sweep.planes_m[-1]) == pytest.approx((depth[0], depth[-1]))
        assert_coverage(depth, sweep, width=width, aperture=aperture)


def test_rail_covers_all_depths_from_behind_the_reference_pose():
    depth = np.r_[0.12, np.linspace(0.15, 0.19, 701), 0.22]
    options = dict(clip_end=100, width=3840, focal_mm=90, sensor_mm=36, aperture=8, rail=True)
    sweep = plan_focus_sweep(depth, **options)
    assert sweep.rail
    assert sweep.working_distance_m == depth[-1]
    assert sweep.planes_m[0] == depth[0]
    assert_coverage(depth, sweep, width=3840, aperture=8)
    assert not plan_focus_sweep(np.r_[depth, 0], **options).rail
