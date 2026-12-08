"""Run graphical stackers with a private X11 display on headless Linux."""

import os
import platform
from shutil import which


HEADLESS_HINT = "On Linux without DISPLAY, install Xvfb with xvfb-run and xauth."


def xvfb_runner():
    if platform.system() != "Linux" or os.environ.get("DISPLAY"):
        return None
    runner = which("xvfb-run")
    if not runner or not which("Xvfb") or not which("xauth"):
        raise ValueError(HEADLESS_HINT)
    return runner


def with_display(command, authority):
    if runner := xvfb_runner():
        # Keep the authority file in the temporary work directory for cleanup on cancellation.
        return [runner, "-a", "-f", str(authority), *command]
    return command
