"""Install the pinned code and weights for Stackroom's prompt-to-splat generator."""

import argparse
from pathlib import Path
import subprocess
import sys

from huggingface_hub import hf_hub_download, snapshot_download


ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bokehforge/src/bokehforge/review/splat_models"))
from runtime import (  # noqa: E402
    MATTE_REPO, MATTE_REVISION, PIPE_REPO, PIPE_REVISION, PIPE_SHA256, SANA_REPO, SANA_REVISION,
    ZIP_REPO, ZIP_REVISION, ZIP_WEIGHT_FILE, ZIP_WEIGHT_REPO, ZIP_WEIGHT_REVISION, ZIP_WEIGHT_SHA256,
    ZERO_COMPONENTS, ZERO_REPO, ZERO_REVISION, ModelRuntime, sha256,
)


def prepare(runtime):
    photo, views = runtime.photo, runtime.views
    snapshot_download(SANA_REPO, revision=SANA_REVISION, local_dir=photo / "sana", token=False,
                      allow_patterns=["model_index.json", "*.json", "*.model", "*.safetensors", "LICENSE*"])
    snapshot_download(MATTE_REPO, revision=MATTE_REVISION, local_dir=photo / "matte", token=False,
                      allow_patterns=["model.safetensors", "config.json", "birefnet.py", "BiRefNet_config.py"])
    snapshot_download(ZERO_REPO, revision=ZERO_REVISION, local_dir=views / "weights", token=False,
                      allow_patterns=["*.json", "*.safetensors", "tokenizer/merges.txt"])
    hf_hub_download(PIPE_REPO, "pipeline.py", revision=PIPE_REVISION, local_dir=views, token=False)
    hf_hub_download(ZIP_WEIGHT_REPO, ZIP_WEIGHT_FILE, revision=ZIP_WEIGHT_REVISION, local_dir=views, token=False)
    checkout = views / "ZipSplat"
    if not checkout.exists():
        subprocess.run(["git", "clone", "--filter=blob:none", "--no-checkout",
                        f"https://github.com/{ZIP_REPO}.git", str(checkout)], check=True)
        subprocess.run(["git", "-C", str(checkout), "sparse-checkout", "set", "--no-cone",
                        "/zipsplat/", "/LICENSE"], check=True)
        subprocess.run(["git", "-C", str(checkout), "checkout", "--detach", ZIP_REVISION], check=True)
    actual = subprocess.check_output(["git", "-C", str(checkout), "rev-parse", "HEAD"], text=True).strip()
    if actual != ZIP_REVISION:
        raise ValueError(f"Expected ZipSplat at {ZIP_REVISION}; found {actual}")

    digests = {views / "pipeline.py": PIPE_SHA256, views / ZIP_WEIGHT_FILE: ZIP_WEIGHT_SHA256}
    digests.update({views / "weights" / name: digest for name, digest in ZERO_COMPONENTS.items()})
    for path, expected in digests.items():
        if sha256(path) != expected:
            raise ValueError(f"Digest mismatch at {path}")

    parser_env = photo / "subject-parser/venv"
    if not (parser_env / "bin/python").is_file():
        subprocess.run(["uv", "venv", "--python", "3.11.9", str(parser_env)], check=True)
    subprocess.run(["uv", "pip", "sync", "--python", str(parser_env / "bin/python"),
                    str(Path(__file__).with_name("requirements-subject-parser.txt"))], check=True)
    subprocess.run(["uv", "pip", "install", "--no-deps", "--python", sys.executable, "--target",
                    str(photo / "python-deps"), "kornia==0.8.2", "kornia-rs==0.1.9"], check=True)
    if missing := runtime.missing():
        raise FileNotFoundError(f"The pinned runtime is incomplete. Missing {missing[0]}")
    print(f"Prepared the prompt-to-splat models at {views.parent}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    prepare(ModelRuntime(args.archive, archive=args.archive, python=sys.executable))


if __name__ == "__main__":
    main()
