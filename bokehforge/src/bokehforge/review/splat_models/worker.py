"""Generate a learned octree scaffold from a fresh studio image and fit surface radiance."""

import gc
import json
from pathlib import Path
import subprocess
import sys
from time import monotonic

import numpy as np
import torch

from anchor_fit import match_photo
from harmonics import estimate_radiance, unit
from photo_conditioning import image_from_text
from ply_writer import write_gaussians
from runtime import (
    GENERATION_SETTINGS,
    TRIPO_MODULES,
    TRIPO_SOURCE_REVISION,
    WEIGHTS,
    load_cached_extension,
    sha256,
)


def stage(label):
    print("STACKROOM_STAGE " + label, flush=True)


def fit_photo_color(xyz, scale, rot, alpha, sh, photo):
    from gsplat.rendering import rasterization

    load_cached_extension()
    extent = float(np.ptp(xyz, axis=0).max())
    if extent <= 1e-8:
        raise ValueError("The decoded object has no measurable extent")
    size_ratio = 0.43 / extent
    center = (xyz.max(0) + xyz.min(0)) * 0.5

    def cuda_tensor(a):
        return torch.as_tensor(a, device="cuda", dtype=torch.float32).contiguous()

    points = cuda_tensor((xyz - center) * size_ratio)
    sigmas = cuda_tensor(scale * size_ratio)
    quats = cuda_tensor(rot)
    opacity = cuda_tensor(alpha)
    native = cuda_tensor(sh)

    def render(colors, vm, k, size):
        rgb, a, _ = rasterization(
            means=points,
            scales=sigmas,
            quats=quats,
            opacities=opacity,
            colors=colors,
            viewmats=vm,
            Ks=k,
            width=size,
            height=size,
            sh_degree=2,
            packed=True,
        )
        return rgb, a

    match = match_photo(render, native, photo, size=896)
    if match is None:
        return sh, False
    view, k, image, weight = match
    param = torch.zeros_like(native[:, :1], requires_grad=True)
    optimizer = torch.optim.Adam([param], lr=0.09)
    for _ in range(GENERATION_SETTINGS["appearance_steps"]):
        delta = 0.55 * param.tanh()
        updated = torch.cat([native[:, :1] + delta, native[:, 1:]], 1)
        rgb, _ = render(updated, view[None], k[None], image.shape[0])
        diff = rgb[0] - image
        loss = (torch.sqrt(diff.square() + 1e-4) * weight).mean() + 0.004 * delta.square().mean()
        optimizer.zero_grad(set_to_none=True)
        loss.backward()
        optimizer.step()
    sh[:, :1] += (0.55 * param.tanh()).detach().cpu().numpy()
    return sh, True


def main(request):
    start = monotonic()
    stage("Checking the CUDA model runtime")
    if not torch.cuda.is_available():
        raise RuntimeError("CUDA is unavailable in the configured model Python environment")
    torch.cuda.reset_peak_memory_stats()
    job = json.loads(request.read_text())["job"]
    out = request.parent
    models = Path(job["model_paths"]["photo"])
    shape = Path(job["model_paths"]["shape"])
    for name, expected in TRIPO_MODULES.items():
        if sha256(shape / "code" / name) != expected:
            raise ValueError(f"TripoSplat code digest mismatch for {name}")
    sys.path.insert(0, str(shape / "code"))
    from triposplat import TripoSplatPipeline

    settings = GENERATION_SETTINGS
    stage("Resolving the specimen description")
    caption = subprocess.run(
        [sys.executable, Path(__file__).with_name("describe.py"), models / "caption"],
        input=json.dumps({"prompt": job["prompt"], "max_tokens": settings["caption_max_tokens"]}),
        text=True, stdout=subprocess.PIPE, check=True,
    ).stdout.strip()
    brief = (
        f"{job['prompt']} {caption} Single complete specimen on neutral gray. "
        "Three-quarter studio identification photograph showing the smallest details sharply throughout."
    )
    stage("Generating the studio photograph")
    image = image_from_text(models, brief, job["seed"], out / "studio.png", settings)
    gc.collect()
    torch.cuda.empty_cache()
    stage("Inferring octree geometry and Gaussian appearance")
    weights = shape / "weights"
    pipe = TripoSplatPipeline(
        str(weights / "diffusion_models/triposplat_fp16.safetensors"),
        str(weights / "vae/triposplat_vae_decoder_fp16.safetensors"),
        str(weights / "clip_vision/dino_v3_vit_h.safetensors"),
        str(weights / "vae/flux2-vae.safetensors"),
        str(weights / "background_removal/birefnet.safetensors"),
    )
    with torch.no_grad():
        gen = torch.Generator(device="cuda").manual_seed(job["seed"])
        prepared = pipe.preprocess_image(image, erode_radius=0)
        latent = pipe.sample_latent(
            pipe.encode_image(prepared, generator=gen),
            steps=settings["shape_steps"],
            guidance_scale=settings["shape_guidance"],
            shift=settings["shape_shift"],
            generator=gen,
        )
        camera = unit(latent["camera"][0, 0, :3].float().cpu().numpy())
        torch.manual_seed(job["seed"])
        gaussians = pipe.decode_latent(latent["latent"], num_gaussians=settings["gaussians"])
        points, _, dc, alpha, logs, rot = gaussians._get_ply_data(transform=np.eye(3, dtype=np.float32))
    del pipe, gaussians, latent
    gc.collect()
    torch.cuda.empty_cache()
    points, dc, alpha, logs, rot = [np.asarray(v, dtype=np.float32) for v in (points, dc, alpha, logs, rot)]
    alpha = 1 / (1 + np.exp(-np.clip(alpha[:, 0], -16, 16)))
    valid = (
        np.isfinite(np.column_stack([points, dc, alpha, logs, rot])).all(1)
        & (alpha > 0.004)
        & (np.linalg.norm(rot, axis=1) > 0.0001)
    )
    points, dc, alpha, logs, rot = [v[valid] for v in (points, dc, alpha, logs, rot)]
    stage("Fitting directional radiance to the generated surface")
    if len(points) < 512:
        raise ValueError("The shape decoder returned too few finite Gaussians")
    sh = estimate_radiance(points, dc, alpha, camera * 2)
    # Register the photograph in the same crop and orientation used by the shape decoder.
    pixels = np.array(prepared)
    foreground = pixels.max(2) > 4
    pixels[~foreground] = 120
    sh, matched = fit_photo_color(points, np.exp(logs), unit(rot), alpha, sh, pixels)
    path = out / "native.ply"
    write_gaussians(path, points, sh[:, 0], sh[:, 1:], np.log(alpha / (1 - alpha)),
                    logs, unit(rot), comment="Z-up model units")
    (out / "generation.json").write_text(
        json.dumps(
            dict(
                prompt=job["prompt"],
                seed=job["seed"],
                up="z",
                source_extent=float(np.ptp(points, axis=0).max()),
                source_units="TripoSplat model space",
                gpu=torch.cuda.get_device_name(),
                torch_version=torch.__version__,
                peak_allocated_mib=round(torch.cuda.max_memory_allocated() / 2**20),
                gaussians=len(points),
                sh_degree=2,
                orbit_center=[0, 0, 0],
                source_ply_sha256=sha256(path),
                source_photo_sha256=sha256(out / "studio.png"),
                image_prompt=brief,
                weights=WEIGHTS,
                source_revision=TRIPO_SOURCE_REVISION,
                settings=settings,
                anchor_used=matched,
                seconds=monotonic() - start,
            )
        )
    )
    (out / "studio.png").unlink()


if __name__ == "__main__":
    main(Path(sys.argv[1]))
