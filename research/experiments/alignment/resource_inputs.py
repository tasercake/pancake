"""Generate deterministic high-resolution brackets for native stack qualification."""

import argparse
from pathlib import Path

import numpy as np
import tifffile


def original(path, shape, index):
    """Sample one shifted scene and a fully defocused control."""
    width, height = shape
    rgb = np.empty((height, width, 3), dtype=np.uint16)
    if index == 0:
        rgb.fill(32_000)
    else:
        dx, dy = (0, 0) if index == 1 else ((index - 1) * 0.625, (index - 1) * -0.33)
        x = np.arange(width, dtype=np.float32)[None, :] - dx
        for row in range(0, height, 160):
            y = np.arange(row, min(row + 160, height), dtype=np.float32)[:, None] - dy
            waves = (0.12 * np.sin(0.086 * x + 0.53 * np.cos(0.047 * y))
                     + 0.14 * np.cos(0.053 * y + 0.49 * np.sin(0.037 * x))
                     + 0.11 * np.sin(0.009 * (x + y) + 0.021 * x))
            feature = 0.05 * np.exp(-(((x - width * 0.22) / 70) ** 2 + ((y - height * 0.31) / 110) ** 2))
            signal = waves + feature
            packed = np.stack((0.52 + signal, 0.48 + signal, 0.41 + signal), axis=2)
            rgb[row:row + len(y)] = np.uint16(np.round(np.clip(packed, 0, 1) * 65535))
    tifffile.imwrite(path, rgb, photometric="rgb")


def main():
    """Write the bounded set of distinct originals, then link their ordered occurrences."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True)
    prototypes = args.output / "prototypes"
    prototypes.mkdir()
    sources = args.output / "inputs"
    sources.mkdir()
    for index in range(8):
        original(prototypes / f"{index}.tif", (6000, 4000), index)
    for index in range(40):
        # The defocused original exercises the same warning in each backend.
        sample = 0 if index == 19 else 1 + index % 7
        (sources / f"frame-{index:02}.tif").hardlink_to(prototypes / f"{sample}.tif")


if __name__ == "__main__":
    main()
