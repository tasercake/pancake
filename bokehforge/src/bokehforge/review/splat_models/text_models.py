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


def flashworld(runtime, job, output):
    import torch

    from flashworld_cameras import closed_orbit, read_orbit, source_trajectory, spherical_orbit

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
    from flashworld_ampere import AmpereGenerationSystem, encode_prompts, isolate_subject, save_ply, subject_frame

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
    normalization = float(normalization.item())
    if not math.isfinite(normalization) or normalization < 0:
        raise RuntimeError("FlashWorld could not normalize the camera trajectory")
    # A stationary custom camera path still has a valid scene scale.
    ply_scale = normalization if normalization >= .01 else 1.0
    camera_scale = ply_scale / (normalization + .01)
    sphere = spherical_orbit(s)
    offset = (0, 0, 0)
    orbit_metadata = {}
    if closed_orbit(s):
        radius = s["distance"] / (normalization + .01)
        nominal = [0, 0, -radius * ply_scale]
        extent = s.get("subject_extent", .55)
        keep = None
        orbit_metadata["orbit_center"] = nominal
        if sphere:
            center, keep = subject_frame(gaussians, radius, extent, recenter=True)
            orbit_metadata["orbit_center"] = (center * ply_scale).tolist()
            orbit_metadata.update(conditioning_orbit_center=nominal, conditioning_trajectory="conditioning-trajectory.json")
            offset = tuple(a - b for a, b in zip(orbit_metadata["orbit_center"], nominal, strict=True))
            write_json(output / "conditioning-trajectory.json", source_trajectory(trajectory, camera_scale))
        if s.get("isolate_subject", True):
            stage("Isolating the subject in the calibrated orbit")
            orbit_metadata["gaussians_before_isolation"] = len(gaussians)
            gaussians = isolate_subject(gaussians, radius, extent, keep=keep)
    stage("Writing the Gaussian PLY")
    write_json(output / "trajectory.json", source_trajectory(trajectory, camera_scale, offset))
    counts = save_ply(gaussians, ply_scale, output / "source.ply")
    return {**counts, **orbit_metadata, "up": "y", "trajectory": "trajectory.json", "text_device": text_device,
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
