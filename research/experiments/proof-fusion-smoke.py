"""Compare fixed Parfait and Lapstack presets on four synthetic focus challenges.

Requires NumPy, SciPy, and tifffile. Run from the repository root and put the
output under artifacts. No captured datasets or model weights are needed.
"""

import argparse
import json
from pathlib import Path
import subprocess

import numpy as np
from scipy.ndimage import binary_dilation, binary_erosion, gaussian_filter
import tifffile


SEEDS = (6621, 13007, 19217, 25163)


def raster(seed):
    """Make sharp foreground and background planes with known feature masks."""
    rng = np.random.default_rng(seed)
    y, x = np.indices((256, 384))
    background_value = 0.055 + 0.025 * x / 384 + 0.016 * y / 256
    texture = 0.012 * np.sin(x / 2) * np.cos(y / 3) * (x > 185)
    background = (background_value + texture)[..., None] * np.array([0.89, 0.98, 1.10])
    angle = rng.uniform(-0.18, 0.18)
    face = ((x - 246 + angle * y) / 60) ** 2 + ((y - 128) / 62) ** 2 < 1
    highlights = np.zeros_like(background_value)
    for column, row in ((236, 96), (252, 110), (270, 144)):
        highlights += 0.8 * np.exp(-((x - column) ** 2 + (y - row) ** 2) / 4.2)
    face_rgb = np.clip(
        (0.19 + 0.025 * np.sin(y / 3) + highlights)[..., None] * np.array([1.16, 0.80, 0.65]),
        0,
        1,
    )
    strands = np.zeros_like(background_value)
    for ordinal in range(5):
        center = 66 + ordinal * 6 + (y - 118) * (angle + ordinal * 0.055)
        center += 11 * np.sin(y / (28 + ordinal * 2) + ordinal)
        strands = np.maximum(
            strands, np.clip(1.15 - np.abs(x - center), 0, 1) * (y > 38) * (y < 220)
        )
    alpha = np.maximum(face, strands)
    foreground = face[..., None] * face_rgb + (~face)[..., None] * strands[..., None] * 0.017
    regions = {
        "edge": binary_dilation(face, iterations=3) & ~binary_erosion(face, iterations=3),
        "hair": binary_dilation(strands > 0.25, iterations=2),
        "specular": binary_dilation(highlights > 0.15, iterations=2) & face,
        "smooth": (x > 107) & (x < 174) & (y > 36) & (y < 220),
    }
    return foreground, alpha, background, regions


def soften(image, spread):
    """Blur a plane's spatial axes and keep its channels independent."""
    sigma = (spread, spread, 0) if image.ndim == 3 else spread
    return gaussian_filter(image, sigma=sigma, mode="reflect")


def srgb(linear):
    """Encode optical mixtures in the same 16-bit RGB space for every stacker."""
    values = np.clip(linear, 0, 1)
    return np.where(values < 0.0031308, values * 12.92, 1.055 * values ** (1 / 2.4) - 0.055)


def write_image(path, linear):
    """Persist a full-resolution RGB16 test image."""
    tifffile.imwrite(path, np.rint(srgb(linear) * 65535).astype(np.uint16), photometric="rgb")


def evaluate(seed, folder, pancake, lapstack):
    """Render the three focus planes and score each fixed-preset delivery."""
    folder.mkdir()
    foreground, alpha, background, regions = raster(seed)
    reference = foreground + background * (1 - alpha[..., None])
    write_image(folder / "reference.tif", reference)
    frames = []
    for index, (near, far) in enumerate(((0, 4.8), (2.6, 2.6), (4.8, 0))):
        image = soften(foreground, near) + soften(background, far) * (1 - soften(alpha, near)[..., None])
        path = folder / f"frame-{index}.tif"
        write_image(path, image)
        frames.append(path)
    parfait = folder / "parfait.tif"
    pyramid = folder / "lapstack.tif"
    subprocess.run(
        [pancake, "--cpu", "--keep-order", "--input", *frames, "--output", parfait, "--bit-depth", "16"],
        check=True, stdout=subprocess.DEVNULL,
    )
    subprocess.run(
        [lapstack, "--no-align", "--no-brightness", "--wav", "-o", pyramid, *frames],
        check=True, stdout=subprocess.DEVNULL,
    )
    reference_codes = srgb(reference) * 255
    result = {}
    for candidate in (parfait, pyramid, folder / "lapstack_wav.tif"):
        image = tifffile.imread(candidate)
        if image.dtype != np.uint16 or image.shape != reference_codes.shape:
            raise ValueError(f"Unexpected image from {candidate}")
        error = np.abs(image.astype(np.float32) / 257 - reference_codes)
        result[candidate.stem] = {region: round(float(error[mask].mean()), 3) for region, mask in regions.items()}
    return result


def main():
    """Keep generated images and machine-readable error measurements together."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pancake", type=Path, required=True)
    parser.add_argument("--lapstack", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True)
    result = {
        seed: evaluate(seed, args.output / str(seed), args.pancake.resolve(), args.lapstack.resolve())
        for seed in SEEDS
    }
    report = json.dumps(result, indent=2)
    (args.output / "mean-absolute-error-in-8bit-srgb-codes.json").write_text(report + "\n")
    print(report)


if __name__ == "__main__":
    main()
