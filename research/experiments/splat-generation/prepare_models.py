"""Prepare Stackroom's pinned splat runtime and models ahead of the first job."""

from pathlib import Path
import runpy
import sys


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[3]
    package = root / "bokehforge/src/bokehforge/review/splat_models"
    sys.path.insert(0, str(package))
    runpy.run_path(str(package / "setup.py"), run_name="__main__")
