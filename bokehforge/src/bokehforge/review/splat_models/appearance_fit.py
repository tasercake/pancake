"""Fit degree-two directional color against the six newly generated masked views."""

from math import pi, sqrt
from time import monotonic

import torch
from torch.nn import functional as F

SH_DC = .28209479177387814
SH_LINEAR = .4886025119029199
DC_LIMIT_RGB = .08
ANGULAR_LIMIT_RGB = .035
NATIVE_SH_FRACTION = .25
ANGULAR_ELIGIBILITY_FLOOR = 1.05e-5
EDGE_MARGIN_PX = 3
MIN_ALPHA = .82
MIN_INTERIOR_PIXELS = 256
ROBUST_SCALE_RGB = .07
DEFAULT_STEPS = 12
MAX_STEPS = 24


def sh_delta(native, parameters, *, fit_dc):
    """Bound DC per channel and non-DC energy per Gaussian."""
    dc_limit = DC_LIMIT_RGB if fit_dc else 0.
    dc = parameters[:, :1].tanh() * (dc_limit / SH_DC)
    angular = parameters[:, 1:].tanh()
    proposal_norm = torch.linalg.vector_norm(angular, dim=(1, 2), keepdim=True)
    native_norm = torch.linalg.vector_norm(native[:, 1:], dim=(1, 2), keepdim=True)
    allowed = (NATIVE_SH_FRACTION * native_norm).clamp_max(ANGULAR_LIMIT_RGB / SH_LINEAR)
    # Preserve eligibility for the shared PLY calibration's non-DC energy filter.
    allowed = torch.minimum(allowed, (native_norm - ANGULAR_ELIGIBILITY_FLOOR).clamp_min(0.))
    angular = angular * (allowed / proposal_norm.clamp_min(1.))
    return torch.cat((dc, angular), dim=1)


def interior_weights(masks, alpha):
    """Only use pixels safely inside both the generated and rendered silhouettes."""
    valid = masks & (alpha >= MIN_ALPHA)
    window = 2 * EDGE_MARGIN_PX + 1
    interior = F.avg_pool2d(valid[:, None].float(), window, stride=1, padding=EDGE_MARGIN_PX)[:, 0] == 1.
    return interior * alpha


def cauchy_loss_per_view(rgb, target, weights):
    penalty = torch.log1p(((rgb - target) / ROBUST_SCALE_RGB).square()).mean(dim=-1)
    weighted = (penalty * weights).sum(dim=(-2, -1))
    return ROBUST_SCALE_RGB**2 * weighted / weights.sum(dim=(-2, -1)).clamp_min(1.)


def measure_loss(render, coefficients, ids, target, weights):
    losses = []
    for pair in ids.split(2):
        rgb, _ = render(coefficients, pair)
        losses.append(cauchy_loss_per_view(rgb, target[pair], weights[pair]))
    return float(torch.cat(losses).mean())


@torch.enable_grad()
def fit_coefficients(native, target, masks, render, steps, *, fit_dc=False):
    """Optimize a bounded SH residual with the supplied differentiable renderer."""
    with torch.no_grad():
        view_ids = torch.arange(len(target), device=native.device)
        interior, initial_losses = [], []
        for pair in view_ids.split(2):
            rgb, alpha = render(native, pair)
            weight = interior_weights(masks[pair], alpha[..., 0])
            interior.append(weight)
            initial_losses.append(cauchy_loss_per_view(rgb, target[pair], weight))
        weights = torch.cat(interior)
        pixels = (weights > 0).sum(dim=(-2, -1))
        available = view_ids[pixels >= MIN_INTERIOR_PIXELS]
        diagnostics = {"interior_pixels_per_view": pixels.tolist(), "used_views": (available + 1).tolist(),
                       "fit_dc": fit_dc}
        if len(available) < 3:
            return native, {**diagnostics, "steps": 0, "status": "fewer than three supported interiors"}
        start = float(torch.cat(initial_losses)[available].mean())

    parameters = torch.zeros_like(native, requires_grad=True)
    optimizer = torch.optim.Adam([parameters], lr=.14)
    # Split the azimuth-ordered views into approximately opposite pairs.
    group_count = (len(available) + 1) // 2
    for step in range(steps):
        pair = available[step % group_count::group_count]
        delta = sh_delta(native, parameters, fit_dc=fit_dc)
        rgb, _ = render(native + delta, pair)
        loss = cauchy_loss_per_view(rgb, target[pair], weights[pair]).mean()
        # Stronger pressure on angular coefficients preserves the native view response.
        dc_bias = (delta[:, :1] * (SH_DC / DC_LIMIT_RGB)).square().mean()
        angular_bias = (delta[:, 1:] * (SH_LINEAR / ANGULAR_LIMIT_RGB)).square().sum(dim=(1, 2)).mean()
        loss = loss + .0006 * dc_bias + .0015 * angular_bias
        optimizer.zero_grad(set_to_none=True)
        loss.backward()
        optimizer.step()

    with torch.no_grad():
        delta = sh_delta(native, parameters, fit_dc=fit_dc)
        updated = native + delta
        if not torch.isfinite(updated).all():
            return native, {**diagnostics, "steps": steps, "status": "nonfinite update discarded"}
        end = measure_loss(render, updated, available, target, weights)
        if not end < start:
            return native, {**diagnostics, "steps": steps, "status": "kept native",
                            "objective_before": start}
        dc_bound = float(delta[:, :1].abs().max() * SH_DC)
        # The addition theorem bounds the norm of the eight non-DC basis values.
        angular_basis_norm = sqrt((native.shape[1] - 1) / (4 * pi))
        sh_bound = float(torch.linalg.vector_norm(delta[:, 1:], dim=(1, 2)).max() * angular_basis_norm)
        diagnostics.update(steps=steps, status="fitted", objective_before=start, objective_after=end,
                           max_dc_delta_rgb=dc_bound, max_angular_delta_rgb_bound=sh_bound)
    return updated, diagnostics


def refine_sh(gaussians, images, masks, camera_to_world, intrinsics, *, steps=DEFAULT_STEPS, fit_dc=False):
    """Return updated coefficients in the native frame, preserving every other field."""
    if gaussians.max_sh_degree != 1 or len(gaussians.shape) != 1:
        raise ValueError("Appearance fitting requires one unbatched native SH1 scene")
    if not 1 <= steps <= MAX_STEPS:
        raise ValueError(f"Appearance fitting accepts one to {MAX_STEPS} steps")
    from gsplat.rendering import rasterization
    from runtime import load_cached_extension

    start = monotonic()
    load_cached_extension()
    device = torch.device("cuda")
    # ZipSplat supplies degrees zero and one. Fit the five new quadratic terms from zero.
    source = F.pad(gaussians.sh_coeffs.detach(), (0, 0, 0, 5))

    def frozen(value):
        return torch.as_tensor(value, device=device, dtype=torch.float32).detach().contiguous()

    means, quats = frozen(gaussians.means), frozen(gaussians.quats)
    scales, opacities = frozen(gaussians.scales), frozen(gaussians.opacities)
    cameras, k = frozen(camera_to_world), frozen(intrinsics)
    view_matrices = torch.linalg.inv(cameras).contiguous()
    camera_range = float(torch.linalg.vector_norm(cameras[:, :3, 3] - means.mean(dim=0), dim=1).median())
    target = frozen(images).permute(0, 2, 3, 1).contiguous()
    silhouettes = torch.as_tensor(masks, dtype=torch.bool, device=device)
    height, width = target.shape[1:3]

    def render(colors, ids):
        rgb, alpha, _ = rasterization(
            means=means, quats=quats, scales=scales, opacities=opacities, colors=colors,
            viewmats=view_matrices[ids], Ks=k[ids], width=width, height=height,
            near_plane=max(.001 * camera_range, 1e-7), far_plane=max(8. * camera_range, .01),
            sh_degree=2, packed=True,
        )
        return rgb, alpha

    result, diagnostics = fit_coefficients(frozen(source), target, silhouettes, render, steps, fit_dc=fit_dc)
    finished = result.to(device=source.device, dtype=source.dtype)
    return finished, {**diagnostics, "seconds": round(monotonic() - start, 3)}
