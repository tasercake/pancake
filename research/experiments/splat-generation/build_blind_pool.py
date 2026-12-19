#!/usr/bin/env -S uv run --project bokehforge --frozen python
"""Run from the repository root to build or reuse the 100-photo blind pool.

Set BOKEHFORGE_DATA_ROOT to share a dataset directory across worktrees.
Compute BiRefNet masks locally when building the pool from the pinned manifest.
Keep the originals by digest. A failed build publishes nothing and can be
resumed by running this script again with the same data root.
"""

from functools import lru_cache
from hashlib import sha256
import importlib.util
from io import BytesIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from time import sleep

from filelock import FileLock
from PIL import Image, ImageCms, ImageOps
import requests

from bokehforge.data._config import data_root
from bokehforge.review.splat_models import runtime as model_runtime


ROOT = Path(__file__).resolve().parents[3]
PHOTO_MANIFEST = ROOT / "bokehforge/docs/research/synth-blind-pool-manifest.json"
POOL_VERSION = "macro-v4"
POOL_SIZE = 100
MANIFEST_SHA256 = "eda8b2fc1c776ebe2d349e3612baea65c008ae0f1932d6ab53fa9c994f7407d5"
LINEUP_SIDE = 768
TARGET_COVERAGE = 0.90
LINEUP_BACKGROUND = (128, 128, 128)


def blind_root():
    return data_root() / ".bokehforge/synth-blind"


def download_verified(url, path, digest):
    """Retain verified originals across interrupted first-time builds."""
    if path.is_file() and model_runtime.sha256(path) == digest:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    headers = {"User-Agent": "BokehForge/0.1 (photographic references; https://github.com/bureauofmissingtools/pancake)"}
    with TemporaryDirectory(dir=path.parent) as temp:
        pending = Path(temp) / path.name
        for attempt in range(3):
            with requests.get(url, headers=headers, stream=True, timeout=90) as response:
                if response.status_code in (429, 502, 503, 504) and attempt < 2:
                    sleep(int(response.headers.get("Retry-After", "30")))
                    continue
                response.raise_for_status()
                with pending.open("wb") as out:
                    for block in response.iter_content(1024 * 1024):
                        out.write(block)
                break
        if model_runtime.sha256(pending) != digest:
            raise ValueError(f"Digest mismatch for {url}")
        pending.replace(path)


@lru_cache(maxsize=1)
def birefnet():
    # Reuse Stackroom's pinned module and weights without loading the generator.
    import torch

    runtime = model_runtime.ModelRuntime(data_root() / ".bokehforge/splats")
    weights = "background_removal/birefnet.safetensors"
    code = runtime.code / "model.py"
    snapshot = model_runtime.cached_snapshot(model_runtime.TRIPO_REPO, model_runtime.TRIPO_REVISION, [weights])
    checkpoint = snapshot / weights if snapshot else None
    if (not code.is_file() or model_runtime.sha256(code) != model_runtime.TRIPO_MODULES["model.py"]
            or checkpoint is None or model_runtime.sha256(checkpoint) != model_runtime.TRIPO_COMPONENTS[weights]):
        code = blind_root() / "model/model.py"
        checkpoint = blind_root() / "model/birefnet.safetensors"
        source = f"{model_runtime.TRIPO_SOURCE}/{model_runtime.TRIPO_SOURCE_REVISION}"
        repo = f"{model_runtime.TRIPO_REPO}/resolve/{model_runtime.TRIPO_REVISION}"
        download_verified(f"https://raw.githubusercontent.com/{source}/model.py",
                          code, model_runtime.TRIPO_MODULES["model.py"])
        download_verified(f"https://huggingface.co/{repo}/{weights}",
                          checkpoint, model_runtime.TRIPO_COMPONENTS[weights])
    spec = importlib.util.spec_from_file_location("tripo_model", code)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    net = module.BiRefNet()
    net.load_safetensors(str(checkpoint))
    return net.eval().to("cuda" if torch.cuda.is_available() else "cpu")


def framing_box(alpha):
    """Fit the whole silhouette in a square, preserving already-tight framing."""
    box = alpha.point(lambda a: 255 if a >= 128 else 0).getbbox()
    if box is None:
        raise ValueError("BiRefNet found no foreground")
    left, top, right, bottom = box
    extent = max(right - left, bottom - top)
    edge = max(alpha.size)
    if extent >= TARGET_COVERAGE * edge:
        # Retain the original offsets and pad only the short axis.
        x = (alpha.width - edge) // 2
        y = (alpha.height - edge) // 2
    else:
        edge = round(extent / TARGET_COVERAGE)
        x = (left + right - edge) // 2
        y = (top + bottom - edge) // 2
    # PIL fills any out-of-bounds mask pixels with zero alpha.
    return x, y, x + edge, y + edge


def read_rgb(path):
    with Image.open(path) as source:
        rgb = ImageOps.exif_transpose(source).convert("RGB")
        if profile := rgb.info.get("icc_profile"):
            rgb = ImageCms.profileToProfile(rgb, BytesIO(profile), ImageCms.createProfile("sRGB"))
    return rgb


def segment(rgb):
    preview = ImageOps.contain(rgb, (1280, 1280), Image.Resampling.LANCZOS)
    return birefnet().remove_background(preview).getchannel("A")


def normalize_lineup_image(path):
    """Use the same full-resolution pixels and soft mask recipe for both sources."""
    rgb = read_rgb(path)
    alpha = segment(rgb)
    box = framing_box(alpha)
    scale = max(rgb.size) / max(alpha.size)
    native_box = tuple(round(v * scale) for v in box)
    subject = rgb.crop(native_box)
    subject.putalpha(alpha.crop(box).resize(subject.size, Image.Resampling.BILINEAR))
    foreground = subject.resize((LINEUP_SIDE, LINEUP_SIDE), Image.Resampling.LANCZOS)
    canvas = Image.new("RGB", (LINEUP_SIDE, LINEUP_SIDE), LINEUP_BACKGROUND)
    canvas.paste(foreground, (0, 0), foreground)
    return canvas


def original(row):
    path = blind_root() / "originals" / (row["sha256"] + ".jpg")
    if not path.exists() and "upload.wikimedia.org" in row["url"]:
        sleep(4)
    download_verified(row["url"], path, row["sha256"])
    return path


def build_pool(staged):
    rows = json.loads(PHOTO_MANIFEST.read_text(encoding="utf-8"))
    marker = (json.dumps(rows, indent=2) + "\n").encode()
    if len(rows) != POOL_SIZE or sha256(marker).hexdigest() != MANIFEST_SHA256:
        raise ValueError(f"Unexpected photo manifest for {POOL_VERSION}")
    for i, row in enumerate(rows):
        output = staged / f"{i:03d}.png"
        normalize_lineup_image(original(row)).save(output)
        # Inference can vary slightly across devices. Check integrity without pinning pixels.
        with Image.open(output) as image:
            image.verify()
    (staged / "ready.json").write_bytes(marker)


def ensure_pool():
    """Reuse a published pool with a single stat, even when offline."""
    pool = blind_root() / POOL_VERSION
    if (pool / "ready.json").is_file():
        return pool
    pool.parent.mkdir(parents=True, exist_ok=True)
    with FileLock(str(pool) + ".lock"):
        if (pool / "ready.json").is_file():
            return pool
        with TemporaryDirectory(dir=pool.parent) as temp:
            staged = Path(temp)
            build_pool(staged)
            staged.rename(pool)
    return pool


if __name__ == "__main__":
    print(ensure_pool())
