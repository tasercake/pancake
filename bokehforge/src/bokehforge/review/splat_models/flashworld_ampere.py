"""Run FlashWorld's published inference on an Ampere GPU with staged model residency."""

from accelerate import init_empty_weights
import numpy as np
from plyfile import PlyData, PlyElement
import torch
from torch import nn
from torch.nn import functional as F
from transformers import T5TokenizerFast, UMT5EncoderModel

from app import GenerationSystem, MyFlowMatchEulerDiscreteScheduler
from models import AutoencoderKLWan, WanTransformer3DModel, WANDecoderPixelAligned3DGSReconstructionModel
from models.autoencoder_kl_wan import WanCausalConv3d


class ViewChunks(WANDecoderPixelAligned3DGSReconstructionModel):
    def forward(self, features, latents, cameras):
        # Each view is decoded independently by the upstream VAE.
        outputs = []
        for start in range(0, cameras.shape[1], self.view_chunk):
            stop = start + self.view_chunk
            outputs.append(super().forward(
                features[start:stop], latents[start:stop], cameras[:, start:stop]
            ))
        return torch.cat(outputs, dim=1)


class AmpereGenerationSystem(GenerationSystem):
    """Use the upstream denoising loop with explicit BF16 model placement."""

    def __init__(self, device, embeddings, wan, checkpoint, settings):
        nn.Module.__init__(self)
        self.device = device
        self.embeddings = embeddings
        self.offload_vae = False
        self.offload_transformer_during_vae = settings["offload"]
        self.latent_dim = 48
        self.spatial_downsample_factor = 16
        self.feat_dim = 1024
        self.denoising_steps = [int(t) for t in settings["timesteps"]]
        self.use_feedback = True

        print("Opening FlashWorld checkpoint without loading a second transformer", flush=True)
        state = torch.load(checkpoint, map_location="cpu", mmap=True, weights_only=True)
        transformer = state.pop("transformer")
        config = WanTransformer3DModel.load_config(wan / "transformer")
        patch_volume = int(np.prod(config["patch_size"]))
        config["in_channels"] = transformer["patch_embedding.weight"].shape[1]
        config["out_channels"] = transformer["proj_out.weight"].shape[0] // patch_volume
        with init_empty_weights():
            self.transformer = WanTransformer3DModel.from_config(config)
        # Only the trained FlashWorld parameters are used. The upstream loader
        # first loads the 20 GB base transformer and overwrites all its weights.
        self.transformer.load_state_dict(bf16_state(transformer), assign=True)
        self.transformer.train().requires_grad_(False)
        if not self.offload_transformer_during_vae:
            self.transformer.to(device)
        if not settings["feedback"]:
            self.transformer.register_forward_pre_hook(self.clear_feedback, with_kwargs=True)
        del transformer

        print("Loading the Wan VAE and FlashWorld splat decoder", flush=True)
        self.vae = AutoencoderKLWan.from_pretrained(
            wan, subfolder="vae", torch_dtype=torch.bfloat16, local_files_only=True,
        ).eval().requires_grad_(False)
        for module in self.vae.modules():
            if isinstance(module, WanCausalConv3d):
                time_pad = module._padding[4]
                module.padding = (0, module._padding[2], module._padding[0])
                module._padding = (0, 0, 0, 0, 0, 0)
                module.weight = nn.Parameter(module.weight[:, :, time_pad:].contiguous(), requires_grad=False)
        self.recon_decoder = ViewChunks(self.vae, self.feat_dim, use_render_checkpointing=True,
                                        use_network_checkpointing=False)
        self.recon_decoder.view_chunk = settings["view_chunk"]
        self.recon_decoder.load_state_dict(bf16_state(state.pop("recon_decoder")), assign=True)
        del state
        self.recon_decoder.train().requires_grad_(False).to(device, dtype=torch.bfloat16)
        del self.vae.post_quant_conv, self.vae.decoder
        self.vae.enable_slicing()
        self.vae.to(device)

        shape = (1, self.vae.config.z_dim, 1, 1, 1)
        self.register_buffer("latents_mean", torch.tensor(self.vae.config.latents_mean, device=device).view(shape))
        self.register_buffer("latents_std", torch.tensor(self.vae.config.latents_std, device=device).view(shape))
        self.scheduler = MyFlowMatchEulerDiscreteScheduler.from_pretrained(wan / "scheduler", shift=settings["shift"])
        self.register_buffer("timesteps", self.scheduler.timesteps.clone().to(device))

    def clear_feedback(self, _transformer, args, kwargs):
        # Keep the channel layout of the feedback-trained checkpoint.
        hidden = kwargs["hidden_states"]
        hidden[:, -(self.feat_dim + self.latent_dim):].zero_()
        return args, kwargs

    def encode_text(self, texts):
        return torch.cat([self.embeddings[text] for text in texts]).to(self.device)


def bf16_state(state):
    return {name: value.to(torch.bfloat16) if value.is_floating_point() else value
            for name, value in state.items()}


@torch.inference_mode()
def encode_prompts(wan, prompts, device):
    text_device = device if torch.cuda.mem_get_info()[0] >= 14 * 2**30 else torch.device("cpu")
    print(f"Encoding FlashWorld prompts on {text_device}", flush=True)
    tokenizer = T5TokenizerFast.from_pretrained(wan / "tokenizer", local_files_only=True)
    encoder = UMT5EncoderModel.from_pretrained(
        wan / "text_encoder", torch_dtype=torch.bfloat16, local_files_only=True,
    ).eval().requires_grad_(False).to(text_device)
    embeddings = {}
    for prompt in prompts:
        text = "[Static] " + prompt
        tokens = tokenizer(text, max_length=512, truncation=True, return_tensors="pt").to(text_device)
        outputs = encoder(input_ids=tokens.input_ids, attention_mask=tokens.attention_mask).last_hidden_state
        embeddings[text] = F.pad(outputs.float(), (0, 0, 0, 512 - outputs.shape[1])).cpu()
    return embeddings, str(text_device)


def subject_frame(gaussians, radius, extent, *, recenter):
    """Find a subject pivot and the nearby splats for orbit inspection."""
    center = gaussians.new_tensor([0, 0, -radius])
    limit = (radius * extent) ** 2
    centers, opacity = gaussians[:, :3], gaussians[:, 3]
    visible = (opacity > .002) & opacity.isfinite()
    keep = visible & ((centers - center).square().sum(dim=1) <= limit)
    if recenter:
        weights = opacity[keep]
        if len(weights):
            center = (centers[keep] * weights[:, None]).sum(dim=0) / weights.sum()
            keep = visible & ((centers - center).square().sum(dim=1) <= limit)
    return center, keep


def isolate_subject(gaussians, radius, extent, *, keep=None):
    if keep is None:
        _, keep = subject_frame(gaussians, radius, extent, recenter=False)
    retained = gaussians[keep]
    if not len(retained):
        raise RuntimeError("FlashWorld produced no visible splats within the subject radius. "
                           "Increase the radius or disable isolation.")
    return retained


def save_ply(gaussians, normalization, path):
    """Write standard 3DGS SH names and coefficient order for Blender's PLY importer."""
    samples = gaussians.detach().cpu().numpy()
    valid = np.isfinite(samples).all(axis=1) & (samples[:, 3] > 0) & (samples[:, 4:7] > 0).all(axis=1)
    visible = samples[valid]
    if not len(visible):
        raise RuntimeError("FlashWorld returned no finite, visible Gaussians")
    features = visible[:, 11:].reshape(len(visible), -1, 3)
    rest = features[:, 1:, :].transpose(0, 2, 1).reshape(len(visible), -1)
    names = (["x", "y", "z"] + [f"f_dc_{i}" for i in range(3)]
             + [f"f_rest_{i}" for i in range(rest.shape[1])] + ["opacity"]
             + [f"scale_{i}" for i in range(3)] + [f"rot_{i}" for i in range(4)])
    alpha = visible[:, 3].clip(np.finfo(np.float32).tiny, 1 - np.finfo(np.float32).eps)
    vertices = np.empty(len(visible), dtype=[(name, "<f4") for name in names])
    columns = [*(visible[:, :3] * normalization).T, *features[:, 0, :].T, *rest.T,
               np.log(alpha / (1 - alpha)), *np.log(visible[:, 4:7] * normalization).T,
               *visible[:, 7:11].T]
    for name, values in zip(names, columns, strict=True):
        vertices[name] = values

    pending = path.with_suffix(".pending.ply")
    PlyData([PlyElement.describe(vertices, "vertex")]).write(pending)
    pending.replace(path)
    return {"gaussians": len(visible), "gaussians_before_export": len(samples),
            "spherical_harmonics_degree": int(np.sqrt(features.shape[1])) - 1,
            "camera_translation_scale": normalization}
