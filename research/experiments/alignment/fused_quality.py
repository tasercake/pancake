"""Compare alignment effects on fused images against independent all-focus renders."""

import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import subprocess
import sys
from zipfile import ZipFile

import cv2
import numpy as np
import tifffile

from measure import PINS, pose, read_lapstack, read_openfocus, read_pancake


WIDTH = 512
BORDER = 24
SCENES = 12
APERTURE = "1.40"


def selected_views(archive):
    """Pick independent Infinigen seeds using a frozen name-only order."""
    by_seed = {}
    for item in archive.namelist():
        path = PurePosixPath(item)
        if path.name != "image_all_in_focus.png":
            continue
        seed = path.parent.name.partition("_")[0]
        by_seed.setdefault(seed, []).append(path.parent)
    chosen = sorted(by_seed, key=lambda seed: hashlib.sha256(f"alignment-2026:{seed}".encode()).digest())
    return [min(by_seed[seed]) for seed in chosen[:SCENES]]


def decode(archive, name, shape=None):
    """Read one unchanged source member at the declared evaluation width."""
    image = cv2.imdecode(np.frombuffer(archive.read(str(name)), np.uint8), cv2.IMREAD_COLOR)
    if image is None:
        raise ValueError(f"Cannot decode {name}.")
    height, width = image.shape[:2]
    size = shape or (WIDTH, round(WIDTH * height / width))
    return cv2.resize(image, size, interpolation=cv2.INTER_AREA)


def png(path, image):
    """Write input images without changing the encoded color transfer."""
    if not cv2.imwrite(str(path), image):
        raise ValueError(f"Cannot write {path}.")


def read_fixture(archive, view, directory, index):
    """Keep every focal sample and independently record the imposed camera pose."""
    reference = decode(archive, view / "image_all_in_focus.png")
    shape = reference.shape[1], reference.shape[0]
    pattern = f"{view}/image_ap_{APERTURE}_fd_"
    members = sorted((name for name in archive.namelist()
                      if name.startswith(pattern) and name.endswith(".png")),
                     key=lambda name: float(PurePosixPath(name).stem.rpartition("_")[2]))
    if len(members) != 9:
        raise ValueError(f"Expected the complete nine-frame focus sweep in {view}.")
    maps, files, pixels = [], [], []
    for offset, member in enumerate(members):
        drift = np.sin(offset * 0.68)
        induced = pose(*shape, shift=(drift * 7, drift * -4),
                       scale=1 + offset * (0.0018 if index % 3 == 1 else 0.0),
                       angle=drift * (0.025 if index % 3 == 0 else 0.0),
                       perspective=(0.022 * drift, -0.015 * drift) if index % 3 == 2 else (0, 0))
        source = cv2.warpPerspective(decode(archive, member, shape), induced, shape, flags=cv2.INTER_CUBIC)
        path = directory / f"source-{offset:02}.png"
        png(path, source)
        files.append(path)
        maps.append(induced)
        pixels.append(source)
    return shape, reference, files, pixels, maps


def render(pancake, directory, sources, maps, camera, shape):
    """Use one resampler and one fusion method for every alignment recipe."""
    directory.mkdir()
    available = np.ones((shape[1], shape[0]), bool)
    inputs = []
    for index, (image, transform, truth) in enumerate(zip(sources, maps, camera, strict=True)):
        real = cv2.warpPerspective(np.ones(image.shape[:2], np.uint8), truth, shape,
                                   flags=cv2.INTER_NEAREST)
        support = cv2.warpPerspective(real, transform, shape,
                                      flags=cv2.INTER_NEAREST | cv2.WARP_INVERSE_MAP)
        registered = cv2.warpPerspective(image, transform, shape,
                                         flags=cv2.INTER_CUBIC | cv2.WARP_INVERSE_MAP)
        available &= support.astype(bool)
        path = directory / f"registered-{index:02}.png"
        png(path, registered)
        inputs.append(path)
    output = directory / "stack.tif"
    command = [pancake, "--cpu", "--method", "parfait", "--alignment-mode", "off",
               "--bit-depth", "16", "--keep-order", "--output", output, "--input", *inputs]
    with (directory / "fusion.log").open("w") as log:
        subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, check=True)
    return tifffile.imread(output)[..., ::-1], available


def linear(image):
    """Decode the sRGB output to a common linear color scale."""
    encoded = image.astype(np.float32) / np.iinfo(image.dtype).max
    return np.where(encoded <= 0.04045, encoded / 12.92, ((encoded + 0.055) / 1.055) ** 2.4)


def compare(output, reference, support):
    """Measure tone and the polarity and position of edges on a fixed pixel grid."""
    central = np.s_[BORDER:-BORDER, BORDER:-BORDER]
    samples, truth = linear(output)[central], linear(reference)[central]
    edge_error = [np.mean(np.abs(np.diff(samples, axis=axis) - np.diff(truth, axis=axis)))
                  for axis in (0, 1)]
    return {"gradient_mae": float(np.mean(edge_error)),
            "rgb_mae": float(np.mean(np.abs(samples - truth))),
            "shared_coverage": float(np.mean(support[central]))}


def wins(first, second):
    """Count quantitative wins only with a measurable edge gain and retained support."""
    return (first["gradient_mae"] < second["gradient_mae"]
            and first["gradient_mae"] <= 0.95 * second["gradient_mae"]
            and first["rgb_mae"] <= second["rgb_mae"] + 0.01
            and first["shared_coverage"] >= 0.99)


def main():
    """Render and evaluate every selected scene, keeping failures and controls."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pancake", type=Path, required=True)
    parser.add_argument("--lapstack", type=Path, required=True)
    parser.add_argument("--openfocus", type=Path, required=True)
    parser.add_argument("--data-root", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    for name, checkout in (("lapstack", args.lapstack.resolve().parents[2]), ("openfocus", args.openfocus)):
        revision = subprocess.check_output(["git", "-C", checkout, "rev-parse", "HEAD"], text=True).strip()
        if revision != PINS[name]:
            raise SystemExit(f"Wrong {name} revision: {revision}")
    sys.path.insert(0, str(args.openfocus.resolve()))
    cv2.setNumThreads(2)
    args.output.mkdir(parents=True)
    rows = []
    with ZipFile(args.data_root / "raw" / "D29" / "InfinigenDefocus.zip") as archive:
        for index, view in enumerate(selected_views(archive)):
            directory = args.output / view.name
            directory.mkdir()
            row = {"view": str(view), "methods": {}}
            try:
                shape, reference, files, sources, truth = read_fixture(archive, view, directory, index)
                png(directory / "reference.png", reference)
                methods = {
                    "known-camera": lambda: truth,
                    "unaligned": lambda: [np.eye(3)] * len(truth),
                    "pancake-auto": lambda: [matrix for matrix, _ in read_pancake(
                        args.pancake, files, directory, "auto", reference="auto")],
                    "lapstack-projective": lambda: [matrix for matrix, _ in read_lapstack(
                        args.lapstack, files, directory, shape, "projective")],
                    "openfocus-homography": lambda: [matrix for matrix, _ in read_openfocus(
                        files, directory, "homography")],
                }
                for method, geometry in methods.items():
                    try:
                        image, support = render(args.pancake, directory / method, sources, geometry(), truth, shape)
                        row["methods"][method] = compare(image, reference, support)
                    except Exception as error:
                        row["methods"][method] = {"error": str(error)}
            except Exception as error:
                row["error"] = str(error)
            rows.append(row)
            (args.output / "metrics.json").write_text(json.dumps(rows, indent=2) + "\n")
            print(view.name, row.get("error", "recorded"), flush=True)
    paired = {}
    for competitor in ("lapstack-projective", "openfocus-homography"):
        counts = dict(wins=0, losses=0, ties=0, unavailable=0)
        for row in rows:
            settings = row["methods"]
            first, second = (settings.get(method, {}) for method in ("pancake-auto", competitor))
            if not ("gradient_mae" in first and "gradient_mae" in second):
                counts["unavailable"] += 1
            elif wins(first, second):
                counts["wins"] += 1
            elif wins(second, first):
                counts["losses"] += 1
            else:
                counts["ties"] += 1
        paired[competitor] = counts
    (args.output / "paired.json").write_text(json.dumps(paired, indent=2) + "\n")


if __name__ == "__main__":
    main()
