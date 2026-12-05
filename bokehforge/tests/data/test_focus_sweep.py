import numpy as np
import pytest

from bokehforge.data._focus_sweep import SWEEP_SIZES, SWEEP_WEIGHTS, fit_focus_sweep, plan_focus_sweep, sample_sweep_size


def assert_coverage(depth, sweep, *, width, aperture):
    z = np.where((depth > 0) & (depth < 100), depth, np.inf)
    scale = 90**2 * width / (36 * 1000 * aperture)
    blur = np.full(z.shape, np.inf)
    for plane in sweep.planes_m:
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


def test_close_focus_bracket_covers_the_reference_depths_at_one_pose():
    depth = np.r_[0.12, np.linspace(0.15, 0.19, 701), 0.22]
    sweep = plan_focus_sweep(depth, clip_end=100, width=3840, focal_mm=90, sensor_mm=36, aperture=8)
    assert sweep.planes_m[0] == pytest.approx(0.12)
    assert sweep.planes_m[-1] == pytest.approx(0.22)
    assert_coverage(depth, sweep, width=3840, aperture=8)


def test_seeded_sweep_sizes_span_the_supported_range_and_peak_at_15():
    assert SWEEP_SIZES == tuple(range(2, 151))
    assert all(weight > 0 for weight in SWEEP_WEIGHTS)
    assert SWEEP_SIZES[np.argmax(SWEEP_WEIGHTS)] == 15
    assert sample_sweep_size(713, "insects", max_frames=2) == 2
    assert 2 <= sample_sweep_size(713, "insects", max_frames=9) <= 9


@pytest.mark.parametrize("count", [2, 15, 150])
@pytest.mark.parametrize("sky", [False, True])
def test_fitted_aperture_covers_a_macro_scene_at_the_requested_count(count, sky):
    depth = 1 / np.linspace(1 / .07, 1 / 7.2, 8001, dtype=np.float32)
    if sky:
        depth = np.r_[depth, np.inf]
    sweep, aperture = fit_focus_sweep(depth, clip_end=100, width=3840, focal_mm=90, sensor_mm=36,
                                      aperture=8, frame_count=count)
    assert sweep.geometry_range_m == pytest.approx((.07, 7.2))
    assert sweep.planes_m[0] == pytest.approx(.07)
    assert (sweep.planes_m[-1] > 100) if sky else (sweep.planes_m[-1] == pytest.approx(7.2))
    actual = np.asarray(sweep.planes_m, dtype=np.float32)
    assert len(actual) == count and np.all(np.diff(actual) > 0)
    scale = 90**2 * 3840 / (36 * 1000 * np.float32(aperture))
    blur = np.min(abs(1 / depth[:, None] - 1 / actual[None, :]), axis=1) * scale
    assert blur.max() <= 1


@pytest.mark.parametrize("count", [2, 150])
def test_fitted_sweep_keeps_distinct_float32_positions_on_a_flat_surface(count):
    depth = np.full(10, .2, dtype=np.float32)
    sweep, aperture = fit_focus_sweep(depth, clip_end=100, width=3840, focal_mm=90, sensor_mm=36,
                                      aperture=8, frame_count=count)
    assert len(np.unique(np.asarray(sweep.planes_m, dtype=np.float32))) == count
    assert sweep.geometry_range_m == pytest.approx((.2, .2))
    assert_coverage(depth, sweep, width=3840, aperture=aperture)
