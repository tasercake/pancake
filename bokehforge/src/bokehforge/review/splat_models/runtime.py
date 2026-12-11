"""Pin Stackroom's prompt-to-splat models and resolve the offline CUDA runtime."""

from hashlib import file_digest, sha256 as hash_bytes
import importlib.util
import json
import os
from pathlib import Path


SANA_REPO = "Efficient-Large-Model/Sana_Sprint_1.6B_1024px_diffusers"
SANA_REVISION = "19683c58b7ea290e55cedd8950ae1d86ada7ef96"
SANA_FILES = (
    "LICENSE",
    "model_index.json",
    "scheduler/scheduler_config.json",
    "text_encoder/config.json",
    "text_encoder/model-00001-of-00002.safetensors",
    "text_encoder/model-00002-of-00002.safetensors",
    "text_encoder/model.safetensors.index.json",
    "tokenizer/special_tokens_map.json",
    "tokenizer/tokenizer.json",
    "tokenizer/tokenizer.model",
    "tokenizer/tokenizer_config.json",
    "transformer/config.json",
    "transformer/diffusion_pytorch_model.safetensors",
    "vae/config.json",
    "vae/diffusion_pytorch_model.safetensors",
)
CAPTION_REPO = "black-forest-labs/FLUX.2-klein-4B"
CAPTION_REVISION = "e7b7dc27f91deacad38e78976d1f2b499d76a294"
CAPTION_FILES = (
    "LICENSE.md",
    "text_encoder/config.json",
    "text_encoder/generation_config.json",
    "text_encoder/model-00001-of-00002.safetensors",
    "text_encoder/model-00002-of-00002.safetensors",
    "text_encoder/model.safetensors.index.json",
    "tokenizer/added_tokens.json",
    "tokenizer/chat_template.jinja",
    "tokenizer/merges.txt",
    "tokenizer/special_tokens_map.json",
    "tokenizer/tokenizer.json",
    "tokenizer/tokenizer_config.json",
    "tokenizer/vocab.json",
)
TRIPO_REPO = "VAST-AI/TripoSplat"
TRIPO_REVISION = "56a96e603204ec410c4da60c13ea4fa09a2169a9"
TRIPO_SOURCE = "VAST-AI-Research/TripoSplat"
TRIPO_SOURCE_REVISION = "d8db9e018b413dd9c4a9fe22463781bf98e8e68d"
TRIPO_MODULES = {
    "LICENSE": "9bca624970eb854fb4391320d52f91af0b4965970b309abed48d7159f9a262b9",
    "model.py": "e8cb5aaa95c5cb4907b37621c3f8148965131b7703ed52178edffdeabdf5b623",
    "triposplat.py": "df17e9648f6e12988837311a207f06d24e302e5526632bc7d1596b68b8c89a35",
}
TRIPO_COMPONENTS = {
    "background_removal/birefnet.safetensors": "9ab37426bf4de0567af6b5d21b16151357149139362e6e8992021b8ce356a154",
    "clip_vision/dino_v3_vit_h.safetensors": "a29ef35101a16966972a0d50732a6f3a608ff7cfffb2afa9bbe9007cb842cc53",
    "diffusion_models/triposplat_fp16.safetensors": "c870b97ac1d6bc9177608a5ec625e19ef9f3c5019aa68f64b0fb7803abcd6d20",
    "vae/flux2-vae.safetensors": "d64f3a68e1cc4f9f4e29b6e0da38a0204fe9a49f2d4053f0ec1fa1ca02f9c4b5",
    "vae/triposplat_vae_decoder_fp16.safetensors": "ed0d0c3d43b599e326845d0ec70f3cf77be9a55e2d97627ac3b34d2830763cc8",
}
WEIGHTS = {CAPTION_REPO: CAPTION_REVISION, SANA_REPO: SANA_REVISION, TRIPO_REPO: TRIPO_REVISION}
GENERATION_SETTINGS = {
    "image_size": 1024,
    "image_guidance": 4.5,
    "image_steps": 4,
    "shape_steps": 32,
    "shape_guidance": 6.0,
    "shape_shift": 3.0,
    "gaussians": 262144,
    "appearance_steps": 56,
    "caption_max_tokens": 900,
}
MAX_GAUSSIANS = 600_000
EXPORT_SETTINGS = {
    "foreground": "connected",
    "foreground_matte": True,
    "minimum_opacity_logit": -5.4,
    "max_gaussians": MAX_GAUSSIANS,
    "max_sh_degree": 3,
    "maximum_relative_sigma": 0.072,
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
        self.archive = root
        self.photo = follow / "MaterialSplat"
        self.shape = follow / "TripoSplat"
        self.managed = not (python or config.get("python"))
        self.managed_python = base / "model-env/bin/python"
        self.pending_python = base / ".stackroom-python-pending"
        self.python = Path(python or config.get("python") or self.managed_python).expanduser()
        self.toolkit = base / "cuda-12.5.1"
        key = hash_bytes(str(self.python.absolute()).encode()).hexdigest()[:16]
        self.prepared_extension = base / "stackroom-gsplat-1.5.2" / key / "gsplat_cuda.so"
        self.pending_models = follow / ".stackroom-models-pending"
        cached_extension = base / "cuda-extensions/gsplat_cuda/gsplat_cuda.so"
        self.extension = config.get("gsplat_extension", cached_extension if cached_extension.is_file() else None)

    def needs_setup(self):
        return bool(self.missing() or self.pending_python.exists() or self.pending_models.exists()
                    or not self.environment().get("BOKEHFORGE_GSPLAT_EXTENSION"))

    def cuda_home(self):
        if home := os.getenv("CUDA_HOME") or os.getenv("CUDA_PATH"):
            if (Path(home) / "bin/nvcc").is_file():
                return Path(home)
        if (self.toolkit / "bin/nvcc").is_file():
            return self.toolkit
        return None

    def missing(self):
        photo = (
            *(f"caption/{name}" for name in CAPTION_FILES),
            *(f"sana/{name}" for name in SANA_FILES),
        )
        shape = [
            *(self.shape / "code" / name for name in TRIPO_MODULES),
            *(self.shape / "weights" / name for name in TRIPO_COMPONENTS),
        ]
        files = [self.python, *(self.photo / name for name in photo), *shape]
        return [str(path) for path in files if not path.is_file()]

    def job_settings(self):
        return {"photo": str(self.photo), "shape": str(self.shape)}

    def environment(self):
        env = {
            **os.environ, "HF_HUB_OFFLINE": "1", "PYTHONDONTWRITEBYTECODE": "1", "PYTHONUNBUFFERED": "1",
            "PYTHONHASHSEED": "0", "OPENBLAS_NUM_THREADS": "1", "OMP_NUM_THREADS": "1",
            "PYTHONPATH": "", "HF_MODULES_CACHE": str(self.store / "hf-modules"),
        }
        env.setdefault("CUBLAS_WORKSPACE_CONFIG", ":4096:8")
        env.setdefault("MAX_JOBS", "3")
        env["PATH"] = str(self.python.parent) + os.pathsep + env.get("PATH", "")
        extension = env.pop("BOKEHFORGE_GSPLAT_EXTENSION", None) or self.extension
        if extension and Path(extension).expanduser().is_file():
            env["BOKEHFORGE_GSPLAT_EXTENSION"] = str(Path(extension).expanduser())
        elif self.prepared_extension.is_file():
            env["BOKEHFORGE_GSPLAT_EXTENSION"] = str(self.prepared_extension)
        if home := self.cuda_home():
            env["CUDA_HOME"] = str(home)
            includes = sorted(self.python.parent.parent.glob("lib/python*/site-packages/nvidia/*/include"))
            if includes:
                env["CPATH"] = os.pathsep.join([*map(str, includes), *filter(None, [env.get("CPATH")])])
        return env
