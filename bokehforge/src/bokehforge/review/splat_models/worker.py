"""Generate one fitted SH2 splat from a prompt in the pinned CUDA runtime."""

import gc
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import monotonic

import cv2
import numpy as np
from PIL import Image
from scipy import ndimage
from scipy.spatial.transform import Rotation
import torch

from harmonics import directional_rotation
from photo_conditioning import (
    UnusableForeground, central_subject_alpha, center_subject, frame_photo,
    image_from_text, photographic_prompt, subject_phrase,
)
from runtime import (
    GENERATION_SETTINGS, MAX_GAUSSIANS, PIPE_SHA256, WEIGHTS, ZIP_REVISION, ZIP_WEIGHT_FILE,
    load_cached_extension, sha256,
)


STUDIO_SIZE = 1024
MATTE_SIZE = 512
VIEW_SIZE = 320
ROWS, COLUMNS = 3, 2
AZIMUTHS = [30., 90., 150., 210., 270., 330.]
ELEVATIONS = [20., -10., 20., -10., 20., -10.]
FOV = 30.
MASK_MARGIN = 4
MINIMUM_VOTES = 3
CV_TO_GL = np.diag([1., -1., -1., 1.])


def stage(label):
    print(f"STACKROOM_STAGE {label}", flush=True)


def cameras():
    yaw = np.deg2rad(np.asarray(AZIMUTHS) + 90.)
    pitch = np.deg2rad(ELEVATIONS)
    back = np.column_stack((np.cos(pitch) * np.cos(yaw), np.cos(pitch) * np.sin(yaw), np.sin(pitch)))
    right = np.cross((0., 0., 1.), back)
    right /= np.linalg.norm(right, axis=1, keepdims=True)
    nominal = np.broadcast_to(np.eye(4), (len(back), 4, 4)).copy()
    nominal[:, :3, :3] = np.stack((right, np.cross(back, right), back), axis=-1)
    nominal[:, :3, 3] = back
    opencv = nominal @ CV_TO_GL
    return nominal, np.linalg.inv(opencv[0]) @ opencv


def border_mask(rgb):
    height, width = rgb.shape[:2]
    y, x = np.ogrid[:height, :width]
    border = (x < 5) | (y < 5) | (x >= width-5) | (y >= height-5)
    lab = cv2.cvtColor(rgb, cv2.COLOR_RGB2LAB).astype(np.float32)
    distance = np.linalg.norm(lab - np.median(lab[border], axis=0), axis=-1)
    threshold = max(9., float(np.quantile(distance[border], .99)) * 1.8)
    strong = (distance > 2.2 * threshold) & ~border
    if strong.sum() < 40:
        return None
    label = np.full(distance.shape, cv2.GC_PR_BGD, dtype=np.uint8)
    label[(distance > threshold) & ~border] = cv2.GC_PR_FGD
    label[border | (distance < .4 * threshold)] = cv2.GC_BGD
    label[strong] = cv2.GC_FGD
    bg, fg = np.zeros((1, 65)), np.zeros((1, 65))
    try:
        cv2.setRNGSeed(6732)
        cv2.grabCut(rgb, label, None, bg, fg, 2, cv2.GC_INIT_WITH_MASK)
    except cv2.error:
        return None
    components, count = ndimage.label((label == cv2.GC_PR_FGD) | (label == cv2.GC_FGD))
    sizes = np.bincount(components.ravel(), minlength=count+1)
    sizes[0] = 0
    kept = np.flatnonzero(sizes >= max(24, .033 * sizes.max()))
    mask = ndimage.binary_closing(np.isin(components, kept))
    # Large mattes touching the tile edge typically include a backdrop or a cast shadow.
    edge = (x < 11) | (y < 11) | (x >= width-11) | (y >= height-11)
    if not .015 <= mask.mean() <= .78 or np.count_nonzero(mask & edge) > .05 * mask.sum():
        return None
    return mask


def recover_masks(views, model_path):
    import torch.nn.functional as F
    from transformers import AutoModelForImageSegmentation

    model = AutoModelForImageSegmentation.from_pretrained(
        model_path, local_files_only=True, trust_remote_code=True
    ).cuda().eval()
    masks = []
    with torch.inference_mode():
        for image in views:
            original_shape = image.shape[:2]
            rgb = torch.as_tensor(image, device="cuda").permute(2, 0, 1)[None].float() / 255
            rgb = F.interpolate(rgb, size=(MATTE_SIZE, MATTE_SIZE), mode="bilinear", align_corners=False)
            mean = rgb.new_tensor([.485, .456, .406])[None, :, None, None]
            sigma = rgb.new_tensor([.229, .224, .225])[None, :, None, None]
            alpha = model((rgb - mean) / sigma)[-1].sigmoid()
            alpha = F.interpolate(alpha, size=original_shape, mode="bilinear", align_corners=False)[0, 0].cpu().numpy()
            alpha = central_subject_alpha(np.rint(alpha * 255).astype(np.uint8))
            mask = alpha >= 115
            if not .003 <= mask.mean() <= .92:
                raise ValueError("The learned atlas matte has no usable foreground")
            masks.append(mask)
    del model
    torch.cuda.empty_cache()
    return masks


def atlas_masks(views, model_path):
    masks = [border_mask(image) for image in views]
    missing = [index for index, mask in enumerate(masks) if mask is None]
    if missing:
        print(f"Recovering atlas masks {[index + 1 for index in missing]} with pinned BiRefNet", flush=True)
        recovered = recover_masks([views[index] for index in missing], model_path)
        for index, mask in zip(missing, recovered, strict=True):
            masks[index] = mask
    return np.stack(masks), [index + 1 for index in missing]


def load_atlas_pipeline(models):
    from diffusers import EulerAncestralDiscreteScheduler

    code = models / "pipeline.py"
    if sha256(code) != PIPE_SHA256:
        raise ValueError("Zero123++ pipeline source digest mismatch")
    spec = importlib.util.spec_from_file_location("bokehforge_zero123plus_pipeline", code)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    pipe = module.Zero123PlusPipeline.from_pretrained(
        models / "weights", local_files_only=True, use_safetensors=True, torch_dtype=torch.float16,
    )
    pipe.scheduler = EulerAncestralDiscreteScheduler.from_config(pipe.scheduler.config, timestep_spacing="trailing")
    pipe.set_progress_bar_config(disable=True)
    return pipe


def image_prompt_for(brief, photo_models, settings):
    description = photographic_prompt(brief, "").strip()
    subject = subject_phrase(description, photo_models)
    prefix = settings["photography_prompt"]
    return f"One isolated {subject}. {prefix} {description}" if subject else f"{prefix} {description}"


def generate_views(brief, seed, output, photo_models, models, settings):
    image_prompt = image_prompt_for(brief, photo_models, settings)
    studio_settings = {**settings, "image_size": STUDIO_SIZE}
    stage("Generating a studio image from the prompt")
    image = image_from_text(photo_models, image_prompt, seed, output / "studio.png", studio_settings)
    gc.collect()
    torch.cuda.empty_cache()
    first_matte = "birefnet"
    try:
        image = center_subject(image, photo_models / "matte", {"framing_fraction": .85})
    except UnusableForeground:
        mask = border_mask(np.asarray(image.convert("RGB")))
        alpha = None if mask is None else mask.astype(np.uint8) * 255
        first_matte = "full_photo" if mask is None else "border"
        print(f"Framing the same studio photo with {first_matte}", flush=True)
        image = frame_photo(image, alpha, .85)
    image = image.resize((512, 512), Image.Resampling.LANCZOS)
    image.save(output / "conditioning.png")
    gc.collect()
    torch.cuda.empty_cache()
    stage("Generating six posed views")
    pipe = load_atlas_pipeline(models).to("cuda")
    torch.manual_seed(seed)
    np.random.seed(seed % 2**32)
    atlas = pipe(image=image, height=VIEW_SIZE * ROWS, width=VIEW_SIZE * COLUMNS,
                 guidance_scale=settings["view_guidance"], num_inference_steps=settings["view_steps"],
                 generator=torch.Generator(device="cuda").manual_seed(seed)).images[0]
    del pipe
    gc.collect()
    torch.cuda.empty_cache()
    if atlas.size != (VIEW_SIZE * COLUMNS, VIEW_SIZE * ROWS):
        raise ValueError("The Zero123++ atlas dimensions changed")
    atlas.save(output / "atlas.png")
    views = np.stack([np.array(atlas.crop((col*VIEW_SIZE, row*VIEW_SIZE,
                                           (col+1)*VIEW_SIZE, (row+1)*VIEW_SIZE)).convert("RGB"))
                      for row in range(ROWS) for col in range(COLUMNS)])
    masks, recovered = atlas_masks(views, photo_models / "matte")
    for index, (view, mask) in enumerate(zip(views, masks, strict=True), 1):
        Image.fromarray(view).save(output / f"view-{index:02d}.png")
        Image.fromarray(mask.astype(np.uint8) * 255).save(output / f"mask-{index:02d}.png")
    inputs = torch.from_numpy(views).permute(0, 3, 1, 2).float().div(255).contiguous()
    return inputs * torch.from_numpy(masks[:, None]), masks, image_prompt, recovered, first_matte


def load_zip(models):
    from accelerate import init_empty_weights
    from zipsplat.predictor import Model, TRAIN_SIZES, ZipSplat

    checkpoint = torch.load(models / ZIP_WEIGHT_FILE, map_location="cpu", mmap=True, weights_only=True)
    config = checkpoint["conf"]
    predictor = ZipSplat.__new__(ZipSplat)
    torch.nn.Module.__init__(predictor)
    with init_empty_weights(include_buffers=False):
        predictor.model = Model(gaussians_per_token=config["model"]["gaussians_per_token"])
    predictor.model.load_state_dict(checkpoint["model"], assign=True)
    predictor.input_sizes = TRAIN_SIZES[config["data"]["preprocessing"]["resize"]]
    predictor.amp = torch.bfloat16
    return predictor


def reconstruct(views, relative, models, steps):
    sys.path.insert(0, str(models / "ZipSplat"))
    from zipsplat import Camera, Pose, TokenBA, gaussians

    if steps:
        load_cached_extension()
        render = gaussians.rasterization

        def render_pixels(**kwargs):
            # The pinned gsplat extension expects integer pixel dimensions.
            kwargs.update(width=int(kwargs["width"]), height=int(kwargs["height"]))
            return render(**kwargs)

        gaussians.rasterization = render_pixels
    predictor = load_zip(models).cuda().eval().requires_grad_(False)
    images, offset, scale = predictor.prepare_inputs(views)
    size = images.shape[-1]
    if images.shape[-2] != size or offset.abs().any():
        raise ValueError("Posed reconstruction requires square uncropped views")
    poses = Pose.from_4x4mat(torch.as_tensor(relative[None], dtype=torch.float32, device="cuda"))
    fovs = torch.full((1, len(images)), np.deg2rad(FOV), dtype=torch.float32, device="cuda")
    camera = Camera.from_fov(fovs, w=size, h=size)
    with torch.no_grad(), predictor.autocast():
        prediction = predictor.model(images[None], cameras=camera, poses=poses, compression=1.)
    if steps:
        refined = TokenBA(rounds=0, joint_steps=steps, joint_pose_lr=0., joint_tol=None)(
            scene_tokens=prediction["scene_tokens"], head=predictor.model.gaussian_head, camera=camera,
            pose=poses, image=images[None], assignments=prediction["assignments"],
        )
        if not torch.allclose(refined["poses"].Rt, poses.Rt, atol=1e-6):
            raise RuntimeError("The known camera positions drifted during token refinement")
        prediction.update(refined)
    original_size = torch.full_like(camera[0].size, views.shape[-1])
    intrinsics = Camera(torch.cat([original_size, camera[0].f / scale,
                                  camera[0].c / scale + offset], dim=-1)).K.cpu().numpy()
    raw = prediction["gaussians"][0].to("cpu")
    if raw.max_sh_degree != 1 or raw.num_gaussians > MAX_GAUSSIANS:
        raise ValueError("Expected native SH1 output within the Gaussian budget")
    return raw, intrinsics.astype(np.float64)


def vote(points, masks, poses, intrinsics):
    votes = np.zeros(len(points), dtype=np.uint8)
    for mask, pose, k in zip(masks, poses, intrinsics, strict=True):
        expanded = ndimage.binary_dilation(mask, iterations=MASK_MARGIN)
        local = (points - pose[:3, 3]) @ pose[:3, :3]
        depth = local[:, 2]
        pixels = local[:, :2] / np.maximum(depth[:, None], 1e-6)
        pixels = np.floor(pixels * [k[0, 0], k[1, 1]] + [k[0, 2], k[1, 2]])
        inside = (depth > .015) & ((pixels >= 0) & (pixels < np.asarray(mask.shape[::-1]))).all(axis=1)
        x, y = pixels[inside].astype(np.int32).T
        votes[inside] += expanded[y, x]
    return votes


def save_source(raw, masks, nominal, poses, intrinsics, output, *, views, settings):
    from zipsplat import Gaussians

    means, alphas = raw.means.numpy(), raw.opacities.numpy()
    axes, quats = raw.scales.numpy(), raw.quats.numpy()
    coeffs = np.concatenate((raw.sh0.numpy(), raw.shN.numpy()), axis=1)
    finite = np.isfinite(np.column_stack((means, axes, quats, alphas))).all(axis=1)
    finite &= (alphas > .004) & (np.linalg.norm(quats, axis=1) > 1e-7)
    finite &= np.isfinite(coeffs).all(axis=(1, 2)) & (np.linalg.norm(coeffs[:, 1:], axis=(1, 2)) > 1e-5)
    candidates = np.flatnonzero(finite)
    votes = vote(means[candidates], masks, poses, intrinsics)
    ids = candidates[votes >= MINIMUM_VOTES]
    if len(ids) < 512:
        raise RuntimeError("Too few valid Gaussians agree with the generated silhouettes")
    first = nominal[0] @ CV_TO_GL
    center = np.linalg.inv(first)[:3, 3]
    orient = first[:3, :3]
    from appearance_fit import refine_sh

    stage("Refining directional color")
    fitted, appearance = refine_sh(raw[torch.from_numpy(ids)], views, masks, poses, intrinsics,
                                   steps=settings["appearance_steps"], fit_dc=settings["appearance_fit_dc"])
    sh = fitted.numpy().copy()
    sh[:, 1:] = directional_rotation(orient, degree=2) @ sh[:, 1:]
    if not np.any(sh[:, 4:]):
        raise ValueError("No resolved second-order color")
    rotations = (Rotation.from_matrix(orient) * Rotation.from_quat(quats[ids], scalar_first=True))

    def tensor(value):
        return torch.from_numpy(np.ascontiguousarray(value, dtype=np.float32))

    result = Gaussians.from_parameters(
        means=tensor((means[ids] - center) @ orient.T), scales=tensor(axes[ids]),
        quats=tensor(rotations.as_quat(scalar_first=True)), opacities=tensor(alphas[ids]), sh_coeffs=tensor(sh),
    )
    result.save_ply(output / "native.ply")
    return {
        "raw_gaussians": raw.num_gaussians, "gaussians": result.num_gaussians, "sh_degree": 2,
        "appearance_fit": appearance, "silhouette_votes": np.bincount(votes, minlength=7).tolist(),
        "minimum_silhouette_votes": MINIMUM_VOTES,
        "source_extent": float(np.ptp(result.means.numpy(), axis=0).max()),
    }


def main(request):
    started = monotonic()
    output = request.resolve().parent
    job = json.loads(request.read_text(encoding="utf-8"))["job"]
    paths = job["model_paths"]
    models, photo_models = Path(paths["views"]), Path(paths["photo"])
    stage("Checking the CUDA model runtime")
    if not torch.cuda.is_available():
        raise RuntimeError("CUDA is unavailable in the configured model Python environment")
    major, minor = torch.cuda.get_device_capability()
    os.environ.setdefault("TORCH_CUDA_ARCH_LIST", f"{major}.{minor}")
    torch.set_num_threads(8)
    torch.cuda.reset_peak_memory_stats()
    revision = subprocess.check_output(
        ["git", "-C", str(models / "ZipSplat"), "rev-parse", "HEAD"], text=True,
    ).strip()
    if revision != ZIP_REVISION:
        raise ValueError(f"Expected ZipSplat at {ZIP_REVISION}; found {revision}")

    nominal, relative = cameras()
    with TemporaryDirectory(prefix="views-", dir=output) as scratch:
        scratch = Path(scratch)
        views, masks, image_prompt, fallback, first_matte = generate_views(
            job["prompt"], job["seed"], scratch, photo_models, models, GENERATION_SETTINGS,
        )
        conditioning_hash = sha256(scratch / "conditioning.png")
    views_seconds = monotonic() - started
    stage("Reconstructing Gaussians from the posed views")
    raw, intrinsics = reconstruct(views, relative, models, GENERATION_SETTINGS["refine_steps"])
    counts = save_source(raw, masks, nominal, relative, intrinsics, output,
                         views=views, settings=GENERATION_SETTINGS)
    torch.cuda.synchronize()
    (output / "generation.json").write_text(json.dumps({
        **counts, "model": "zero123plus", "up": "z", "source_units": "unit-radius cameras",
        "orbit_center": [0., 0., 0.], "camera_orbit_radius_source": 1.,
        "prompt": job["prompt"], "image_prompt": image_prompt, "seed": job["seed"],
        "settings": GENERATION_SETTINGS, "weights": WEIGHTS, "initial_matte": first_matte,
        "atlas_birefnet_views": fallback, "conditioning_fov_degrees": FOV,
        "conditioning_image_sha256": conditioning_hash, "source_ply_sha256": sha256(output / "native.ply"),
        "seconds_views": round(views_seconds, 3), "seconds": round(monotonic() - started, 3),
        "gpu": torch.cuda.get_device_name(), "torch_version": torch.__version__,
        "peak_allocated_mib": round(torch.cuda.max_memory_allocated() / 2**20),
        "peak_reserved_mib": round(torch.cuda.max_memory_reserved() / 2**20),
    }, indent=2, allow_nan=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
