"""Resolve the pinned model setup in a local, separately installed runtime."""

import json
import os
from pathlib import Path


TEXT = ("microsoft/TRELLIS-text-xlarge", "e0b00432b8e3a8ecee0df806ab1df9f7281f2be4")
TRELLIS_DECODER = ("JeffreyXiang/TRELLIS-image-large", "25e0d31ffbebe4b5a97464dd851910efc3002d96")
CLIP = ("openai/clip-vit-large-patch14", "32bd64288804d66eefd0ccbe215aa642df71cc41")
FLASH = ("imlixinyang/FlashWorld", "6a8e88c6f88678ac098e4c82675f0aee555d6e5d")
WAN22 = ("Wan-AI/Wan2.2-TI2V-5B-Diffusers", "b8fff7315c768468a5333511427288870b2e9635")
WAN21 = ("Wan-AI/Wan2.1-T2V-1.3B-Diffusers", "0fad780a534b6463e45facd96134c9f345acfa5b")
VIST = ("HJGO/VIST3A", "a914eeacaed8787c5387c60085d40eccabd5959e")
ANYSPLAT = ("lhjiang/anysplat", "d2e8c343672646041ad4ea518184968f94362f01")
IRIS = ("speridlabs/iris-3b", "adc05b909fb05d4276d26aae5a52b36406b2ef26")
QWEN = ("Qwen/Qwen3-VL-4B-Instruct", "ebb281ec70b05090aa6165b016eac8ec08e71b17")
TRIPO = ("VAST-AI/TripoSplat", "56a96e603204ec410c4da60c13ea4fa09a2169a9")
IDOL = ("Comfy-Org/Idol", "e907d8dca6c465735eaf4ce9b3a3c2c6401d5705")


def snapshot_path(hub, pin):
    repo, revision = pin
    return hub / f"models--{repo.replace('/', '--')}" / "snapshots" / revision


def snapshot(hub, pin):
    path = snapshot_path(hub, pin)
    if not path.is_dir():
        raise FileNotFoundError(f"Install the pinned {pin[0]} weights at {path}")
    return path


def hub_default():
    return Path(os.getenv("HF_HUB_CACHE") or os.getenv("HUGGINGFACE_HUB_CACHE")
                or Path(os.getenv("HF_HOME") or Path.home() / ".cache/huggingface") / "hub").expanduser()


class ModelRuntime:
    def __init__(self, store, archive=None, python=None):
        config_path = store / "runtime.json"
        config = json.loads(config_path.read_text(encoding="utf-8")) if config_path.is_file() else {}
        root = Path(archive or config.get("archive") or store / "models").expanduser().resolve()
        self.base = root / "macro-splats/dependencies"
        self.follow = root / "macro-splat-followup/dependencies"
        self.python = Path(python or config.get("python") or self.base / "model-env/bin/python").expanduser()
        self.base_hub = Path(config.get("base_hub", self.base / "hf")).expanduser()
        self.follow_hub = Path(config.get("followup_hub", self.follow / "hf")).expanduser()
        self.qwen_hub = Path(config.get("qwen_hub", hub_default())).expanduser()
        cached_extension = self.base / "cuda-extensions/gsplat_cuda/gsplat_cuda.so"
        if cached_extension.is_file():
            extension = str(cached_extension)
        else:
            extension = None
        self.extension = config.get("gsplat_extension", extension)

    def files(self, method, *, iris=False):
        base, follow = self.base_hub, self.follow_hub
        wan22 = snapshot_path(base, WAN22)
        if method == "flashworld":
            return [self.base / "FlashWorld/models", snapshot_path(base, FLASH) / "model.ckpt",
                    wan22 / "vae", wan22 / "text_encoder"]
        if method == "trellis":
            return [self.base / "TRELLIS/trellis", snapshot_path(base, TEXT) / "pipeline.json",
                    snapshot_path(base, TRELLIS_DECODER) / "ckpts/slat_dec_gs_swin8_B_64l8gs32_fp16.safetensors",
                    snapshot_path(base, CLIP) / "model.safetensors"]
        if method == "vist3a":
            return [self.follow / "VIST3A/third_party_model/anysplat", wan22 / "text_encoder",
                    snapshot_path(follow, ANYSPLAT), snapshot_path(follow, WAN21) / "transformer",
                    snapshot_path(follow, VIST) / "anysplat_stitched.pth"]
        paths = [self.follow / "TripoSplat/triposplat.py", snapshot_path(follow, TRIPO) / "vae/flux2-vae.safetensors",
                 snapshot_path(follow, TRIPO) / "clip_vision/dino_v3_vit_h.safetensors",
                 snapshot_path(follow, TRIPO) / "background_removal/birefnet.safetensors"]
        weights, name, decoder = ((IDOL, "idol", "idol_decoder_fp16.safetensors") if method == "idol" else
                                  (TRIPO, "triposplat", "triposplat_vae_decoder_fp16.safetensors"))
        paths += [snapshot_path(follow, weights) / f"diffusion_models/{name}_fp16.safetensors",
                  snapshot_path(follow, weights) / "vae" / decoder]
        if iris:
            paths += [self.follow / "iris-3b/src", snapshot_path(follow, IRIS) / "turbo",
                      snapshot_path(self.qwen_hub, QWEN)]
        return paths

    def missing(self, method, *, iris=False):
        if method in {"rgbd", "rgbd-mesh"}:
            return []
        return [str(path) for path in (self.python, *self.files(method, iris=iris)) if not path.exists()]

    def job_settings(self):
        return {key: str(getattr(self, key)) for key in ("base", "follow", "base_hub", "follow_hub", "qwen_hub")}

    def environment(self):
        env = {**os.environ, "HF_HUB_OFFLINE": "1", "PYTHONDONTWRITEBYTECODE": "1", "PYTHONUNBUFFERED": "1"}
        env.setdefault("CUBLAS_WORKSPACE_CONFIG", ":4096:8")
        env.setdefault("OMP_NUM_THREADS", "8")
        env.setdefault("MAX_JOBS", "3")
        env["PATH"] = str(self.python.parent) + os.pathsep + env.get("PATH", "")
        if self.extension:
            env.setdefault("BOKEHFORGE_GSPLAT_EXTENSION", str(Path(self.extension).expanduser()))
        return env
