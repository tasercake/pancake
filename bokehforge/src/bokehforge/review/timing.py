"""Record elapsed wall-clock time for a Stackroom evaluation phase."""

from contextlib import contextmanager
from time import monotonic


@contextmanager
def measure_seconds(timings, phase):
    """Include elapsed work even when the phase fails or is cancelled."""
    started = monotonic()
    try:
        yield
    finally:
        timings[phase] = timings.get(phase, 0.0) + (monotonic() - started)
