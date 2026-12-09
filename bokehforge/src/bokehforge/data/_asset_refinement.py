"""Prepare registered scene ingredients before the Blender process starts."""

import json
from pathlib import Path, PurePosixPath
from shutil import copyfileobj
from stat import S_ISLNK
from zipfile import ZipFile

import imagecodecs
import numpy as np
from PIL import Image


REFINEMENT_REVISION = 1


def _srgb_to_linear(rgb):
    return np.where(rgb <= 0.04045, rgb / 12.92, ((rgb + 0.055) / 1.055) ** 2.4)


def _linear_to_srgb(rgb):
    return np.where(rgb <= 0.0031308, 12.92 * rgb, 1.055 * np.power(rgb, 1 / 2.4) - 0.055)


def _constrain_detail(native, upscaled, strength):
    """Keep the native linear-light area average of every output 2 by 2 block."""
    height, width, channels = native.shape
    base = _srgb_to_linear(native)
    inferred = _srgb_to_linear(np.clip(upscaled, 0, 1))
    blocks = inferred.reshape(height, 2, width, 2, channels)
    correction = base - blocks.mean(axis=(1, 3))
    # Smooth the correction across pixels before enforcing exact source averages.
    smooth = np.stack(
        [
            np.asarray(Image.fromarray(channel).resize((2 * width, 2 * height), Image.Resampling.BICUBIC))
            for channel in correction.transpose(2, 0, 1)
        ],
        axis=2,
    )
    blocks = (inferred + smooth).reshape(height, 2, width, 2, channels)
    detail = (blocks - blocks.mean(axis=(1, 3), keepdims=True)) * strength
    darkest = np.maximum(-detail.min(axis=(1, 3)), 1e-12)
    brightest = np.maximum(detail.max(axis=(1, 3)), 1e-12)
    # Scale detail instead of clipping individual channels and changing the average.
    headroom = np.minimum(1, np.minimum(base / darkest, (1 - base) / brightest))
    refined = base[:, None, :, None, :] + detail * headroom[:, None, :, None, :]
    return _linear_to_srgb(np.clip(refined.reshape(inferred.shape), 0, 1))


def _upscale_tiles(rgb, predict, *, tileable):
    # Multiples of the model window keep adjacent tiles on the same attention grid.
    tile, halo, window = 128, 24, 8
    height, width, channels = rgb.shape
    borders = ((halo, halo + (-height % window)), (halo, halo + (-width % window)), (0, 0))
    padded = np.pad(rgb, borders, mode="wrap" if tileable else "reflect")
    result = np.empty((2 * height, 2 * width, channels), dtype=np.float32)
    for top in range(0, height, tile):
        bottom = min(height, top + tile)
        for left in range(0, width, tile):
            right = min(width, left + tile)
            region = padded[top : bottom + (-bottom % window) + 2 * halo, left : right + (-right % window) + 2 * halo]
            output = predict(region)
            result[2 * top : 2 * bottom, 2 * left : 2 * right] = output[
                2 * halo : 2 * (halo + bottom - top), 2 * halo : 2 * (halo + right - left)
            ]
    return result


def _swin2sr(rgb, weights_path, config_path, *, tileable):
    import torch
    from safetensors.torch import load_file
    from transformers import Swin2SRConfig, Swin2SRForImageSuperResolution

    config = Swin2SRConfig.from_dict(json.loads(Path(config_path).read_text(encoding="utf-8")))
    if (config.upscale, config.num_channels, config.window_size) != (2, 3, 8):
        raise ValueError("Swin2SR refinement requires an RGB x2 checkpoint with 8-pixel windows")

    threads = torch.get_num_threads()
    torch.set_num_threads(min(threads, 4))
    try:
        model = Swin2SRForImageSuperResolution(config)
        model.load_state_dict(load_file(str(weights_path), device="cpu"), strict=True)
        model.eval()

        def predict(tile):
            inputs = torch.from_numpy(np.ascontiguousarray(tile.transpose(2, 0, 1)[None, ...]))
            return model(inputs).reconstruction[0].numpy().transpose(1, 2, 0)

        with torch.inference_mode():
            return _upscale_tiles(rgb, predict, tileable=tileable)
    finally:
        torch.set_num_threads(threads)


def _upscale_color(source, weights, config, destination, *, strength, tileable):
    image = _normalized_image(source)
    if image.ndim == 2:
        image = image[..., None]
    rgb, alpha = image[..., :3], None
    if image.shape[2] <= 2:
        rgb = np.broadcast_to(image[..., :1], (*image.shape[:2], 3))
    if image.shape[2] in (2, 4):
        alpha = Image.fromarray(image[..., -1])
    inferred = _swin2sr(rgb, weights, config, tileable=tileable)
    refined = _constrain_detail(rgb, inferred, strength)
    if alpha is not None:
        alpha = alpha.resize((refined.shape[1], refined.shape[0]), Image.Resampling.BILINEAR)
        refined = np.concatenate((refined, np.asarray(alpha, dtype=np.float32)[..., None]), axis=2)
    _write_png(destination, refined)


def _normalized_image(path):
    image = imagecodecs.imread(path)
    if np.issubdtype(image.dtype, np.unsignedinteger):
        return image.astype(np.float32) / np.iinfo(image.dtype).max
    return image.astype(np.float32)


def _metric_normal(height, tile_m, height_scale_m, *, tileable):
    """Encode tangent-space normals with +U to the right and +V upwards."""
    rows, columns = height.shape
    pitch_u, pitch_v = tile_m[0] / columns, tile_m[1] / rows
    if tileable:
        d_u = (np.roll(height, -1, 1) - np.roll(height, 1, 1)) / (2 * pitch_u)
        d_row = (np.roll(height, -1, 0) - np.roll(height, 1, 0)) / (2 * pitch_v)
    else:
        d_row, d_u = np.gradient(height, pitch_v, pitch_u)
    normal = np.stack((-height_scale_m * d_u, height_scale_m * d_row, np.ones_like(height)), axis=-1)
    normal /= np.linalg.norm(normal, axis=-1, keepdims=True)
    return normal * 0.5 + 0.5


def _write_png(path, array):
    encoded = np.rint(np.clip(array, 0, 1) * 65535).astype(np.uint16)
    path.write_bytes(imagecodecs.png_encode(encoded))


def _feather_vane(source, rows, destination):
    """Unwrap one calibrated scan along its vane; omit the chart background."""
    import cv2

    rgb = imagecodecs.jpeg_decode(Path(source).read_bytes())
    y, left, right = np.asarray(rows, dtype=np.float32).T
    scan_y = np.linspace(y[0], y[-1], 512, dtype=np.float32)
    u = np.linspace(0, 1, 128, dtype=np.float32)
    lo, hi = np.interp(scan_y, y, left), np.interp(scan_y, y, right)
    scan_x = (lo[:, None] + (hi-lo)[:, None]*u).astype(np.float32)
    sample_y = np.broadcast_to(scan_y[:, None], scan_x.shape).copy()
    vane = cv2.remap(rgb, scan_x, sample_y, cv2.INTER_LINEAR)
    path = destination / "feather-albedo.png"
    path.write_bytes(imagecodecs.png_encode(vane))
    return str(path)


def _archive_members(record, archive_path, members, destination):
    suffixes = {"asset": {".obj", ".stl", ".ply"}, "color": {".bmp", ".png", ".jpg"}}
    if "asset" not in members or set(members) - suffixes.keys():
        raise ValueError(f"Invalid archival file roles in {record['id']}")
    extracted = {}
    with ZipFile(archive_path) as archive:
        listing = archive.infolist()
        for role, member in sorted(members.items()):
            path, expected = member["path"], member["size"]
            relative = PurePosixPath(path)
            suffix = relative.suffix.lower()
            if (relative.is_absolute() or relative.as_posix() != path or ".." in relative.parts
                    or "\\" in path or ":" in path):
                raise ValueError(f"Unsafe archive member path {path!r}")
            if suffix not in suffixes[role] or type(expected) is not int or expected < 1:
                raise ValueError(f"Invalid archive member declaration for {path}")
            matches = [item for item in listing if item.filename == path]
            if len(matches) != 1:
                raise ValueError(f"Expected exactly one archive member named {path}")
            info, = matches
            if info.is_dir() or S_ISLNK(info.external_attr >> 16) or info.file_size != expected:
                raise ValueError(f"Archive member differs from its pin: {path}")
            target = destination / ("archived-" + role + suffix)
            with archive.open(info) as source, target.open("wb") as output:
                copyfileobj(source, output, length=1024 * 1024)
            extracted[role] = str(target)
    return extracted


def refine_asset(record, resolved, destination):
    """Apply only the asset's declared operations to already verified inputs."""
    preparation = record.get("preparation", {})
    archive_members = preparation.get("archive_members")
    color = preparation.get("color_upscale")
    normal = preparation.get("normal_from_height")
    tomography = preparation.get("wing_tomography")
    feather = preparation.get("feather_vane")
    photo_depth = preparation.get("photo_depth")
    if all(operation is None for operation in (archive_members, color, normal, tomography, feather, photo_depth)):
        return resolved
    destination = Path(destination).resolve()
    destination.mkdir(parents=True, exist_ok=True)
    result = dict(resolved)
    if archive_members is not None:
        result.update(_archive_members(record, resolved["asset"], archive_members, destination))
    if tomography is not None:
        from ._wing_texture import prepare_cuticle

        result.update(prepare_cuticle(resolved[tomography["volume_role"]], destination))
    if feather is not None:
        result["feather_albedo"] = _feather_vane(resolved["scan"], feather["rows"], destination)
    if photo_depth:
        from ._photo_depth import prepare_photo_depth

        result.update(prepare_photo_depth(resolved, destination, preparation.get("source_crop"),
                                          texture_edge=preparation.get("texture_edge")))
    if color is not None:
        strength = float(color.get("strength", 1))
        if color.get("method") != "swin2sr-x2" or not 0 <= strength <= 1:
            raise ValueError(f"Invalid albedo refinement in {record['id']}")
        path = destination / "swin2sr-color.png"
        _upscale_color(
            resolved["color"],
            resolved[color.get("weights_role", "model")],
            resolved[color.get("config_role", "model_config")],
            path,
            strength=strength,
            tileable=color.get("tileable", True),
        )
        result["color"] = str(path)
    if normal is not None:
        tile_m, height_scale_m = record["tile_m"], float(normal["height_scale_m"])
        if len(tile_m) != 2 or not np.isfinite((*tile_m, height_scale_m)).all() or min(*tile_m, height_scale_m) <= 0:
            raise ValueError(f"Invalid metric height scale in {record['id']}")
        path = destination / "metric-normal.png"
        height = _normalized_image(resolved["height"])
        if height.ndim == 3:
            height = height[..., 0]
        _write_png(path, _metric_normal(height, tile_m, height_scale_m, tileable=normal.get("tileable", True)))
        result["normal"] = str(path)
    return result
