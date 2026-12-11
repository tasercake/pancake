# Stackroom splat model setup

The Stackroom host generates splats offline with SANA Sprint, BiRefNet,
Zero123++ v1.2, and the 504-pixel ZipSplat model. It reconstructs directional
Gaussians from six posed views and fits their color with geometry held fixed.
The export is a standalone Z-up PLY in metres. The generation receipt records
the seed, model revisions, effective settings, and PLY digest.

Use a Linux host with an NVIDIA CUDA GPU. The tested setup used a 24 GB RTX
3090, Python 3.11.9, PyTorch 2.6.0 with CUDA 12.4, and a CUDA 12.5 toolkit
for compiling the gsplat 1.5.2 extension. Set `CUDA_HOME` if the toolkit is
installed outside the default search paths.

Run these commands from the repository root. Choose an archive directory on a
volume with space for the models, or point Stackroom at an existing archive
with the pinned checkpoints.

```sh
archive=/path/to/splat-models
model_env="$archive/macro-splats/dependencies/model-env"
uv venv --python 3.11.9 "$model_env"
uv pip sync --python "$model_env/bin/python" \
  research/experiments/splat-generation/requirements-linux-cu124.txt
"$model_env/bin/python" research/experiments/splat-generation/prepare_models.py "$archive"
uv run --project bokehforge --frozen bokehforge review --splat-model-archive "$archive"
```

The setup script downloads the pinned models and installs the prompt's
subject parser. The first generation may compile gsplat. Use
`BOKEHFORGE_GSPLAT_EXTENSION` to supply a trusted extension built for the
same Python, PyTorch, CUDA, and gsplat versions.

The Zero123++ model weights use CC BY-NC 4.0. [Upstream license](https://github.com/SUDO-AI-3D/zero123plus/blob/7d0315c31be6eb906b34cf07d91310f8e12e9b95/README.md#license).
