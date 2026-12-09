"""Prepare the pinned code and weight cache for selected Stackroom models."""

import argparse
from pathlib import Path
import subprocess
import sys

from huggingface_hub import snapshot_download


ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bokehforge/src/bokehforge/review/splat_models"))
from runtime import ANYSPLAT, CLIP, FLASH, IDOL, IRIS, QWEN, TEXT, TRELLIS_DECODER, TRIPO, VIST, WAN21, WAN22


CODE = {
    "FlashWorld": ("imlixinyang/FlashWorld", "424db4487de308a39e5137afbe85e7568a96193f"),
    "TRELLIS": ("microsoft/TRELLIS", "193e0502b5cb3eb5997ec457d5340e95d09b158e"),
    "TripoSplat": ("VAST-AI-Research/TripoSplat", "d8db9e018b413dd9c4a9fe22463781bf98e8e68d"),
    "iris-3b": ("speridlabs/iris-3b", "13fcf6a4f7fcb36561eac3daa5ad30d0b0a1822e"),
    "VIST3A": ("gohyojun15/VIST3A", "d50bc2cdf03d84b7856649aa448720a5cdc5c33d"),
}
WAN_TEXT = ["text_encoder/*", "tokenizer/*"]
DIFFUSERS = ["model_index.json", "transformer/*", "scheduler/*", "vae/*"]
SHARED_IMAGE_ENCODERS = ["background_removal/*", "clip_vision/*", "vae/flux2-vae.safetensors"]


def checkout(folder, name):
    repo, commit = CODE[name]
    path = folder / name
    if path.exists():
        current = subprocess.check_output(["git", "-C", str(path), "rev-parse", "HEAD"], text=True).strip()
        if current != commit:
            raise ValueError(f"{path} is at {current}. Use a separate archive for {commit}.")
        return
    folder.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "clone", "--filter=blob:none", "--no-checkout", f"https://github.com/{repo}.git", str(path)], check=True)
    subprocess.run(["git", "-C", str(path), "checkout", "--detach", commit], check=True)
    subprocess.run(["git", "-C", str(path), "submodule", "update", "--init", "--recursive"], check=True)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("archive", type=Path)
    cli.add_argument("models", nargs="+", choices=["flashworld", "trellis", "vist3a", "triposplat", "idol", "iris"])
    args = cli.parse_args()
    base = args.archive.expanduser().resolve() / "macro-splats/dependencies"
    follow = base.parents[1] / "macro-splat-followup/dependencies"

    def fetch(folder, pin, patterns):
        name, revision = pin
        cache = folder / "hf" if folder else None
        snapshot_download(name, revision=revision, allow_patterns=patterns, cache_dir=cache)

    for name in dict.fromkeys(args.models):
        if name == "flashworld":
            checkout(base, "FlashWorld")
            fetch(base, FLASH, ["model.ckpt"])
            fetch(base, WAN22, [*WAN_TEXT, "transformer/config.json", "vae/*", "scheduler/*"])
        elif name == "trellis":
            checkout(base, "TRELLIS")
            fetch(base, TEXT, ["pipeline.json", "ckpts/*txt_dit_XL*"])
            fetch(base, TRELLIS_DECODER, ["ckpts/ss_dec_conv3d_16l8_fp16.*", "ckpts/slat_dec_gs_swin8_B_64l8gs32_fp16.*"])
            fetch(base, CLIP, ["*.json", "merges.txt", "model.safetensors"])
        elif name == "vist3a":
            checkout(follow, "VIST3A")
            fetch(base, WAN22, WAN_TEXT)
            fetch(follow, WAN21, DIFFUSERS)
            fetch(follow, VIST, ["anysplat_stitched.pth", "vist3a_1.3b_lora_ema/*"])
            fetch(follow, ANYSPLAT, ["*.json", "*.safetensors"])
        elif name in {"triposplat", "idol"}:
            checkout(follow, "TripoSplat")
            models = ["diffusion_models/triposplat_fp16.safetensors", "vae/triposplat_vae_decoder_fp16.safetensors"]
            fetch(follow, TRIPO, [*SHARED_IMAGE_ENCODERS, *models] if name == "triposplat" else SHARED_IMAGE_ENCODERS)
            if name == "idol":
                fetch(follow, IDOL, ["diffusion_models/idol_fp16.safetensors", "vae/idol_decoder_fp16.safetensors"])
        else:
            checkout(follow, "iris-3b")
            fetch(follow, IRIS, ["turbo/*"])
            fetch(None, QWEN, ["*.json", "*.safetensors", "*.txt", "*.jinja"])


if __name__ == "__main__":
    main()
