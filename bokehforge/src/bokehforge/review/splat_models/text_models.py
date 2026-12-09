"""Pinned FlashWorld and TRELLIS Gaussian inference."""

import gc
import importlib.util
import json
import math
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from runtime import CLIP, FLASH, TEXT, TRELLIS_DECODER, WAN22, snapshot


def stage(label):
    print(f"STACKROOM_STAGE {label}", flush=True)


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n", encoding="utf-8")


def load_cached_extension():
    if path := os.environ.get("BOKEHFORGE_GSPLAT_EXTENSION"):
        import gsplat

        spec = importlib.util.spec_from_file_location("gsplat_cuda", path)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        gsplat.csrc = module


def orbit(s):
    width, height, views = s["width"], s["height"], s["views"]
    focal_px = s["focal_ratio"] * width
    cameras = []
    for index in range(views):
        yaw = math.radians(s["arc"]) * index / (views - 1)
        cameras.append({
            "quaternion_wxyz": [math.cos(yaw / 2), 0, math.sin(yaw / 2), 0],
            "position": [s["distance"] * math.sin(yaw), 0, s["distance"] * (math.cos(yaw) - 1)],
            "intrinsics_px": [focal_px, focal_px, width / 2, height / 2],
        })
    return {"cameras": cameras, "resolution": [views, height, width], "convention": "OpenGL camera to world"}


def read_orbit(settings):
    if not settings["trajectory"]:
        return orbit(settings)
    path = Path(settings["trajectory"])
    if path.stat().st_size > 128 * 1024:
        raise ValueError("Camera trajectory JSON exceeds 128 KiB")
    data = json.loads(path.read_text(encoding="utf-8"))
    views, height, width = data["resolution"]
    bounds = ((2, 96), (128, 1536), (128, 1536))
    if any(type(n) is not int or not lo <= n <= hi for n, (lo, hi) in zip((views, height, width), bounds, strict=True)):
        raise ValueError("Camera trajectory has unsupported dimensions or view count")
    if len(data["cameras"]) != views or width % 16 or height % 16:
        raise ValueError("Camera trajectory needs the declared views and dimensions that are multiples of 16")
    cameras = []
    for pose in data["cameras"]:
        q, p, k = (pose[key] for key in ("quaternion_wxyz", "position", "intrinsics_px"))
        if (len(q), len(p), len(k)) != (4, 3, 4) or not all(math.isfinite(x) for x in (*q, *p, *k)):
            raise ValueError("Each pose needs a quaternion, position, and four pixel intrinsics")
        norm = math.hypot(*q)
        if not norm or min(k[:2]) <= 0:
            raise ValueError("Camera trajectory needs nonzero rotations and positive focal lengths")
        cameras.append({"quaternion_wxyz": [x / norm for x in q], "position": p, "intrinsics_px": k})
    return {**data, "cameras": cameras, "convention": "OpenGL camera to world"}


def flashworld(runtime, job, output):
    import torch

    s = job["settings"]
    trajectory = read_orbit(s)
    views, height, width = trajectory["resolution"]
    cameras = torch.tensor([
        [*c["quaternion_wxyz"], *c["position"], *(
            px / side for px, side in zip(c["intrinsics_px"], [width, height, width, height], strict=True)
        )] for c in trajectory["cameras"]
    ], dtype=torch.float32)
    load_cached_extension()
    sys.path.insert(0, str(runtime["base"] / "FlashWorld"))
    from flashworld_ampere import AmpereGenerationSystem, encode_prompts, save_ply

    stage("Encoding the FlashWorld prompt")
    wan = snapshot(runtime["base_hub"], WAN22)
    device = torch.device("cuda")
    embeddings, text_device = encode_prompts(wan, [job["prompt"]], device)
    gc.collect()
    torch.cuda.empty_cache()
    stage("Loading the FlashWorld denoiser and decoder")
    checkpoint = snapshot(runtime["base_hub"], FLASH) / "model.ckpt"
    pipeline = AmpereGenerationSystem(device, embeddings, wan, checkpoint, s)
    stage(f"Denoising {views} calibrated views")
    torch.manual_seed(job["seed"])
    gaussians, _, normalization = pipeline.generate(
        cameras, views, text=job["prompt"], image_height=height, image_width=width,
    )
    stage("Writing the Gaussian PLY")
    write_json(output / "trajectory.json", trajectory)
    counts = save_ply(gaussians, float(normalization.item()), output / "source.ply")
    return {**counts, "up": "y", "trajectory": "trajectory.json", "text_device": text_device,
            "weights": dict((pin[0], pin[1]) for pin in (FLASH, WAN22)),
            "generation_width_px": width, "generation_height_px": height, "views": views}


def trellis(runtime, job, output):
    s = job["settings"]
    os.environ.setdefault("ATTN_BACKEND", "xformers")
    os.environ.setdefault("SPCONV_ALGO", "native")
    sys.path.insert(0, str(runtime["base"] / "TRELLIS"))
    from trellis.pipelines import TrellisTextTo3DPipeline

    base_hub = runtime["base_hub"]
    text = snapshot(base_hub, TEXT)
    decoder = snapshot(base_hub, TRELLIS_DECODER)
    clip = snapshot(base_hub, CLIP)
    config = json.loads((text / "pipeline.json").read_text(encoding="utf-8"))
    args = config["args"]
    # Use a private Gaussian-only bundle. Shared weight caches stay read-only.
    with TemporaryDirectory(prefix="trellis-", dir=output) as scratch:
        bundle = Path(scratch)
        models = {}
        for name, source in args["models"].items():
            if name in {"slat_decoder_rf", "slat_decoder_mesh"}:
                continue
            source = text / source if source.startswith("ckpts/") else decoder / "ckpts" / Path(source).name
            for suffix in (".json", ".safetensors"):
                original = source.with_suffix(suffix)
                if not original.is_file():
                    raise FileNotFoundError(original)
                (bundle / original.name).symlink_to(original)
            models[name] = source.name
        args["models"] = models
        args["text_cond_model"] = str(clip)
        write_json(bundle / "pipeline.json", config)
        stage("Loading TRELLIS sparse and structured latent models")
        pipeline = TrellisTextTo3DPipeline.from_pretrained(str(bundle))
        pipeline.cuda()

        def sampler(group):
            return {"steps": s[f"{group}_steps"], "cfg_strength": s[f"{group}_guidance"],
                    "cfg_interval": s[f"{group}_interval"], "rescale_t": s[f"{group}_shift"]}

        stage("Sampling the sparse structure and Gaussian latents")
        splat, = pipeline.run(job["prompt"], seed=job["seed"], formats=["gaussian"],
                              sparse_structure_sampler_params=sampler("sparse"),
                              slat_sampler_params=sampler("latent"))["gaussian"]
        splat.save_ply(str(output / "source.ply"), transform=[[1, 0, 0], [0, 1, 0], [0, 0, 1]])
    return {"gaussians": int(splat.get_xyz.shape[0]), "up": "z",
            "weights": dict((pin[0], pin[1]) for pin in (TEXT, TRELLIS_DECODER, CLIP))}
