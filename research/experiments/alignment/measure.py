"""Measure first-frame landmark error against independent synthetic geometry.

Runs the three pinned registration paths on the same ordered images and keeps
every case. This is a geometric experiment, separate from product usability
and from perception of the fused image.
"""

import argparse
from contextlib import redirect_stdout
import json
from pathlib import Path
import re
import statistics
import subprocess
import sys
import time

import cv2
import numpy as np


PINS = {
    "lapstack": "33aa58b9f3d8d4280873cfc8d44288c106d926c3",
    "openfocus": "8c4cb21085185b41608e32622c2ae3bfd9d344dd",
}
DEVELOPMENT = ((3, "translation"), (11, "perspective"))
HOLDOUT = ((199, "rigid"), (211, "breathing"), (223, "affine"), (239, "perspective"),
           (241, "exposure"), (257, "occlusion"), (271, "missing-detail"), (283, "focus"))
ROLLOUT_HOLDOUT = tuple(zip(
    (601, 607, 613, 617, 619, 631, 641, 643, 647, 653, 659, 661,
     673, 677, 683, 691, 701, 709, 719, 727, 733, 739, 743, 751),
    tuple(kind for _, kind in HOLDOUT) * 3,
    strict=True,
))
BOKEHFORGE = (277, 280, 292)
WARNED = {"uncertain", "fallback", "missing"}
POSE = re.compile(
    r"frame\s+(\d+):\s+dx=\s*([-+\d.]+)px dy=\s*([-+\d.]+)px "
    r"scale=([-+\d.]+) rot=([-+\d.]+) deg"
    r"(?: aspect=([-+\d.]+) shear=([-+\d.]+))?"
    r"(?: persp=([-+\d.]+)/([-+\d.]+))?"
)


def pose(width, height, *, scale=1, angle=0, shift=(0, 0), shear=0, aspect=1, perspective=(0, 0)):
    """Map a camera-centered affine or projective change onto the image raster."""
    center = np.array([[1., 0., width / 2], [0., 1., height / 2], [0., 0., 1.]])
    cos, sin = np.cos(angle), np.sin(angle)
    linear = scale * np.array([[cos, -sin], [sin, cos]]) @ np.array([[1., shear], [0., aspect]])
    map_ = np.eye(3)
    map_[:2, :2] = linear
    map_[:2, 2] = shift
    map_[2, :2] = np.asarray(perspective) / (width, height)
    return center @ map_ @ np.linalg.inv(center)


def fixture(seed, kind, folder, dataset):
    """Generate one bracket and its separate, exact camera mappings."""
    width, height = 384, 288
    rng = np.random.default_rng(seed)
    row, col = np.mgrid[:height, :width]
    base = np.full((height, width), 0.46)
    for x, y, rx, ry, amplitude in rng.uniform(
        [0, 0, 3, 3, -0.13], [width, height, 25, 26, 0.13], size=(160, 5)
    ):
        base += amplitude * np.exp(-0.5 * (((col - x) / rx) ** 2 + ((row - y) / ry) ** 2))
    base += 0.04 * np.cos(0.17 * col + 0.11 * row + np.cos(col * 0.023))
    base = np.clip(base, 0.04, 0.96)
    maps = [np.eye(3)]
    originals = []
    path = folder / "inputs"
    path.mkdir(parents=True)
    for index in range(3):
        shift = (3.25 * index, -2.2 * index)
        if index:
            maps.append(pose(
                width, height,
                shift=shift,
                scale=1.0 + (0.012 * index if kind == "breathing" else 0.0),
                angle=0.018 * index if kind in ("rigid", "perspective") else 0.0,
                shear=0.014 * index if kind == "affine" else 0.0,
                aspect=1.0 - 0.019 * index if kind == "affine" else 1.0,
                perspective=(0.038 * index, -0.018 * index) if kind == "perspective" else (0, 0),
            ))
        if kind == "bokehforge-d31":
            import OpenEXR

            original = dataset / "raw" / "D31" / str(seed) / f"bokeh_02_{3 * index:02}.exr"
            with OpenEXR.File(str(original)) as source:
                native = source.channels()["RGBA"].pixels[..., :3][..., ::-1].astype(np.float32)
            scene = np.maximum(cv2.resize(native, (width, height), interpolation=cv2.INTER_AREA), 0)
            scene = np.where(scene <= 0.0031308, 12.92 * scene, 1.055 * scene ** (1 / 2.4) - 0.055)
        elif kind == "focus":
            scene = cv2.GaussianBlur(base, (0, 0), 0.75 + 1.35 * index)
        else:
            scene = base
        image = cv2.warpPerspective(scene, maps[index], (width, height), flags=cv2.INTER_CUBIC)
        if kind == "exposure":
            image = np.minimum(image * (1.0 + index * 0.45), 1.0)
        if kind == "occlusion" and index:
            image[104:178, 119:264] = 0.75
        if kind == "missing-detail" and index == 1:
            image.fill(0.45)
        rgb = np.uint16(np.round(np.clip(image, 0, 1) * 65535))
        if rgb.ndim == 2:
            rgb = np.repeat(rgb[..., None], 3, axis=2)
        filename = path / f"frame-{index}.png"
        if not cv2.imwrite(str(filename), rgb):
            raise RuntimeError(f"Cannot write {filename}.")
        originals.append(filename)
    points = np.array([[x, y, 1.] for y in range(36, height - 35, 30) for x in range(40, width - 39, 32)])
    return originals, maps, points, (width, height)


def read_pancake(cli, files, folder, model, *, reference="1"):
    """Read the checked source maps from the same entry point as the CLI report."""
    args = [cli, "--check-frames", "--keep-order", "--cpu", "--alignment-mode", model,
            "--alignment-ref", reference, "--max-precision", "--input", *map(str, files)]
    complete = subprocess.run(args, check=True, text=True, capture_output=True)
    (folder / f"pancake-{model}.json").write_text(complete.stdout)
    report = json.loads(complete.stdout)
    maps = [(np.asarray(frame.get("projective_transform") or [*frame["transform"], [0., 0., 1.]]),
             frame["status"]) for frame in report["frames"]]
    crop = check_crop(report, [matrix for matrix, _ in maps])
    (folder / f"pancake-{model}-crop.json").write_text(json.dumps(crop, indent=2) + "\n")
    first = np.linalg.inv(maps[0][0])
    return [(matrix @ first, status) for matrix, status in maps]


def check_crop(report, maps):
    """Enumerate every canvas pixel and independently find the largest shared rectangle."""
    width, height = report["canvas"]
    rows, cols = np.mgrid[:height, :width]
    grid = np.array([cols.ravel(), rows.ravel(), np.ones(width * height)])
    valid = np.ones((height, width), dtype=bool)
    for matrix, frame in zip(maps, report["frames"], strict=True):
        rays = matrix @ grid
        x, y = (rays[:2] / rays[2]).reshape(2, height, width)
        source_width, source_height = frame["size"]
        valid &= ((x >= 0) & (x <= source_width - 1)
                  & (y >= 0) & (y <= source_height - 1) & (rays[2].reshape(height, width) > 0))
    # Each row of the intersected affine and projective footprints is an interval.
    nonempty = valid.any(axis=1)
    start = np.where(nonempty, np.argmax(valid, axis=1), width)
    end = np.where(nonempty, width - np.argmax(valid[:, ::-1], axis=1), 0)
    largest = 0
    for row in range(height):
        usable = np.maximum(0, np.minimum.accumulate(end[row:]) - np.maximum.accumulate(start[row:]))
        largest = max(largest, int(np.max(usable * np.arange(1, height - row + 1))))
    left, top, crop_width, crop_height = report["crop"]
    crop_area = crop_width * crop_height
    present = int(np.sum(valid[top:top + crop_height, left:left + crop_width]))
    return {"maximum_supported_area": largest,
            "retained_area_ratio": present / largest if largest else None,
            "unsupported_crop_pixels": crop_area - present}


def read_lapstack(cli, files, folder, dimensions, model):
    """Convert the pinned CLI's reported forward poses into reference-to-source maps."""
    args = [cli, "--align-model", model, "--no-metadata", "--no-brightness",
            "-o", str(folder / f"lapstack-{model}.png"), *map(str, files)]
    result = subprocess.run(args, check=True, text=True, capture_output=True)
    evidence = result.stdout + result.stderr
    (folder / f"lapstack-{model}.log").write_text(evidence)
    maps = {0: (np.eye(3), "reference")}
    for entry in POSE.finditer(evidence):
        index, x, y, scale, angle, aspect, shear, px, py = entry.groups()
        forward = pose(*dimensions, shift=(float(x), float(y)), scale=float(scale),
                       angle=np.radians(float(angle)), shear=float(shear or 0),
                       aspect=float(aspect or 1), perspective=(float(px or 0), float(py or 0)))
        maps[int(index)] = np.linalg.inv(forward), "estimated"
    return [maps.get(i, (np.eye(3), "missing")) for i in range(len(files))]


def read_openfocus(files, folder, model):
    """Read the actual forward maps and OpenFocus's own frame findings."""
    from core.registration import ImageRegistration, alignment_report
    images = [cv2.imread(str(path), cv2.IMREAD_UNCHANGED) for path in files]
    registration = ImageRegistration(method=model, use_gpu=False, defer_warps=True)
    report = []
    token = alignment_report.set(report)
    try:
        with (folder / f"openfocus-{model}.log").open("w") as log, redirect_stdout(log):
            registration.process(images, thread_count=2)
    finally:
        alignment_report.reset(token)
        (folder / f"openfocus-{model}.json").write_text(json.dumps(report, indent=2) + "\n")
    by_source = {entry["frame_index"]: entry for entry in report if "transform" in entry}
    anchor = np.asarray(by_source[0]["transform"])
    return [(np.linalg.solve(np.asarray(by_source[i]["transform"]), anchor), by_source[i]["status"])
            for i in range(len(files))]


def evaluate(estimated, expected, points):
    """Measure error before any output alignment or crop can hide registration drift."""
    def positions(matrix):
        homogeneous = (matrix @ points.T).T
        return homogeneous[:, :2] / homogeneous[:, 2:]

    results = []
    for (actual, status), target in zip(estimated, expected, strict=True):
        errors = np.linalg.norm(positions(actual) - positions(target), axis=1)
        results.append({"median_px": float(np.median(errors)),
                        "p95_px": float(np.quantile(errors, 0.95)), "status": status})
    return results


def summarize(rows):
    """Report paired scene-level differences with percentile bootstrap intervals."""
    rng = np.random.default_rng(128)
    report = {}
    for split in ("holdout", "bokehforge"):
        cohort = [row["methods"] for row in rows if row["split"] == split]
        if not cohort:
            continue
        report[split] = {}
        for name in cohort[0]:
            def scene_score(run):
                return max(frame["p95_px"] for frame in run["frames"][1:])

            complete = [runs for runs in cohort if "frames" in runs[name]]
            scores = [scene_score(runs[name]) for runs in complete]
            gross = sum(frame["p95_px"] > 2 and frame["status"] not in WARNED
                        for runs in complete for frame in runs[name]["frames"][1:])
            entry = {"scenes": len(cohort), "completed": len(complete),
                     "median_scene_p95_px": statistics.median(scores) if scores else None,
                     "unflagged_over_2_px": gross}
            paired = [scene_score(runs["pancake-auto"]) - scene_score(runs[name])
                      for runs in complete if "frames" in runs["pancake-auto"]]
            if name != "pancake-auto" and paired:
                bootstrap = np.median(rng.choice(paired, (10_000, len(paired)), replace=True), axis=1)
                entry["median_paired_delta_px"] = statistics.median(paired)
                entry["paired_delta_95_percent_interval_px"] = np.quantile(bootstrap, [0.025, 0.975]).tolist()
            report[split][name] = entry
    return report


def main():
    """Run frozen presets and report every requested case and processing failure."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pancake", type=Path, required=True)
    parser.add_argument("--lapstack", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--openfocus", type=Path, required=True)
    parser.add_argument("--bokehforge-data", type=Path, help="Include the pinned local D31 focus sweeps.")
    parser.add_argument("--suite", choices=("published", "rollout"), default="published")
    parser.add_argument("--pancake-reference", choices=("1", "auto"), default="1")
    args = parser.parse_args()
    for name, root in (("openfocus", args.openfocus), ("lapstack", args.lapstack.resolve().parents[2])):
        revision = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
        if revision != PINS[name]:
            raise SystemExit(f"{name} source revision {revision} differs from the experiment pin.")
    sys.path.insert(0, str(args.openfocus.resolve()))
    cv2.setNumThreads(2)
    args.output.mkdir(parents=True, exist_ok=True)
    rows = []
    candidates = {"lapstack": ("similarity", "affine", "projective"),
                  "openfocus": ("homography", "ecc", "openfocus")}
    defaults = {"lapstack": "similarity", "openfocus": "homography"}
    selected = dict(defaults)
    holdout = HOLDOUT if args.suite == "published" else ROLLOUT_HOLDOUT
    folds = [("development", DEVELOPMENT), ("holdout", holdout)]
    if args.bokehforge_data is not None:
        folds.append(("bokehforge", tuple((seed, "bokehforge-d31") for seed in BOKEHFORGE)))
    for split, cases in folds:
        for seed, kind in cases:
            folder = args.output / f"{split}-{seed}-{kind}"
            originals, maps, points, size = fixture(seed, kind, folder, args.bokehforge_data)
            record = {"split": split, "seed": seed, "scene": kind, "methods": {}}
            variants = candidates if split == "development" else {
                name: tuple(dict.fromkeys((defaults[name], selected[name]))) for name in defaults
            }
            runners = {"pancake-auto": lambda: read_pancake(
                args.pancake, originals, folder, "auto", reference=args.pancake_reference)}
            for model in variants["lapstack"]:
                runners[f"lapstack-{model}"] = lambda model=model: read_lapstack(
                    args.lapstack, originals, folder, size, model)
            for model in variants["openfocus"]:
                runners[f"openfocus-{model}"] = lambda model=model: read_openfocus(originals, folder, model)
            for name, run in runners.items():
                start = time.monotonic()
                try:
                    result = {"frames": evaluate(run(), maps, points)}
                except Exception as error:
                    result = {"error": str(error)}
                result["elapsed_s"] = time.monotonic() - start
                record["methods"][name] = result
            rows.append(record)
            print(f"{split} {seed} {kind}", flush=True)
            (args.output / "metrics.json").write_text(json.dumps(rows, indent=2) + "\n")
        if split == "development":
            def rank(method, model):
                metrics = [row["methods"][f"{method}-{model}"] for row in rows]
                failures = sum("frames" not in result for result in metrics)
                errors = [frame["p95_px"] for result in metrics for frame in result.get("frames", [])[1:]]
                return failures, statistics.median(errors) if errors else float("inf")

            selected = {name: min(presets, key=lambda model: rank(name, model))
                        for name, presets in candidates.items()}
            (args.output / "presets.json").write_text(json.dumps(selected, indent=2) + "\n")
    (args.output / "summary.json").write_text(json.dumps(summarize(rows), indent=2) + "\n")


if __name__ == "__main__":
    main()
