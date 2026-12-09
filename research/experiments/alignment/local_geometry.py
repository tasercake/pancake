"""Evaluate bounded radial and local corrections on rendered two-depth scenes."""

import argparse
import json
from pathlib import Path

import cv2
import numpy as np

from measure import read_pancake


WIDTH, HEIGHT = 512, 384
CENTER = np.array([(WIDTH - 1) / 2, (HEIGHT - 1) / 2])
SPAN = max(CENTER)
GRID = (7, 5)
CASES = ((223, 0.014, 0.0), (337, -0.011, 0.0),
         (349, 0.0, 2.8), (467, 0.0, 4.3),
         (683, 0.013, 3.5), (881, -0.012, 4.0))


def write_png(path, plane):
    """Publish a deterministic sixteen-bit experimental input."""
    image = np.repeat(np.rint(np.clip(plane, 0, 1) * 65535).astype(np.uint16)[..., None], 3, axis=2)
    if not cv2.imwrite(str(path), image):
        raise ValueError(f"Cannot write {path}.")


def radial(points, coefficient):
    """Apply a camera-centered first-order radial displacement."""
    offset = points - CENTER
    radius = np.sum((offset / SPAN) ** 2, axis=-1, keepdims=True)
    return CENTER + offset * (1 + coefficient * radius)


def radial_inverse(points, coefficient):
    """Invert the monotonic radial projection on the complete render grid."""
    target = points - CENTER
    radius = np.linalg.norm(target / SPAN, axis=-1, keepdims=True)
    estimate = radius.copy()
    for _ in range(6):
        estimate -= (estimate + coefficient * estimate ** 3 - radius) / (1 + 3 * coefficient * estimate ** 2)
    return CENTER + target * np.divide(estimate, radius, out=np.ones_like(radius), where=radius != 0)


def texture(generator):
    """Create deterministic layers with both broad and independently locatable detail."""
    raw = generator.normal(size=(HEIGHT, WIDTH))
    fine = cv2.GaussianBlur(raw, (0, 0), 1.4)
    broad = cv2.GaussianBlur(raw, (0, 0), 11)
    return np.clip(0.45 + fine * 0.5 + broad * 3.2, 0.11, 0.88)


def remap(image, points, interpolation):
    """Sample one raster at absolute x/y coordinates."""
    x, y = np.moveaxis(points.astype(np.float32), -1, 0)
    return cv2.remap(image, x, y, interpolation)


def fixture(seed, coefficient, parallax, folder):
    """Render a camera movement over two depths with wires and a wider foreground object."""
    generator = np.random.default_rng(seed)
    background = texture(generator)
    foreground = texture(generator) * 0.7 + 0.25
    mask = np.zeros((HEIGHT, WIDTH), np.uint8)
    for begin, end in (((61, 87), (421, 289)), ((72, 276), (459, 92)), ((111, 40), (309, 347))):
        cv2.line(mask, begin, end, 1, thickness=3)
    wire = mask.astype(bool)
    cv2.ellipse(mask, (345, 123), (51, 23), 22, 0, 360, 1, thickness=-1)
    y, x = np.mgrid[:HEIGHT, :WIDTH]
    coordinates = np.stack([x, y], axis=-1).astype(np.float64)
    shifts = np.array([[3.2, -2.1], [3.2 + parallax, -2.1 - 0.4 * parallax]])
    inverse = radial_inverse(coordinates, coefficient)
    moved_mask = remap(mask, inverse - shifts[1], cv2.INTER_NEAREST)
    anchor = np.where(mask, foreground, background)
    source = np.where(moved_mask, remap(foreground, inverse - shifts[1], cv2.INTER_CUBIC),
                      remap(background, inverse - shifts[0], cv2.INTER_CUBIC))
    true_points = radial(coordinates + shifts[mask], coefficient)
    visible = (remap(moved_mask, true_points, cv2.INTER_NEAREST) == mask)
    visible &= np.all((true_points > 2) & (true_points < [WIDTH - 3, HEIGHT - 3]), axis=-1)
    anchor_file, source_file = folder / "anchor.png", folder / "moving.png"
    write_png(anchor_file, anchor)
    write_png(source_file, source)
    return (anchor_file, source_file), coordinates, true_points, wire, mask, moved_mask, visible


def project(matrix, points):
    """Evaluate the reported global map on any x/y raster or landmark list."""
    homogeneous = points @ matrix[:, :2].T + matrix[:, 2]
    return homogeneous[..., :2] / homogeneous[..., 2:3]


def observations(files, matrix):
    """Obtain reciprocal matches and hold out whole tiles before fitting residuals."""
    anchor, moving = (cv2.imread(str(path), cv2.IMREAD_GRAYSCALE) for path in files)
    fixed, held = [], []
    for row in range(6):
        for column in range(8):
            left, top = column * 64, row * 64
            corners = cv2.goodFeaturesToTrack(anchor[top + 5:top + 59, left + 5:left + 59], 10, 0.04, 9)
            if corners is None:
                continue
            fixed.extend(corners.reshape(-1, 2) + [left + 5, top + 5])
            held.extend([(row + 2 * column) % 3 == 0] * len(corners))
    fixed = np.asarray(fixed, np.float32)
    baseline = project(matrix, fixed).astype(np.float32)
    predicted, forward, error = cv2.calcOpticalFlowPyrLK(
        anchor, moving, fixed[:, None], baseline[:, None].copy(),
        winSize=(15, 15), maxLevel=2, flags=cv2.OPTFLOW_USE_INITIAL_FLOW)
    again, backward, _ = cv2.calcOpticalFlowPyrLK(moving, anchor, predicted, None,
                                                 winSize=(15, 15), maxLevel=2)
    observed = predicted.reshape(-1, 2)
    valid = ((forward.ravel() == 1) & (backward.ravel() == 1) & (error.ravel() < 16)
             & (np.linalg.norm(again.reshape(-1, 2) - fixed, axis=1) < 0.35)
             & (np.linalg.norm(observed - baseline, axis=1) <= 8))
    return fixed[valid], observed[valid], np.asarray(held)[valid]


def basis(points):
    """Form a common-scale radial term and bounded global residual adjustment."""
    xy = (points - CENTER) / SPAN
    radius = np.sum(xy ** 2, axis=-1)
    terms = np.zeros((*points.shape, 4), np.float64)
    terms[..., 0] = xy
    terms[..., 1] = xy * radius[..., None]
    terms[..., 0, 2] = 1
    terms[..., 1, 3] = 1
    return terms


def fit_radial(points, targets):
    """Robustly fit the radial component with calibrated motion bounds."""
    design = basis(points).reshape(-1, 4)
    weights = np.ones(len(points))
    fit = np.zeros(4)
    for _ in range(6):
        repeated = np.repeat(weights, 2)
        fit, _, rank, _ = np.linalg.lstsq(design * repeated[:, None], targets.ravel() * repeated, rcond=None)
        if rank != 4:
            return np.zeros(4)
        errors = np.linalg.norm(basis(points) @ fit - targets, axis=1)
        weights = 1 / np.maximum(1., errors / 0.65)
    return np.clip(fit, [-3, -6, -2, -2], [3, 6, 2, 2])


def stencil(points):
    """Bilinear regularization grid indices and coefficients."""
    uv = np.clip(points / [WIDTH - 1, HEIGHT - 1] * [GRID[0] - 1, GRID[1] - 1],
                 0, [GRID[0] - 1.000001, GRID[1] - 1.000001])
    origins = np.floor(uv).astype(int)
    dx, dy = np.moveaxis(uv - origins, -1, 0)
    x, y = np.moveaxis(origins, -1, 0)
    start = y * GRID[0] + x
    return (np.stack([start, start + 1, start + GRID[0], start + GRID[0] + 1], axis=-1),
            np.stack([(1 - dx) * (1 - dy), dx * (1 - dy), (1 - dx) * dy, dx * dy], axis=-1))


def fit_local(points, targets):
    """Regularize neighboring displacements and shrink corrections where support is sparse."""
    size = GRID[0] * GRID[1]
    indices, weights = stencil(points)
    design = np.zeros((len(points), size))
    design[np.arange(len(points))[:, None], indices] = weights
    smooth = []
    for index in range(size):
        row, column = divmod(index, GRID[0])
        adjacent = ([index + 1] if column + 1 < GRID[0] else [])
        adjacent += [index + GRID[0]] if row + 1 < GRID[1] else []
        for other in adjacent:
            edge = np.zeros(size)
            edge[index], edge[other] = 2, -2
            smooth.append(edge)
    prior = np.vstack([smooth, np.eye(size)])
    coefficients, *_ = np.linalg.lstsq(np.vstack([design, prior]),
                                       np.vstack([targets, np.zeros((len(prior), 2))]), rcond=None)
    coefficients *= np.minimum(1, np.sum(design, axis=0)[:, None] / 3)
    return np.clip(coefficients, -5, 5)


def field(points, coefficients):
    """Evaluate the same local field on verification landmarks and the output grid."""
    indices, weights = stencil(points)
    return np.sum(coefficients[indices] * weights[..., None], axis=-2)


def score(map_, truth, wire, fixed, moving, visible):
    """Account for absolute error, thin structures, and source visibility."""
    residual = np.linalg.norm(map_ - truth, axis=-1)
    dy, dx = np.gradient(map_, axis=(0, 1))
    determinant = dx[..., 0] * dy[..., 1] - dx[..., 1] * dy[..., 0]
    contributor = remap(moving, map_, cv2.INTER_NEAREST)
    outside = np.any((map_ < 0) | (map_ > [WIDTH - 1, HEIGHT - 1]), axis=-1)
    return {"p95_px": float(np.quantile(residual[visible], 0.95)),
            "thin_p95_px": float(np.quantile(residual[visible & wire], 0.95)),
            "wrong_contributor_percent": float(100 * np.mean(((contributor != fixed) | outside)[visible])),
            "minimum_jacobian": float(np.min(determinant))}


def main():
    """Run the analytic scene cohort and retain both accepted and rejected candidates."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pancake", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    cv2.setNumThreads(2)
    args.output.mkdir(parents=True)
    rows = []
    for seed, coefficient, parallax in CASES:
        folder = args.output / str(seed)
        folder.mkdir()
        files, grid, expected, wire, mask, moved, visible = fixture(seed, coefficient, parallax, folder)
        global_map, status = read_pancake(args.pancake, files, folder, "auto")[1]
        points, actual, held = observations(files, global_map)
        if min(np.count_nonzero(held), np.count_nonzero(~held)) < 15:
            rows.append({"seed": seed, "error": "Insufficient independent observations", "status": status})
            continue
        projected = project(global_map, points)
        residual = actual - projected
        baseline = project(global_map, grid)
        radial_parameters = fit_radial(projected[~held], residual[~held])
        radial_residual = basis(projected) @ radial_parameters
        local_coefficients = fit_local(points[~held], (residual - radial_residual)[~held])
        radial_map = baseline + basis(baseline) @ radial_parameters
        maps = {"global": (baseline, np.zeros_like(residual)),
                "radial": (radial_map, radial_residual),
                "radial-local": (radial_map + field(grid, local_coefficients),
                                 radial_residual + field(points, local_coefficients))}
        baseline_p95 = np.quantile(np.linalg.norm(residual[held], axis=1), 0.95)
        results = {}
        for label, (map_, adjustments) in maps.items():
            result = score(map_, expected, wire, mask, moved, visible)
            held_error = float(np.quantile(np.linalg.norm((residual - adjustments)[held], axis=1), 0.95))
            result["measured_holdout_p95_px"] = held_error
            result["passes_observed_guard"] = bool(held_error <= 0.95 * baseline_p95
                                                   and result["minimum_jacobian"] > 0.5)
            results[label] = result
        rows.append({"seed": seed, "radial": coefficient, "parallax_px": parallax,
                     "global_status": status, "tracks": len(points), "modes": results})
        print(seed, {name: round(value["p95_px"], 3) for name, value in results.items()}, flush=True)
    (args.output / "metrics.json").write_text(json.dumps(rows, indent=2) + "\n")


if __name__ == "__main__":
    main()
