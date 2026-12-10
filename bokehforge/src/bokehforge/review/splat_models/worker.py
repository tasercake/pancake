"""Run one Stackroom generation request in its designated Python runtime."""

import hashlib
import json
import os
from pathlib import Path
from shutil import copyfile
import sys
from time import perf_counter

from text_models import stage, write_json


def main(path):
    request = json.loads(path.read_text(encoding="utf-8"))
    output = path.parent
    job = request["job"]
    method = job["method"]
    start = perf_counter()
    import torch

    stage("Checking the CUDA model runtime")
    if not torch.cuda.is_available():
        raise RuntimeError("CUDA is unavailable in the configured model Python environment")
    major, minor = torch.cuda.get_device_capability()
    os.environ.setdefault("TORCH_CUDA_ARCH_LIST", f"{major}.{minor}")
    torch.set_num_threads(int(os.environ.get("OMP_NUM_THREADS", "8")))
    runtime = {key: Path(value) for key, value in request["runtime"].items()}
    if method == "vist3a":
        from video_model import vist3a as generate
    elif method in {"triposplat", "idol"}:
        from image_models import image_to_splat as generate
    elif method == "trellis":
        from text_models import trellis as generate
    elif method == "flashworld":
        from text_models import flashworld as generate
    else:
        raise ValueError(f"Unknown splat generation method: {method}")
    metadata = generate(runtime, job, output)
    torch.cuda.synchronize()
    metadata.update(gpu=torch.cuda.get_device_name(), torch_version=torch.__version__,
                    peak_allocated_mib=round(torch.cuda.max_memory_allocated() / 2**20))
    settings = job["settings"]
    if mesh := settings.get("mesh"):
        stage("Saving the GLB companion mesh")
        with Path(mesh).open("rb") as stream:
            if stream.read(4) != b"glTF":
                raise ValueError("The staging mesh must be a binary glTF (.glb)")
        copyfile(mesh, output / "backing.glb")
        metadata["mesh_transform"] = {key: settings[f"mesh_{key}"] for key in ("scale", "translation", "rotation")}
    stage("Verifying and saving the asset")
    with (output / "source.ply").open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    write_json(output / "generation.json", {
        **metadata, "model": method, "label": job["label"], "seed": job["seed"], "prompt": job["prompt"],
        "settings": job["requested_settings"], "ply_sha256": digest, "seconds": round(perf_counter() - start, 3),
    })


if __name__ == "__main__":
    main(Path(sys.argv[1]))
