import numpy as np
import pytest
from scipy.fft import fft2

from bokehforge.data._wave_capture import (
    CONDENSER_RINGS,
    OBJECT_FIELD_M,
    detector,
    intensity,
    pupils,
)


def test_unobstructed_brightfield_has_unit_intensity_at_each_focus():
    shape = (81, 120)
    pitch = OBJECT_FIELD_M / shape[1]
    fx = np.fft.fftfreq(shape[1], pitch)[None, :]
    fy = np.fft.fftfreq(shape[0], pitch)[:, None]
    transfer = tuple(pupils(fx, fy, 540e-9))
    assert len(transfer) == sum(CONDENSER_RINGS)
    assert sum(weight for _, _, weight in transfer) == pytest.approx(1)
    spectrum = fft2(np.ones(shape, dtype=np.complex64))
    for offset in (-20e-6, 0, 20e-6):
        field = intensity(spectrum, transfer, offset)
        assert np.max(np.abs(field - 1)) < 2e-6


def test_detector_integrates_and_centres_output_pixels():
    internal_width, internal_height = 150, 91
    output_width, output_height = 63, 39
    pitch_x = OBJECT_FIELD_M / internal_width
    pitch_y = OBJECT_FIELD_M * output_height / (output_width * internal_height)
    fx = np.fft.fftfreq(internal_width, pitch_x)[None, :]
    fy = np.fft.fftfreq(internal_height, pitch_y)[:, None]
    period = 3
    centres = (np.arange(internal_width) + .5) / internal_width
    grating = np.tile(np.cos(2*np.pi*period*centres), (internal_height, 1))
    measured = detector(grating, fx, fy, pitch_x, pitch_y, output_height, output_width)
    output_centres = (np.arange(output_width) + .5) / output_width
    expected = np.sinc(period/output_width) * np.cos(2*np.pi*period*output_centres)
    np.testing.assert_allclose(measured, np.broadcast_to(expected, measured.shape), atol=1e-10)
