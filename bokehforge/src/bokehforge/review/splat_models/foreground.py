"""Find centered, spatially supported splats in a generated capture."""

from collections.abc import Mapping

import numpy as np
from scipy import ndimage
from scipy.special import expit


_NEIGHBORS = ndimage.generate_binary_structure(3, 3)
_MATTE_SIZE = 192
_MATTE_VIEWS = ((0, .45), (1.26, .44), (2.51, .60), (3.77, .48), (5.03, .60))


def _mass(opacity, scales, pitch):
    # A large, low-alpha Gaussian can explain a backdrop without resolving
    # any local shape. Saturate its contribution to foreground support.
    ordered = np.sort(scales, axis=1)
    footprint = (ordered[:, 1] + ordered[:, 2]) * .5
    return opacity * np.exp(-np.maximum(0, footprint - np.log(1.8 * pitch)))


def _stage(points, weight, lateral, up, pitch):
    """Cull a plane only when it is broad and lies under central structure."""
    distance = np.linalg.norm(points[:, lateral], axis=1)
    extent = np.quantile(distance, .90)
    outer = np.flatnonzero((distance > .68 * extent) & (weight > .015))
    inner = np.flatnonzero((distance < .55 * extent) & (weight > .02))
    if len(outer) < 256 or len(inner) < 128:
        return np.ones(len(points), dtype=bool)

    # Draw a bounded, reproducible sample from peripheral observations.
    rng = np.random.default_rng(81679)
    outer = rng.choice(outer, size=min(4096, len(outer)), replace=False)
    inner = rng.choice(inner, size=min(2048, len(inner)), replace=False)
    samples = points[outer]
    draws = samples[rng.integers(len(samples), size=(128, 3))]
    normals = np.cross(draws[:, 1] - draws[:, 0], draws[:, 2] - draws[:, 0])
    norm = np.linalg.norm(normals, axis=1)
    valid = (norm > 8 * pitch**2) & (np.abs(normals[:, up]) > .93 * norm)
    if not valid.any():
        return np.ones(len(points), dtype=bool)
    normals = normals[valid] / norm[valid, None]
    normals *= np.where(normals[:, up] < 0, -1, 1)[:, None]
    offsets = np.sum(draws[valid, 0] * normals, axis=1)
    tolerance = 1.2 * pitch
    deviations = samples @ normals.T - offsets
    inliers = np.abs(deviations) < tolerance
    support = np.sum(inliers * weight[outer, None], axis=0) / weight[outer].sum()
    interior = points[inner] @ normals.T - offsets
    above = np.sum((interior > 1.8 * tolerance) * weight[inner, None], axis=0) / weight[inner].sum()
    candidates = np.flatnonzero((support >= .33) & (above >= .62))
    if not len(candidates):
        return np.ones(len(points), dtype=bool)

    for index in candidates[np.argsort(-support[candidates], kind="stable")]:
        positions = samples[inliers[:, index]][:, lateral]
        spread = np.linalg.eigvalsh(np.cov(positions.T))
        if spread[0] >= (.15 * extent)**2:
            break
    else:
        return np.ones(len(points), dtype=bool)

    signed = points @ normals[index] - offsets[index]
    keep = signed > tolerance

    # Allow a shallow contact layer where an actual part continues upward.
    # Peripheral coplanar splats disappear even if the stage touches a foot.
    cells = np.floor(points[:, lateral] / pitch).astype(np.int32)
    cells -= cells.min(axis=0)
    shape = tuple(cells.max(axis=0) + 1)
    contact = np.zeros(shape, dtype=bool)
    above = (signed > tolerance) & (signed < 3.4 * tolerance) & (weight > .035)
    contact[tuple(cells[above].T)] = True
    return keep | ((signed > -.25 * tolerance) & contact[tuple(cells.T)])


def _project(points, optical_depth, rgb, radius, yaw, tilt):
    """Make a bounded, orthographic projection for segmentation."""
    size, layers = _MATTE_SIZE, 32
    back = np.array([np.sin(yaw) * np.cos(tilt), np.sin(tilt), np.cos(yaw) * np.cos(tilt)])
    right = np.array([np.cos(yaw), 0, -np.sin(yaw)])
    basis = np.stack((right, -np.cross(back, right), back)).astype(np.float32)
    q = points @ basis.T
    grid = (q / (2.08 * radius) + .5) * [size, size, layers]
    x, y, z = np.clip(grid.astype(np.int32), 0, [size - 1, size - 1, layers - 1]).T
    ids = (z * size + y) * size + x
    # Keep independent fog color and optical depth for each depth slice.
    shape = (layers, size, size)
    fields = (optical_depth, *(optical_depth * channel for channel in rgb.T))
    volume = np.stack([np.bincount(ids, weights=values, minlength=layers * size**2)
                       .astype(np.float32).reshape(shape) for values in fields], axis=-1)
    volume = ndimage.gaussian_filter(volume, (0, .66, .66, 0))
    density = volume[..., 0]
    transmission = np.exp(-np.cumsum(density[::-1], axis=0)[::-1])
    front = np.ones_like(transmission)
    front[:-1] = transmission[1:]
    visible = front * (-np.expm1(-density)) / np.maximum(density, 1e-8)
    image = np.sum(volume[..., 1:] * visible[..., None], axis=0) + .28 * transmission[0, ..., None]
    return np.clip(image * 255, 0, 255).astype(np.uint8), 1 - transmission[0], x, y


def _silhouette(image, opacity, distance):
    import cv2

    anchor = (distance < .21) & (opacity > .26)
    background = (distance > .89) | (opacity < .045)
    if anchor.sum() < 20 or background.sum() < 20:
        return None
    trimap = np.full(opacity.shape, cv2.GC_PR_BGD, dtype=np.uint8)
    trimap[(distance < .53) & (opacity > .30)] = cv2.GC_PR_FGD
    trimap[background] = cv2.GC_BGD
    trimap[anchor] = cv2.GC_FGD
    models = np.zeros((2, 65))
    cv2.setRNGSeed(81679)
    cv2.grabCut(image, trimap, None, models[0:1], models[1:2], 2, cv2.GC_INIT_WITH_MASK)
    foreground = (trimap == cv2.GC_FGD) | (trimap == cv2.GC_PR_FGD)
    labels, _ = ndimage.label(foreground)
    subject = np.unique(labels[anchor])
    matte = ndimage.binary_fill_holes(np.isin(labels, subject[subject != 0]))
    if matte.sum() < 70:
        return None
    return ndimage.binary_dilation(matte, iterations=3)


def _visual_hull(points, opacity, scales, rgb, radius, up):
    # Change the axis order only for mask construction, leaving the asset
    # coordinates unchanged. A small margin accommodates narrow silhouettes.
    lateral = [axis for axis in range(3) if axis != up]
    points = points[:, [lateral[0], up, lateral[1]]]
    sorted_scales = np.sort(scales, axis=1)
    log_area = sorted_scales[:, -2:].sum(axis=1) + 2 * np.log(_MATTE_SIZE / (2 * radius))
    optical_depth = np.clip(-np.log1p(-opacity.clip(max=.999999)) * 2 * np.pi
                            * np.exp(np.clip(log_area, -40, 20)), 0, 12)
    grid = (np.arange(_MATTE_SIZE) + .5) * (2 / _MATTE_SIZE) - 1
    distance = np.hypot(grid[:, None], grid)
    votes = np.zeros(len(points), dtype=np.uint8)
    views = 0
    for yaw, tilt in _MATTE_VIEWS:
        image, projected_opacity, x, y = _project(points, optical_depth, rgb, radius, yaw, tilt)
        matte = _silhouette(image, projected_opacity, distance)
        if matte is not None:
            votes += matte[y, x]
            views += 1
    retained = votes >= np.ceil(.75 * views)
    if views < 3 or np.count_nonzero(retained) < 128:
        return np.ones(len(points), dtype=bool)
    return retained


def _restore_filaments(visible, cells, weight, resolution):
    """Connect narrow continuations that fall below the projected matte resolution."""
    shape = (resolution,) * 3
    ids = np.ravel_multi_index(cells.T, shape)
    supported = np.bincount(ids, weights=np.maximum(weight - .02, 0),
                            minlength=resolution**3).astype(np.float32).reshape(shape)
    core = np.zeros(shape, dtype=bool)
    core.ravel()[ids[visible]] = True
    missing = np.where((supported > 0) & ~core)
    local_mass = ndimage.uniform_filter(supported, size=7)[missing]
    enough = local_mass > .0005
    if not np.any(enough):
        return visible
    missing = tuple(axis[enough] for axis in missing)
    local_mass = local_mass[enough]
    axis = np.linspace(-.5, .5, resolution, dtype=np.float32)
    coords = np.ix_(axis, axis, axis)
    first = [ndimage.uniform_filter(supported * coord, size=7)[missing] / local_mass
             for coord in coords]
    cov = np.empty((len(local_mass), 3, 3), dtype=np.float32)
    for i in range(3):
        for j in range(i, 3):
            moment = ndimage.uniform_filter(supported * coords[i] * coords[j], size=7)[missing] / local_mass
            cov[:, i, j] = cov[:, j, i] = moment - first[i] * first[j]
    values = np.linalg.eigvalsh(cov)
    narrow = (values[:, 1] < .20 * values[:, 2]) & (values[:, 2] > .5 / resolution**2)
    filaments = np.zeros(shape, dtype=bool)
    filaments[tuple(axis[narrow] for axis in missing)] = True
    bridges = ndimage.binary_dilation(filaments, structure=_NEIGHBORS, iterations=1)
    attached = ndimage.binary_propagation(core, structure=_NEIGHBORS, mask=core | bridges)
    return visible | (filaments & attached).ravel()[ids]


def _component(points, cells, weight, resolution, radius, pitch):
    shape = (resolution,) * 3
    ids = np.ravel_multi_index(cells.T, shape)
    grid = np.bincount(ids, weights=weight, minlength=resolution**3).astype(np.float32).reshape(shape)
    density = ndimage.gaussian_filter(grid, sigma=.82)
    occupied = grid > 0
    threshold = max(.006, float(np.quantile(density[occupied], .47)) * .76)
    strong = density >= threshold

    # Bridge one-cell gaps between adjacent high-confidence observations.
    closed = strong | ndimage.binary_closing(strong, structure=_NEIGHBORS)
    labels, _ = ndimage.label(closed, structure=_NEIGHBORS)
    groups = labels.ravel()[ids]
    if not np.any(groups):
        return np.ones(len(points), dtype=bool)

    squared = np.einsum("ij,ij->i", points, points)
    mass = np.bincount(groups, weights=weight)
    central = np.bincount(groups, weights=weight * np.exp(-squared / (2 * (.46 * radius)**2)),
                          minlength=len(mass))
    scores = (mass * central) ** .5
    scores[0] = 0
    winner = int(scores.argmax())
    foreground = labels == winner

    # Keep weak, contiguous details such as hairs and aerial roots. Limit
    # growth through tenuous bridges to unrelated surfaces.
    weak = density >= max(.0008, threshold * .085)
    weak |= occupied
    weak |= ndimage.binary_closing(weak, structure=_NEIGHBORS)
    nearby = ndimage.binary_dilation(foreground, structure=_NEIGHBORS, iterations=2)
    satellites = np.unique(labels[nearby])
    satellites = satellites[satellites != 0]
    foreground = np.isin(labels, satellites)
    steps = max(4, round(radius / (8 * pitch)))
    foreground = ndimage.binary_dilation(foreground, structure=_NEIGHBORS, mask=weak, iterations=steps)
    return foreground.ravel()[ids]


def select(points, logit_opacity, log_scales, dc_rgb, orbit_center, config: Mapping):
    """Return a boolean mask in input order, without modifying Gaussian fields.

    The optional foreground_radius is a generous search radius in source
    units. If omitted, use a robust extent from the capture. The up_axis
    defaults to one for the FlashWorld source coordinates. A foreground_matte
    setting enables an adaptive matte from five projections of this capture.
    No subject taxonomy, exemplar, or fixed foreground colors are needed.
    """
    points = np.asarray(points, dtype=np.float32)
    logits = np.asarray(logit_opacity, dtype=np.float32)
    scales = np.asarray(log_scales, dtype=np.float32)
    colors = np.asarray(dc_rgb)
    center = np.asarray(orbit_center, dtype=np.float32)
    count = len(points)
    if points.shape != (count, 3) or scales.shape != points.shape or colors.shape != points.shape:
        raise ValueError("The foreground selector expects N×3 centers, log scales, and DC color")
    if logits.shape != (count,) or center.shape != (3,) or not np.isfinite(center).all():
        raise ValueError("The foreground selector expects N opacities and a finite orbit center")

    resolution = int(config.get("foreground_resolution", 96))
    up = int(config.get("up_axis", 1))
    radius = config.get("foreground_radius")
    if not 48 <= resolution <= 144 or up not in (0, 1, 2):
        raise ValueError("Foreground resolution or up axis is out of range")

    alpha = expit(logits)
    valid = (np.isfinite(points).all(axis=1) & np.isfinite(scales).all(axis=1)
             & np.isfinite(colors).all(axis=1) & np.isfinite(logits) & (alpha >= .002))
    indices = np.flatnonzero(valid)
    if not len(indices):
        raise ValueError("The generated capture has no finite visible splats")
    relative = points[indices] - center
    distances = np.linalg.norm(relative, axis=1)
    radius = float(radius if radius is not None else 1.20 * np.quantile(distances, .97))
    if not np.isfinite(radius) or radius <= 0:
        raise ValueError("Foreground search radius must be positive and finite")
    gate = distances < radius
    indices, relative = indices[gate], relative[gate]
    if not len(indices):
        raise ValueError("No visible splats around the nominal subject position")

    pitch = 2 * radius / (resolution - 2)
    weight = _mass(alpha[indices], scales[indices], pitch)
    lateral = [axis for axis in range(3) if axis != up]
    keep = _stage(relative, weight, lateral, up, pitch)
    relative, weight, indices = relative[keep], weight[keep], indices[keep]
    cells = np.floor(relative / pitch + resolution / 2).astype(np.int32)
    use_matte = config.get("foreground_matte", False)
    if use_matte:
        keep = _visual_hull(relative, alpha[indices], scales[indices], colors[indices], radius, up)
    else:
        keep = np.ones(len(indices), dtype=bool)
    keep[keep] = _component(relative[keep], cells[keep], weight[keep], resolution, radius, pitch)
    if use_matte:
        keep = _restore_filaments(keep, cells, weight, resolution)
    result = np.zeros(count, dtype=bool)
    result[indices[keep]] = True
    return result
