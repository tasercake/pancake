"""Install the pinned code and weights for Stackroom's prompt-to-splat generator."""

import argparse
from pathlib import Path
import subprocess
import sys

import os
import platform
import re
import shutil
import tarfile
from tempfile import TemporaryDirectory
from time import monotonic
from urllib.request import urlopen

from runtime import (
    MATTE_REPO, MATTE_REVISION, PIPE_REPO, PIPE_REVISION, PIPE_SHA256, SANA_REPO, SANA_REVISION,
    ZIP_REPO, ZIP_REVISION, ZIP_WEIGHT_FILE, ZIP_WEIGHT_REPO, ZIP_WEIGHT_REVISION, ZIP_WEIGHT_SHA256,
    ZERO_COMPONENTS, ZERO_REPO, ZERO_REVISION, ModelRuntime, sha256,
)


def stage(message):
    print(f"STACKROOM_STAGE {message}", flush=True)


def prepare(runtime):
    from huggingface_hub import hf_hub_download, snapshot_download
    from tqdm import tqdm

    class DownloadProgress(tqdm):
        last = 0.

        def update(self, n=1):
            super().update(n)
            if getattr(self, "total", None) and (monotonic() - DownloadProgress.last >= 1 or self.n == self.total):
                DownloadProgress.last = monotonic()
                stage(f"{self.desc or 'Downloading model files'} ({self.n / self.total:.0%})")

    photo, views = runtime.photo, runtime.views
    stage("Downloading SANA Sprint")
    snapshot_download(SANA_REPO, revision=SANA_REVISION, local_dir=photo / "sana", token=False, tqdm_class=DownloadProgress,
                      allow_patterns=["model_index.json", "*.json", "*.model", "*.safetensors", "LICENSE*"])
    stage("Downloading BiRefNet")
    snapshot_download(MATTE_REPO, revision=MATTE_REVISION, local_dir=photo / "matte", token=False, tqdm_class=DownloadProgress,
                      allow_patterns=["model.safetensors", "config.json", "birefnet.py", "BiRefNet_config.py"])
    stage("Downloading Zero123++")
    snapshot_download(ZERO_REPO, revision=ZERO_REVISION, local_dir=views / "weights", token=False, tqdm_class=DownloadProgress,
                      allow_patterns=["*.json", "*.safetensors", "tokenizer/merges.txt"])
    hf_hub_download(PIPE_REPO, "pipeline.py", revision=PIPE_REVISION, local_dir=views, token=False)
    stage("Downloading ZipSplat weights")
    hf_hub_download(ZIP_WEIGHT_REPO, ZIP_WEIGHT_FILE, revision=ZIP_WEIGHT_REVISION, local_dir=views, token=False)
    stage("Checking ZipSplat source")
    checkout = views / "ZipSplat"
    if not checkout.exists():
        with TemporaryDirectory(prefix=".zipsplat-", dir=views) as work:
            clone = Path(work) / "checkout"
            subprocess.run(["git", "clone", "--filter=blob:none", "--no-checkout",
                            f"https://github.com/{ZIP_REPO}.git", str(clone)], check=True)
            subprocess.run(["git", "-C", str(clone), "sparse-checkout", "set", "--no-cone",
                            "/zipsplat/", "/LICENSE"], check=True)
            subprocess.run(["git", "-C", str(clone), "checkout", "--detach", ZIP_REVISION], check=True)
            clone.rename(checkout)
    actual = subprocess.check_output(["git", "-C", str(checkout), "rev-parse", "HEAD"], text=True).strip()
    if actual != ZIP_REVISION:
        raise ValueError(f"Expected ZipSplat at {ZIP_REVISION}; found {actual}")

    stage("Verifying model files")
    digests = {views / "pipeline.py": PIPE_SHA256, views / ZIP_WEIGHT_FILE: ZIP_WEIGHT_SHA256}
    digests.update({views / "weights" / name: digest for name, digest in ZERO_COMPONENTS.items()})
    for path, expected in digests.items():
        if sha256(path) != expected:
            raise ValueError(f"Digest mismatch at {path}")

    stage("Installing the prompt parser and image dependencies")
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


# NVIDIA CUDA 12.5.1 redistributable manifest.
CUDA_COMPONENTS = {
    "nvcc": ("12.5.82", "ded05fe3c8d075c6c1bf892005d3c50bde3eceaa049b879fcdff6158e068e3be"),
    "cudart": ("12.5.82", "2e92179494712a41e9ba979ac81909cccbc7cbbadac9c3e0fd217fd410270df5"),
    "cccl": ("12.5.39", "837c4e27939478ffa3d2ad18f9a109b83c05afbe891769732c5c615e53081fc1"),
}


def install_toolkit(destination):
    with TemporaryDirectory(prefix=".cuda-", dir=destination.parent) as work:
        work = Path(work)
        toolkit = work / "toolkit"
        for name, (version, digest) in CUDA_COMPONENTS.items():
            label = f"Downloading CUDA {name}"
            stage(label)
            component = f"cuda_{name}"
            prefix = f"{component}-linux-x86_64-{version}-archive"
            url = f"https://developer.download.nvidia.com/compute/cuda/redist/{component}/linux-x86_64/{prefix}.tar.xz"
            archive = work / f"{prefix}.tar.xz"
            with urlopen(url, timeout=60) as response, archive.open("wb") as output:
                size = int(response.headers.get("Content-Length", 0))
                last = monotonic()
                while chunk := response.read(1024 * 1024):
                    output.write(chunk)
                    if size and monotonic() - last >= 1:
                        stage(f"{label} ({output.tell() / size:.0%})")
                        last = monotonic()
            if sha256(archive) != digest:
                raise ValueError(f"Digest mismatch for CUDA {name}")
            with tarfile.open(archive) as release:
                release.extractall(work, filter="data")
            for part in ("bin", "include", "lib", "nvvm"):
                if (work / prefix / part).is_dir():
                    shutil.copytree(work / prefix / part, toolkit / part, dirs_exist_ok=True, symlinks=True)
        toolkit.rename(destination)


def check_cuda():
    import torch

    if not torch.cuda.is_available():
        raise RuntimeError("Stackroom needs a CUDA-capable NVIDIA GPU and a working host driver.")
    major, minor = torch.cuda.get_device_capability()
    os.environ.setdefault("TORCH_CUDA_ARCH_LIST", f"{major}.{minor}")


def install_python(runtime):
    if not shutil.which("uv"):
        raise RuntimeError("Install uv on the Stackroom host to set up the pinned CUDA Python environment.")
    stage("Installing the pinned CUDA Python environment")
    python = runtime.managed_python
    runtime.pending_python.parent.mkdir(parents=True, exist_ok=True)
    runtime.pending_python.touch()
    if not python.is_file():
        subprocess.run(["uv", "venv", "--python", "3.11.9", str(python.parent.parent)], check=True)
    subprocess.run(["uv", "pip", "sync", "--python", str(python),
                    str(Path(__file__).with_name("requirements-linux-cu124.txt"))], check=True)
    runtime.pending_python.unlink()


def bootstrap(runtime):
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise RuntimeError("Automatic splat setup requires a Linux x86-64 CUDA host.")
    if runtime.pending_python.exists() or (runtime.managed and runtime.missing()):
        install_python(runtime)
    if not runtime.python.is_file():
        raise FileNotFoundError(f"The configured CUDA Python executable is missing: {runtime.python}")

    command = [str(runtime.python), str(Path(__file__).resolve()), str(runtime.archive),
               "--python", str(runtime.python)]
    env = runtime.environment()
    stage("Checking the NVIDIA CUDA driver")
    probe = subprocess.run([*command, "--probe"], env=env)
    if probe.returncode == 127 and not runtime.managed and not runtime.managed_python.is_file():
        # A configured launcher may provide driver libraries and delegate to
        # the archive's managed Python. Keep it in use after repairing its target.
        install_python(runtime)
        stage("Rechecking the NVIDIA CUDA driver")
        probe = subprocess.run([*command, "--probe"], env=env)
    if probe.returncode:
        raise RuntimeError(
            f"The CUDA Python probe failed (exit {probe.returncode}). See the job log for the launcher or driver error."
        )
    if runtime.missing() or runtime.pending_models.exists():
        runtime.pending_models.parent.mkdir(parents=True, exist_ok=True)
        runtime.pending_models.touch()
        env.pop("HF_HUB_OFFLINE", None)
        subprocess.run([*command, "--models"], env=env, check=True)
        runtime.pending_models.unlink()
    if not runtime.environment().get("BOKEHFORGE_GSPLAT_EXTENSION"):
        if not runtime.cuda_home():
            runtime.toolkit.parent.mkdir(parents=True, exist_ok=True)
            install_toolkit(runtime.toolkit)
        stage("Preparing the gsplat CUDA extension")
        compile_command = [*command, "--compile"]
        env = {**runtime.environment(), "VERBOSE": "1", "NINJA_STATUS": "[%f/%t] "}
        with subprocess.Popen(compile_command, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True) as process:
            for line in process.stdout:
                if progress := re.match(r"\[(\d+/\d+)\] ", line):
                    stage(f"Compiling the gsplat CUDA extension ({progress.group(1)})")
                print(line, end="", flush=True)
            if code := process.wait():
                raise subprocess.CalledProcessError(code, compile_command)


def compile_extension(runtime):
    check_cuda()
    destination = runtime.prepared_extension
    destination.parent.mkdir(parents=True, exist_ok=True)
    # An interrupted build can leave a PyTorch lock. Keep each attempt isolated.
    with TemporaryDirectory(prefix=".building-", dir=destination.parent) as build:
        os.environ["TORCH_EXTENSIONS_DIR"] = build
        from gsplat.cuda._backend import _C

        if _C is None:
            raise RuntimeError("The gsplat CUDA extension could not be loaded.")
        Path(_C.__file__).replace(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--python", type=Path)
    modes = parser.add_mutually_exclusive_group()
    for mode in ("models", "probe", "compile"):
        modes.add_argument(f"--{mode}", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    runtime = ModelRuntime(args.archive, archive=args.archive, python=args.python)
    if args.models:
        prepare(runtime)
    elif args.probe:
        check_cuda()
    elif args.compile:
        compile_extension(runtime)
    else:
        bootstrap(runtime)


if __name__ == "__main__":
    main()
