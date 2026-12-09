"""Use Iris or a supplied image with the pinned TripoSplat and Idol decoders."""

import hashlib
from pathlib import Path
import sys

import numpy as np
import torch

from runtime import IDOL, IRIS, QWEN, TRIPO, snapshot
from text_models import stage


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


class EncodedPrompt:
    def __init__(self, encoding):
        self.encoding = encoding

    def encode(self, _prompts):
        return self.encoding


@torch.inference_mode()
def iris_image(runtime, job, path):
    from torchvision.utils import save_image

    sys.path.insert(0, str(runtime["follow"] / "iris-3b/src"))
    import iris3b.text  # Register the model.
    from iris3b.config import inference_config
    from iris3b.models.dit import IrisDiT
    from iris3b.registry import TEXT_ENCODERS
    from iris3b.sampling import generate_few_step, load_for_inference

    s = job["settings"]
    device = torch.device("cuda")
    stage("Encoding the Iris prompt with Qwen")
    model_path = snapshot(runtime["follow_hub"], IRIS) / "turbo"
    raw, weights = load_for_inference(model_path)
    cfg = inference_config(raw, [])
    cfg.text_encoder.pretrained = str(snapshot(runtime["qwen_hub"], QWEN))
    encoder = TEXT_ENCODERS.build(cfg.text_encoder.name, cfg.text_encoder, device=device)
    prompt = [job["prompt"]]
    encoding = encoder.encode(prompt)
    del encoder
    torch.cuda.empty_cache()

    stage("Generating the Iris conditioning image")
    with torch.device("meta"):
        model = IrisDiT(cfg.model)
    model.load_state_dict(weights, strict=True, assign=True)
    model = model.eval().to(device=device, dtype=torch.float32)
    del weights
    # Cast one layer at a time to avoid a second persistent copy of the DiT.
    with torch.autocast("cuda", dtype=torch.bfloat16, cache_enabled=False):
        image, = generate_few_step(
            model, EncodedPrompt(encoding), prompt,
            height=s["iris_height"], width=s["iris_width"], sigmas=s["iris_sigmas"],
            generator=torch.Generator(device=device).manual_seed(job["seed"]),
            device=device, num_train_timesteps=cfg.flow.num_train_timesteps,
            prediction=cfg.flow.prediction,
        )
    save_image(image, path, normalize=True, value_range=(-1, 1))
    return {IRIS[0]: IRIS[1], QWEN[0]: QWEN[1]}


@torch.inference_mode()
def image_to_splat(runtime, job, output):
    s = job["settings"]
    image = Path(s["image"]) if s["image"] else output / "conditioning.png"
    pins = {TRIPO[0]: TRIPO[1]}
    if not s["image"]:
        pins.update(iris_image(runtime, job, image))
        torch.cuda.empty_cache()

    stage("Loading the image encoders and Gaussian decoder")
    sys.path.insert(0, str(runtime["follow"] / "TripoSplat"))
    from triposplat import TripoSplatPipeline

    shared = snapshot(runtime["follow_hub"], TRIPO)
    name = job["method"]
    weights = snapshot(runtime["follow_hub"], IDOL) if name == "idol" else shared
    decoder = "idol_decoder_fp16.safetensors" if name == "idol" else "triposplat_vae_decoder_fp16.safetensors"
    if name == "idol":
        pins[IDOL[0]] = IDOL[1]
    pipe = TripoSplatPipeline(
        ckpt_path=str(weights / f"diffusion_models/{name}_fp16.safetensors"),
        decoder_path=str(weights / "vae" / decoder),
        dinov3_path=str(shared / "clip_vision/dino_v3_vit_h.safetensors"),
        flux2_vae_encoder_path=str(shared / "vae/flux2-vae.safetensors"),
        rmbg_path=str(shared / "background_removal/birefnet.safetensors"), device="cuda",
    )
    generator = torch.Generator(device="cuda").manual_seed(job["seed"])
    stage("Masking and encoding the conditioning image")
    prepared = pipe.preprocess_image(str(image), erode_radius=s["mask_erosion"])
    cond = pipe.encode_image(prepared, generator=generator)
    stage(f"Denoising the image latents ({s['steps']} steps)")
    sample = pipe.sample_latent(
        cond, steps=s["steps"], guidance_scale=s["guidance"], shift=s["shift"],
        generator=generator, show_progress=False,
    )
    direction = torch.nn.functional.normalize(sample["camera"][0, 0, :3].float().cpu(), dim=0).tolist()
    stage("Decoding and writing the Gaussian PLY")
    # The decoder also draws from the process-global RNG.
    torch.manual_seed(job["seed"])
    gaussian = pipe.decode_latent(sample["latent"], num_gaussians=s.get("gaussians", 262144))
    gaussian.save_ply(output / "source.ply", transform=np.eye(3, dtype=np.float32))
    prepared_path = output / "prepared.png"
    prepared.save(prepared_path)
    return {"gaussians": int(gaussian.get_xyz.shape[0]), "camera_direction": direction, "up": "z",
            "weights": pins, "image_sha256": digest(image), "prepared_sha256": digest(prepared_path)}
