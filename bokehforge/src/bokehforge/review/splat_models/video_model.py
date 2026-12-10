"""Stitch Wan video latents to AnySplat using VIST3A's pinned weights."""

import gc
from math import isqrt
import sys
from unittest.mock import patch

import numpy as np
from scipy.spatial.transform import Rotation
import torch
import torch.nn.functional as F

from runtime import ANYSPLAT, VIST, WAN21, WAN22, snapshot
from text_models import stage, write_json

OPENCV_TO_OPENGL = np.diag([1.0, -1.0, -1.0])


def denoise(runtime, job, adapter, device):
    from diffusers import UniPCMultistepScheduler, WanPipeline
    from peft import PeftModel
    from transformers import AutoTokenizer, UMT5EncoderModel

    s = job["settings"]
    wan = snapshot(runtime["follow_hub"], WAN21)
    wan_text = snapshot(runtime["base_hub"], WAN22)
    stage("Loading Wan and encoding the orbit prompt")
    pipe = WanPipeline.from_pretrained(
        wan, torch_dtype=torch.float16, local_files_only=True,
        tokenizer=AutoTokenizer.from_pretrained(wan_text / "tokenizer", local_files_only=True),
        text_encoder=UMT5EncoderModel.from_pretrained(
            wan_text / "text_encoder", dtype=torch.bfloat16, local_files_only=True,
        ),
        scheduler=UniPCMultistepScheduler(prediction_type="flow_prediction", num_train_timesteps=1000,
                                          use_flow_sigmas=True, flow_shift=s["shift"]),
    )
    pipe.text_encoder.to(device)
    if s.get("spherical_orbit"):
        prompt = ("The camera makes a continuous full spherical orbit around one stationary subject at a constant "
                  "distance. It travels around all sides, rising to a straight-down overhead view at +90 degrees and "
                  "dipping to a straight-up underside view at -90 degrees before returning to the front. "
                  f"The same subject stays centered throughout the sequence: `{job['prompt']}`.")
    else:
        prompt = (f"The camera rotates around the scene, maintaining constant distance: `{job['prompt']}`. "
                  "The orbiting trajectory captures 3D structure and consistency.")
    positive, negative = pipe.encode_prompt(prompt, negative_prompt=[s["negative_prompt"]],
                                           device=device, max_sequence_length=512)
    pipe.text_encoder = None
    pipe.tokenizer = None
    torch.cuda.empty_cache()
    pipe.transformer = PeftModel.from_pretrained(pipe.transformer, adapter, local_files_only=True).eval()
    pipe.to(device)

    stage(f"Denoising the Wan orbit ({s['frames']} frames)")
    shape = (1, pipe.vae.config.z_dim, 1, 1, 1)
    with torch.autocast("cuda", dtype=torch.bfloat16):
        latents = pipe(
            prompt_embeds=positive, negative_prompt_embeds=negative,
            width=s["width"], height=s["height"], num_frames=s["frames"], num_inference_steps=s["steps"],
            guidance_scale=s["guidance"], output_type="latent",
            generator=torch.Generator(device=device).manual_seed(job["seed"]),
        ).frames
        latents = latents * latents.new_tensor(pipe.vae.config.latents_std).view(shape)
        latents += latents.new_tensor(pipe.vae.config.latents_mean).view(shape)
        video = pipe.vae.decode(latents, return_dict=False)[0]
        feedforward = F.interpolate(video, (video.shape[2], 448, 448), mode="trilinear", align_corners=False)
    return latents.cpu(), feedforward.cpu(), prompt


def load_decoder(runtime, weights, adapter, vae, request):
    from evaluation.novel_view_synthesis_bench import nvs_eval
    from third_party_model.anysplat.src.model.encoder.anysplat import VGGT
    from third_party_model.anysplat.src.model.model.anysplat import AnySplat
    from utils.argument import inference_vist3a_argument

    local = snapshot(runtime["follow_hub"], ANYSPLAT)
    options = inference_vist3a_argument().parse_args([
        "--stitching_layer_location", "enc_blocks_2",
        "--stitching_layer_config", "conv3d_k5x3x3_o1024_s1x2x2_p2x1x1",
        "--lora_config", "r64,a32,d0.0,f0", "--resolution", "512",
        "--checkpoint_path", str(weights), "--transformer_lora_path", str(adapter),
        "--input_texts_path", str(request),
    ])
    # The complete AnySplat checkpoint supplies VGGT without a second download.
    with patch.object(VGGT, "from_pretrained", side_effect=lambda *_: VGGT()):
        feedforward = AnySplat.from_pretrained(local, local_files_only=True, strict=True)
        with (
            patch.object(nvs_eval, "load_feedforward_model", return_value=feedforward),
            patch.object(nvs_eval, "load_vae", return_value=vae),
        ):
            return nvs_eval.load_stitching_model(options).eval()


def export(pose, gaussians, output, dc_only):
    from third_party_model.anysplat.src.misc.sh_rotation import rotate_sh
    from third_party_model.anysplat.src.model.ply_export import construct_list_of_attributes

    cameras = pose["extrinsic"][0].float().cpu().numpy()
    intrinsic = pose["intrinsic"][0].float().cpu().tolist()
    origin = cameras[0, :3, 3]
    first_basis = cameras[0, :3, :3] @ OPENCV_TO_OPENGL
    change_basis = Rotation.from_matrix(first_basis.T)
    centers = gaussians.means[0].float().cpu().numpy()
    centers = (centers - origin) @ first_basis
    orientations = Rotation.from_quat(gaussians.rotations[0].float().cpu().numpy())
    orientations = (change_basis * orientations).as_quat(scalar_first=True)
    alpha_logits = torch.logit(gaussians.opacities[0].float().cpu(), eps=1e-6)
    coefficients = gaussians.harmonics[0]
    coefficient_count = 1 if dc_only else coefficients.shape[-1]
    # Directions in the exported scene use the same basis as its centers.
    sh_basis = (rotate_sh(torch.eye(coefficient_count), torch.from_numpy(first_basis.T.copy()).float())
                if coefficient_count > 1 else None)
    log_scales = gaussians.scales[0].float().cpu().log().numpy()
    properties = construct_list_of_attributes(3 * (coefficient_count - 1))
    header = f"ply\nformat binary_little_endian 1.0\nelement vertex {len(centers)}\n"
    with (output / "source.ply").open("wb") as stream:
        stream.write((header + "".join(f"property float {name}\n" for name in properties) + "end_header\n").encode())
        # Keep temporary arrays bounded for multi-million-splat, full-SH exports.
        for start in range(0, len(centers), 65_536):
            rows = slice(start, start + 65_536)
            colors = coefficients[rows, :, :coefficient_count].float().cpu()
            if sh_basis is not None:
                colors = colors @ sh_basis
            dc = colors[..., 0].numpy()
            rest = colors[..., 1:].flatten(start_dim=1).numpy()
            np.concatenate((centers[rows], np.zeros_like(dc), dc, rest, alpha_logits[rows, None].numpy(),
                            log_scales[rows], orientations[rows]), axis=1, dtype="<f4").tofile(stream)
    write_json(output / "trajectory.json", {
        "space": "source", "convention": "OpenGL camera to world",
        "cameras": [{
            "label": f"Estimated camera {i}",
            "position": ((camera[:3, 3] - origin) @ first_basis).tolist(),
            "quaternion_wxyz": Rotation.from_matrix(
                first_basis.T @ camera[:3, :3] @ OPENCV_TO_OPENGL
            ).as_quat(scalar_first=True).tolist(),
            "intrinsics_normalized": intrinsics,
        } for i, (camera, intrinsics) in enumerate(zip(cameras, intrinsic, strict=True), 1)],
    })
    return isqrt(coefficient_count) - 1


@torch.no_grad()
def vist3a(runtime, job, output):
    from diffusers import AutoencoderKLWan

    sys.path.insert(0, str(runtime["follow"] / "VIST3A"))
    device = torch.device("cuda")
    weights = snapshot(runtime["follow_hub"], VIST)
    adapter = weights / "vist3a_1.3b_lora_ema"
    latents, feedforward, prompt = denoise(runtime, job, adapter, device)
    gc.collect()
    torch.cuda.empty_cache()
    wan = snapshot(runtime["follow_hub"], WAN21)
    stage("Stitching the Wan latents to AnySplat")
    vae = AutoencoderKLWan.from_pretrained(wan / "vae", torch_dtype=torch.float32, local_files_only=True)
    decoder = load_decoder(runtime, weights / "anysplat_stitched.pth", adapter, vae, output / "request.json")
    torch.manual_seed(job["seed"])
    with torch.autocast("cuda", dtype=torch.bfloat16):
        result = decoder.forward_with_latent(latents.to(device), feedforward_image=feedforward.to(device), train=False)
    stage("Writing the posed Gaussian PLY")
    sh_degree = export(result.pred_context_pose, result.gaussians, output, job["settings"]["sh_dc_only"])
    return {"gaussians": int(result.gaussians.means.shape[1]), "up": "y", "trajectory": "trajectory.json",
            "video_prompt": prompt, "spherical_harmonics_degree": sh_degree,
            "weights": dict((pin[0], pin[1]) for pin in (VIST, WAN21, ANYSPLAT, WAN22))}
