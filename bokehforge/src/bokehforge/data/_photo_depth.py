"""Prepare a registered radiance surface and relative depth from a macro capture."""

from functools import lru_cache

import numpy as np
from PIL import Image, ImageOps
from scipy.ndimage import distance_transform_edt, gaussian_filter

from ._synth_models import CAPTURE_DEPTH_EDGE


@lru_cache(maxsize=1)
def _estimator(config_path, processor_path, weights_path):
    from safetensors.torch import load_file
    from transformers import AutoConfig, AutoImageProcessor, AutoModelForDepthEstimation

    config = AutoConfig.from_pretrained(config_path, local_files_only=True)
    processor = AutoImageProcessor.from_pretrained(processor_path, use_fast=False, local_files_only=True)
    model = AutoModelForDepthEstimation.from_config(config)
    model.load_state_dict(load_file(weights_path))
    return processor, model.eval()


def prepare_photo_depth(resolved, destination, source_crop=None, *, texture_edge=None):
    """Keep projected color and fill only the surface behind an occlusion."""
    import torch

    processor, model = _estimator(resolved["depth_config"], resolved["depth_processor"], resolved["depth_weights"])
    with Image.open(resolved["asset"]) as image:
        rgb = ImageOps.exif_transpose(image).convert("RGB")
        if source_crop is not None:
            left, top, right, bottom = source_crop
            if not (0 <= left < right <= 1 and 0 <= top < bottom <= 1):
                raise ValueError("A photographic crop must be inside the source image")
            bounds = (round(left * rgb.width), round(top * rgb.height),
                      round(right * rgb.width), round(bottom * rgb.height))
            if bounds[0] >= bounds[2] or bounds[1] >= bounds[3]:
                raise ValueError("The photographic crop has no pixels")
            rgb = rgb.crop(bounds)
        depth_input = rgb.copy() if texture_edge is not None else rgb
        depth_input.thumbnail((CAPTURE_DEPTH_EDGE, CAPTURE_DEPTH_EDGE), Image.Resampling.LANCZOS)
        if texture_edge is not None:
            rgb.thumbnail((texture_edge, texture_edge), Image.Resampling.LANCZOS)
    with torch.inference_mode():
        inverse_depth = model(**processor(images=depth_input, return_tensors="pt")).predicted_depth
        inverse_depth = torch.nn.functional.interpolate(
            inverse_depth[:, None], depth_input.size[::-1], mode="bicubic", align_corners=False,
        )[0, 0].numpy()

    near, far = np.percentile(inverse_depth, [98, 2])
    if not np.isfinite([near, far]).all() or near <= far:
        raise ValueError("The photographic depth estimate has no usable range")
    ranks = np.clip((inverse_depth-far)/(near-far), 0, 1)
    background = gaussian_filter(ranks, 1.4) < .40
    nearest = distance_transform_edt(~background, return_distances=False, return_indices=True)
    rear_color = np.asarray(depth_input)[tuple(nearest)]

    color_path = destination / "captured-color.png"
    rear_path = destination / "disoccluded-color.png"
    rank_path = destination / "relative-inverse-depth.npy"
    rgb.save(color_path, compress_level=3)
    Image.fromarray(rear_color).save(rear_path, compress_level=3)
    np.save(rank_path, ranks, allow_pickle=False)
    return {"capture_color": str(color_path), "capture_rear": str(rear_path), "capture_depth": str(rank_path)}
