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
    CAPTION_FILES,
    CAPTION_REPO,
    CAPTION_REVISION,
    SANA_REPO,
    SANA_REVISION,
    TRIPO_COMPONENTS,
    TRIPO_MODULES,
    TRIPO_REPO,
    TRIPO_REVISION,
    TRIPO_SOURCE,
    TRIPO_SOURCE_REVISION,
    ModelRuntime,
    sha256,
)


def stage(message):
    print(f"STACKROOM_STAGE {message}", flush=True)


def prepare(runtime):
    from huggingface_hub import snapshot_download

    stage("Downloading SANA Sprint")
    snapshot_download(
        SANA_REPO,
        revision=SANA_REVISION,
        local_dir=runtime.photo / "sana",
        token=False,
        allow_patterns=["model_index.json", "*.json", "*.model", "*.safetensors", "LICENSE*"],
    )
    stage("Downloading the local specimen-description model")
    snapshot_download(
        CAPTION_REPO,
        revision=CAPTION_REVISION,
        local_dir=runtime.photo / "caption",
        token=False,
        allow_patterns=list(CAPTION_FILES),
    )
    stage("Downloading TripoSplat")
    weights = runtime.shape / "weights"
    snapshot_download(
        TRIPO_REPO,
        revision=TRIPO_REVISION,
        local_dir=weights,
        token=False,
        allow_patterns=[*TRIPO_COMPONENTS, "LICENSE*"],
    )
    stage("Verifying TripoSplat weights")
    for name, expected in TRIPO_COMPONENTS.items():
        if sha256(weights / name) != expected:
            raise ValueError(f"Digest mismatch for {name}")
    stage("Installing TripoSplat inference code")
    code = runtime.shape / "code"
    code.mkdir(exist_ok=True)
    with TemporaryDirectory(dir=code) as staging:
        for name, expected in TRIPO_MODULES.items():
            destination = code / name
            if destination.is_file() and sha256(destination) == expected:
                continue
            url = f"https://raw.githubusercontent.com/{TRIPO_SOURCE}/{TRIPO_SOURCE_REVISION}/{name}"
            pending = Path(staging) / name
            with urlopen(url, timeout=60) as response:
                pending.write_bytes(response.read())
            if sha256(pending) != expected:
                raise ValueError(f"Digest mismatch for {name}")
            pending.replace(destination)
    if missing := runtime.missing():
        raise FileNotFoundError(f"The pinned runtime is incomplete. Missing {missing[0]}")
    print(f"Prepared the prompt-to-splat models at {runtime.archive}")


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
        # Hub uses tqdm for both HTTP and Xet byte callbacks. Enable these even on
        # the job pipe and terminate the stage before any terminal cursor escapes.
        env.update(TQDM_POSITION="-1", TQDM_MININTERVAL="1",
                   TQDM_BAR_FORMAT="STACKROOM_STAGE {desc} ({n_fmt}/{total_fmt}{unit})\n")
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
