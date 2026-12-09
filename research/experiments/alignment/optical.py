"""Compare global registration on fixed-zoom, calibrated InFlux camera captures."""

import argparse
import hashlib
import json
from itertools import groupby
from pathlib import Path
import subprocess
import sys

import cv2
import numpy as np

from measure import PINS, read_lapstack, read_openfocus, read_pancake


REVISION = "b39c3a09134814e26644f0b2b0692d053d4ca9f4"
URL = f"https://huggingface.co/datasets/princeton-vl/InFlux-Real/resolve/{REVISION}/influx"
CALIBRATION = "gt_validation_dict_v1.json"
CALIBRATION_SHA256 = "eeb6d37fef332759e14003951d98717784c012bf7df9107b0a9c7e96adb172fa"
# Six distinct clips with a continuous focus variation at a fixed marked focal length.
# The lens ranges used here are exclusive to one of the two author-calibrated lenses.
CLIPS = (
    ("lab_cars_shot1", "Canon", 55, "e70a9fdf4f4512341d33635f3fff5b83d9a162cd40df2e54712f0d3cbf64e0b7"),
    ("equad_1_shot12", "Canon", 50, "1e5238745e84d04ddc350783b9ba72e457e37727ab39ac3f82dbe70d4a1b87db"),
    ("palmer_2_shot9", "Canon", 35, "ace0169404c3ca4b6b3d631e93ac2137e25d2c5607d09dfee40a727f153ff995"),
    ("church_shot11", "Fujinon", 127, "5b28d94f11fc5e5cb819dd2aef11de39846159c531dc140b41c7a1159815233f"),
    ("lab_puppet_shot1", "Fujinon", 151, "73c66233dbe02b7086fbe6500493d2ab3635b71f8aae19db218c9998368611c8"),
    ("hoboken_shot5", "Fujinon", 250, "f9aae83c8dadea28613fd9da58fe2c0bcb82e2a1f232bbda24016ea82a32b9e1"),
)
WIDTH = 768
MIN_TRACKS = 24
MIN_CELLS = 6


def fetch(root, relative, expected):
    """Verify an immutable source and leave the source media intact."""
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".partial")
    source = path
    if not path.exists():
        subprocess.run(["curl", "--fail", "--location", "--silent", "--show-error",
                        "--connect-timeout", "20", "--max-time", "900",
                        f"{URL}/{relative}?download=true", "-o", str(temporary)], check=True)
        source = temporary
    with source.open("rb") as handle:
        checksum = hashlib.file_digest(handle, "sha256").hexdigest()
    if checksum != expected:
        raise ValueError(f"InFlux source failed SHA-256 verification: {source}")
    if source == temporary:
        temporary.rename(path)
    return path


def frame_numbers(annotations, nominal):
    """Use the longest contiguous calibrated run at the fixed zoom setting."""
    valid = [int(index) for index, row in annotations.items()
             if row["lens_metadata"]["focal_length_mm"] == nominal
             and np.isfinite(list(row["intrinsics_gt"].values())).all()]
    groups = [tuple(number for _, number in segment)
              for _, segment in groupby(enumerate(sorted(valid)), key=lambda pair: pair[1] - pair[0])]
    run = max(groups, key=len)
    if len(run) < 30:
        raise ValueError("The fixed-zoom calibrated run lacks focal coverage.")
    return np.linspace(run[0], run[-1], 4, dtype=int).tolist()


def acquire(video, annotations, nominal, directory):
    """Decode exact annotated frames and a short temporal ladder for landmark tracking."""
    selected = frame_numbers(annotations, nominal)
    image_paths = []
    time_lattice = sorted(set(selected) | set(range(selected[0], selected[-1] + 1, 4)))
    media = cv2.VideoCapture(str(video))
    media.set(cv2.CAP_PROP_POS_FRAMES, time_lattice[0])
    captures = []
    native = None
    try:
        index = time_lattice[0]
        for wanted in time_lattice:
            while index < wanted:
                if not media.grab():
                    raise ValueError(f"Could not advance {video.name} to frame {wanted}.")
                index += 1
            read, image = media.read()
            index += 1
            if not read:
                raise ValueError(f"Could not decode {video.name} frame {wanted}.")
            height, width = image.shape[:2]
            native = (width, height)
            reduced = cv2.resize(image, (WIDTH, round(height * WIDTH / width)),
                                 interpolation=cv2.INTER_AREA)
            gray = cv2.cvtColor(reduced, cv2.COLOR_BGR2GRAY)
            captures.append((wanted, gray))
            if wanted in selected:
                path = directory / f"frame-{wanted:05}.png"
                if not cv2.imwrite(str(path), reduced.astype(np.uint16) * 257):
                    raise ValueError(f"Could not write {path}.")
                image_paths.append(path)
    finally:
        media.release()
    return selected, captures, image_paths, native


def optical_parameters(annotation, source, target):
    """Convert published Brown–Conrady intrinsics to the evaluation raster."""
    values = annotation["intrinsics_gt"]
    sx, sy = np.asarray(target) / source
    matrix = np.array([[values["fx"] * sx, 0, (values["cx"] + 0.5) * sx - 0.5],
                       [0, values["fy"] * sy, (values["cy"] + 0.5) * sy - 0.5],
                       [0, 0, 1.]])
    return matrix, np.array([values[key] for key in ("k1", "k2", "p1", "p2")])


def predict(points, first, second):
    """Transfer rays between optical states without a camera pose estimate."""
    reference, optics = first
    source, source_optics = second
    rays = cv2.undistortPoints(points.astype(np.float64).reshape(-1, 1, 2), reference, optics)
    nominal = np.column_stack([rays.reshape(-1, 2), np.ones(len(points))])
    projected, _ = cv2.projectPoints(nominal, np.zeros(3), np.zeros(3), source, source_optics)
    return projected.reshape(-1, 2).astype(np.float32)


def independent_tracks(captures, required, annotations, native):
    """Track disjoint tiles through the source video with reciprocal error checks."""
    origin, reference = captures[0]
    height, width = reference.shape
    bounds = (width, height)
    camera = {index: optical_parameters(annotations[str(index)], native, bounds)
              for index, _ in captures}
    points, cells = [], []
    for row in range(4):
        for column in range(6):
            left, top = 8 + column * (width - 16) // 6, 8 + row * (height - 16) // 4
            right = 8 + (column + 1) * (width - 16) // 6
            bottom = 8 + (row + 1) * (height - 16) // 4
            found = cv2.goodFeaturesToTrack(reference[top:bottom, left:right], 12, 0.025, 10)
            if found is not None:
                points.extend(found.reshape(-1, 2) + [left, top])
                cells.extend([6 * row + column] * len(found))
    fixed = np.asarray(points, dtype=np.float32)
    cells = np.asarray(cells)
    moving = fixed.copy()
    live = np.arange(len(fixed))
    previous, observed = origin, reference
    comparisons = {}
    for index, gray in captures[1:]:
        if len(live) < MIN_TRACKS:
            break
        proposal = predict(moving, camera[previous], camera[index]).reshape(-1, 1, 2)
        candidates, forward, error = cv2.calcOpticalFlowPyrLK(
            observed, gray, moving.reshape(-1, 1, 2), proposal,
            winSize=(25, 25), maxLevel=3, flags=cv2.OPTFLOW_USE_INITIAL_FLOW)
        if candidates is None:
            break
        reverse, backward, _ = cv2.calcOpticalFlowPyrLK(
            gray, observed, candidates, None, winSize=(25, 25), maxLevel=3)
        if reverse is None:
            break
        closing = np.linalg.norm(reverse.reshape(-1, 2) - moving, axis=1)
        kept = (forward.ravel() == 1) & (backward.ravel() == 1) & (error.ravel() <= 12) & (closing <= 0.45)
        live = live[kept]
        moving = candidates.reshape(-1, 2)[kept]
        previous, observed = index, gray
        if index in required:
            expected = predict(fixed[live], camera[origin], camera[index])
            comparisons[index] = (fixed[live].copy(), moving.copy(), cells[live].copy(),
                                  np.linalg.norm(expected - moving, axis=1))
    return comparisons, bounds


def score_maps(maps, tracks, selected):
    """Measure the applied map on the independently tracked visible landmarks."""
    rows = []
    for (matrix, status), index in zip(maps[1:], selected[1:], strict=True):
        evidence = tracks.get(index)
        if evidence is None:
            rows.append({"frame": index, "status": status, "tracks": 0})
            continue
        fixed, moving, cells, optics_only = evidence
        positions = (matrix @ np.column_stack([fixed, np.ones(len(fixed))]).T).T
        residual = np.linalg.norm(positions[:, :2] / positions[:, 2:] - moving, axis=1)
        eligible = len(fixed) >= MIN_TRACKS and len(set(cells)) >= MIN_CELLS
        rows.append({"frame": index, "status": status, "tracks": len(fixed), "cells": len(set(cells)),
                     "p95_px": float(np.quantile(residual, 0.95)) if eligible else None,
                     "median_px": float(np.median(residual)) if eligible else None,
                     "optics_only_p95_px": float(np.quantile(optics_only, 0.95)) if eligible else None})
    return rows


def main():
    """Retain every frozen clip and tool outcome including missing evidence."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pancake", type=Path, required=True)
    parser.add_argument("--lapstack", type=Path, required=True)
    parser.add_argument("--openfocus", type=Path, required=True)
    parser.add_argument("--data-root", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    for name, directory in (("openfocus", args.openfocus), ("lapstack", args.lapstack.resolve().parents[2])):
        actual = subprocess.check_output(["git", "-C", directory, "rev-parse", "HEAD"], text=True).strip()
        if actual != PINS[name]:
            raise SystemExit(f"{name} checkout has revision {actual}, expected {PINS[name]}.")
    sys.path.insert(0, str(args.openfocus.resolve()))
    cv2.setNumThreads(2)
    root = args.data_root / "raw" / "InFlux-Real" / REVISION / "influx"
    truth = json.loads(fetch(root, CALIBRATION, CALIBRATION_SHA256).read_bytes())
    args.output.mkdir(parents=True)
    report = []
    for name, lens, nominal, checksum in CLIPS:
        directory = args.output / name
        directory.mkdir()
        row = {"clip": name, "lens": lens, "marked_focal_length_mm": nominal, "methods": {}}
        try:
            media = fetch(root, f"videos/{name}.mp4", checksum)
            selected, exposures, files, native = acquire(media, truth[name], nominal, directory)
            row["source_frames"] = selected
            row["source_size"] = native
            tracks, size = independent_tracks(exposures, selected, truth[name], native)
            row["size"] = size
            np.savez_compressed(directory / "landmarks.npz", **{
                f"{index}-{label}": value for index, evidence in tracks.items()
                for label, value in zip(("fixed", "observed", "cells", "optics_error"), evidence, strict=True)
            })
            for method, run in {
                "pancake-auto": lambda: read_pancake(args.pancake, files, directory, "auto"),
                "lapstack-similarity": lambda: read_lapstack(args.lapstack, files, directory, size, "similarity"),
                "lapstack-projective": lambda: read_lapstack(args.lapstack, files, directory, size, "projective"),
                "openfocus-homography": lambda: read_openfocus(files, directory, "homography"),
            }.items():
                try:
                    row["methods"][method] = score_maps(run(), tracks, selected)
                except Exception as error:
                    row["methods"][method] = {"error": str(error)}
        except Exception as error:
            row["error"] = str(error)
        report.append(row)
        (args.output / "metrics.json").write_text(json.dumps(report, indent=2) + "\n")
        print(name, lens, row.get("error", "recorded"), flush=True)


if __name__ == "__main__":
    main()
