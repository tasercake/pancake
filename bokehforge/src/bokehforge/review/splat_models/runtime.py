"""Pin Stackroom's prompt-to-splat models and resolve the offline CUDA runtime."""

from hashlib import file_digest
import importlib.util
import json
import os
from pathlib import Path


SANA_REPO = "Efficient-Large-Model/Sana_Sprint_1.6B_1024px_diffusers"
SANA_REVISION = "19683c58b7ea290e55cedd8950ae1d86ada7ef96"
MATTE_REPO = "ZhengPeng7/BiRefNet"
MATTE_REVISION = "e2bf8e4460fc8fa32bba5ea4d94b3233d367b0e4"
ZERO_REPO = "sudo-ai/zero123plus-v1.2"
ZERO_REVISION = "2da07e89919e1a130c9b5add1584c70c7aa065fd"
PIPE_REPO = "sudo-ai/zero123plus-pipeline"
PIPE_REVISION = "983e66d28a3637ddd8e3e2fd8165cdff32230872"
PIPE_SHA256 = "d33babc5d138b832294da9e18496c52d0ea7006b47464d4e5b1bd60cd7e37acd"
ZIP_REPO = "cvg/ZipSplat"
ZIP_REVISION = "73ab63f048fcc15ee54ada4ef9cdd79b925611a8"
ZIP_WEIGHT_REPO = "veichta/zipsplat"
ZIP_WEIGHT_REVISION = "35733db63a77d6b2b88389a5979383a3403abd84"
ZIP_WEIGHT_FILE = "zipsplat-da3g-504.tar"
ZIP_WEIGHT_SHA256 = "85d28887dbaee3f2116cf464ab0a15053a40b2f88bff69aa09e7b0f6fda46fd4"
ZERO_COMPONENTS = {
    "text_encoder/model.safetensors": "bc1827c465450322616f06dea41596eac7d493f4e95904dcb51f0fc745c4e13f",
    "unet/diffusion_pytorch_model.safetensors": "481a8c8d268810095c6bc85ea71b44a0bb9a5ea6457d6c8792275f43989442a3",
    "vae/diffusion_pytorch_model.safetensors": "3e4c08995484ee61270175e9e7a072b66a6e4eeb5f0c266667fe1f45b90daf9a",
    "vision_encoder/model.safetensors": "ae616c24393dd1854372b0639e5541666f7521cbe219669255e865cb7f89466a",
}
WEIGHTS = {
    SANA_REPO: SANA_REVISION, MATTE_REPO: MATTE_REVISION, ZERO_REPO: ZERO_REVISION,
    PIPE_REPO: PIPE_REVISION, ZIP_REPO: ZIP_REVISION, ZIP_WEIGHT_REPO: ZIP_WEIGHT_REVISION,
}

# The retained six-view trial with bounded DC and first-order SH refinement.
GENERATION_SETTINGS = {
    "image_steps": 4, "image_guidance": 4.5, "view_steps": 28, "view_guidance": 4.,
    "refine_steps": 16, "appearance_steps": 18, "appearance_fit_dc": True,
    "photography_prompt": "Isolated studio macro photograph, entire object sharp on smooth gray.",
}
MAX_GAUSSIANS = 600_000
EXPORT_SETTINGS = {
    "foreground": "connected", "foreground_matte": True, "minimum_opacity_logit": -5.4,
    "max_gaussians": MAX_GAUSSIANS, "max_sh_degree": 3, "maximum_relative_sigma": .072,
}


def sha256(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def load_cached_extension():
    if path := os.environ.get("BOKEHFORGE_GSPLAT_EXTENSION"):
        import gsplat

        spec = importlib.util.spec_from_file_location("gsplat_cuda", path)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        gsplat.csrc = module


class ModelRuntime:
    def __init__(self, store, archive=None, python=None):
        config_path = store / "runtime.json"
        config = json.loads(config_path.read_text(encoding="utf-8")) if config_path.is_file() else {}
        root = Path(archive or config.get("archive") or store / "models").expanduser().resolve()
        base = root / "macro-splats/dependencies"
        follow = root / "macro-splat-followup/dependencies"
        self.store = store
        self.photo = follow / "MaterialSplat"
        self.views = follow / "Zero123Plus"
        self.python = Path(python or config.get("python") or base / "model-env/bin/python").expanduser()
        cached_extension = base / "cuda-extensions/gsplat_cuda/gsplat_cuda.so"
        self.extension = config.get("gsplat_extension", cached_extension if cached_extension.is_file() else None)

    def missing(self):
        photo = (
            "sana/model_index.json", "sana/text_encoder/model-00001-of-00002.safetensors",
            "sana/text_encoder/model-00002-of-00002.safetensors", "sana/transformer/diffusion_pytorch_model.safetensors",
            "sana/vae/diffusion_pytorch_model.safetensors", "matte/model.safetensors", "subject-parser/venv/bin/python",
            "python-deps/kornia", "python-deps/kornia_rs",
        )
        views = ("pipeline.py", "weights/model_index.json", "ZipSplat/zipsplat", ZIP_WEIGHT_FILE,
                 *(f"weights/{name}" for name in ZERO_COMPONENTS))
        files = (self.python, *(self.photo / name for name in photo), *(self.views / name for name in views))
        return [str(path) for path in files if not path.exists()]

    def job_settings(self):
        return {"photo": str(self.photo), "views": str(self.views)}

    def environment(self):
        env = {
            **os.environ, "HF_HUB_OFFLINE": "1", "PYTHONDONTWRITEBYTECODE": "1", "PYTHONUNBUFFERED": "1",
            "PYTHONHASHSEED": "0", "OPENBLAS_NUM_THREADS": "1", "OMP_NUM_THREADS": "1",
            "PYTHONPATH": str(self.photo / "python-deps"), "HF_MODULES_CACHE": str(self.store / "hf-modules"),
        }
        env.setdefault("CUBLAS_WORKSPACE_CONFIG", ":4096:8")
        env.setdefault("MAX_JOBS", "3")
        env["PATH"] = str(self.python.parent) + os.pathsep + env.get("PATH", "")
        if self.extension:
            env.setdefault("BOKEHFORGE_GSPLAT_EXTENSION", str(Path(self.extension).expanduser()))
        return env
