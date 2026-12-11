"""Find the generated photograph's camera and align its reliable details to the reconstruction."""

import cv2
import numpy as np
import torch
from scipy import ndimage


def normalized_patch(rgb, mask):
    yy, xx = np.where(mask)
    if len(xx) < 16:
        return None
    x1, x2 = np.quantile(xx, [0.005, 0.995])
    y1, y2 = np.quantile(yy, [0.005, 0.995])
    span = max(x2 - x1, y2 - y1, 1.0)
    factor = 78 / span
    warp = np.array(
        [[factor, 0, 48 - (x1 + x2) * 0.5 * factor], [0, factor, 48 - (y1 + y2) * 0.5 * factor]], np.float32
    )
    return cv2.warpAffine(rgb, warp, (96, 96)), cv2.warpAffine(mask.astype("f"), warp, (96, 96)) > 0.5, warp


@torch.no_grad()
def match_photo(render, raw_sh, image, size):
    im = cv2.resize(image, (size, size), interpolation=cv2.INTER_AREA) / 255.0
    m = np.linalg.norm(im - 120 / 255, axis=-1) > 0.035
    m = ndimage.binary_fill_holes(ndimage.binary_closing(m, iterations=2))
    tgt = normalized_patch(im, m)
    if tgt is None:
        return None
    target, target_mask, tgt_warp = tgt
    f = 48 / np.tan(np.pi / 12)
    k = np.array([[f, 0, 48], [0, f, 48], [0, 0, 1]], dtype="f")

    def poses(angles):
        yaw, el = np.deg2rad(angles).T
        back = np.stack([np.cos(el) * np.cos(yaw), np.cos(el) * np.sin(yaw), np.sin(el)], 1)
        right = np.stack([-np.sin(yaw), np.cos(yaw), np.zeros_like(yaw)], 1)
        cam = np.tile(np.eye(4), (len(angles), 1, 1))
        cam[:, :3, :3] = np.stack([right, -np.cross(back, right), -back], -1)
        cam[:, :3, 3] = back
        return torch.as_tensor(np.linalg.inv(cam), dtype=torch.float32, device="cuda")

    best = None

    def score(angles):
        nonlocal best
        for start in range(0, len(angles), 8):
            chunk = angles[start : start + 8]
            vm = poses(chunk)
            K = torch.tensor(k, device="cuda").expand(len(vm), -1, -1).contiguous()
            rgb, alpha = render(raw_sh, vm, K, 96)
            for pose, pixels, a, ang in zip(vm, rgb.cpu().numpy(), alpha.cpu().numpy(), chunk):
                model = normalized_patch(pixels, a[:, :, 0] > 0.44)
                if model is None:
                    continue
                color, mask, warp = model
                both = mask & target_mask
                if both.sum() < 50:
                    continue
                iou = both.sum() / (mask | target_mask).sum()
                error = np.abs(color[both] - target[both]).mean()
                objective = iou - 1.5 * error
                if best is None or objective > best[0]:
                    best = (objective, ang, pose, warp, iou)

    score([(a, e) for a in np.arange(0, 360, 20) for e in (-48, -22, 0, 22, 48, 70)])
    if best is None:
        return None
    az, el = best[1]
    score([(az + da, el + de) for da in (-10, 0, 10) for de in (-10, 0, 10)])
    _, _, vm, warp, iou = best
    A = cv2.invertAffineTransform(tgt_warp) @ np.vstack([warp, [0, 0, 1]])
    aligned_k = torch.tensor(np.vstack([A @ k, [0, 0, 1]]), dtype=torch.float32, device="cuda")
    rgb, alpha = render(raw_sh, vm[None], aligned_k[None], size)
    rgb = rgb[0].cpu().numpy()
    a = alpha[0, :, :, 0].cpu().numpy()
    comp = rgb + (1 - a[:, :, None]) * 120 / 255

    def gray(x):
        return cv2.cvtColor(np.rint(np.clip(x, 0, 1) * 255).astype("uint8"), cv2.COLOR_RGB2GRAY)

    alg = cv2.DISOpticalFlow_create(cv2.DISOPTICAL_FLOW_PRESET_MEDIUM)
    alg.setFinestScale(1)
    forward = alg.calc(gray(comp), gray(im), None)
    inv = alg.calc(gray(im), gray(comp), None)
    y, x = np.mgrid[:size, :size].astype("f")
    uv = np.stack([x, y], -1) + forward

    def sample(img):
        return cv2.remap(img, uv, None, cv2.INTER_LINEAR, borderMode=cv2.BORDER_REPLICATE)

    warped = sample(im.astype("f"))
    cycle = np.linalg.norm(forward + sample(inv), axis=-1)
    distance = np.linalg.norm(forward, axis=-1)
    weight = (
        np.exp(-(cycle**2) / 9 - distance**2 / (size * 0.065) ** 2)
        * (a > 0.7)
        * (sample(m.astype("f")) > 0.8)
    )
    weight *= np.exp(-(np.abs(cv2.GaussianBlur(comp - warped, (0, 0), 3)).mean(2) ** 2) / 0.036)
    if iou < 0.42 or weight.sum() < 900:
        return None
    return (
        vm,
        aligned_k,
        torch.tensor(warped, device="cuda"),
        torch.tensor(weight[:, :, None], dtype=torch.float32, device="cuda"),
    )
