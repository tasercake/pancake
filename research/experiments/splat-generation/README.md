# Stackroom splat model setup

Stackroom launches the learned models in an isolated Python 3.11 environment.
The tested Linux environment uses PyTorch 2.6.0 with CUDA 12.4 and a CUDA 12.5
toolkit for building the gsplat 1.5.2 extension. The CUDA device and toolkit
come from the server environment. Set `CUDA_HOME` for a toolkit outside the
default toolchain paths. The tested configurations used a 24 GB RTX 3090.

Use an existing pinned macro-splat archive, or prepare one on a volume with
room for the checkpoints and outputs. These commands run from the repository
root. Select one or more models for download. Add `iris` to enable generating
conditioning images from text for TripoSplat and Idol.

```sh
archive=/path/to/splat-models
model_env="$archive/macro-splats/dependencies/model-env"
uv venv --python 3.11 "$model_env"
uv pip sync --python "$model_env/bin/python" \
  --extra-index-url https://download.pytorch.org/whl/cu124 \
  --find-links https://data.pyg.org/whl/torch-2.6.0+cu124.html \
  --find-links https://nvidia-kaolin.s3.us-east-2.amazonaws.com/torch-2.6.0_cu124.html \
  research/experiments/splat-generation/requirements-linux-cu124.txt
"$model_env/bin/python" research/experiments/splat-generation/prepare_models.py \
  "$archive" flashworld trellis vist3a triposplat idol iris
uv run --project bokehforge --frozen bokehforge review --splat-model-archive "$archive"
```

The download helper pins Git commits and model snapshots. The generator
reads the snapshots offline and records the exact sampler settings and PLY
hash for each asset. The first FlashWorld run can compile gsplat. Use
`BOKEHFORGE_GSPLAT_EXTENSION` to supply a trusted extension built for the
same Python, PyTorch, CUDA and gsplat versions.

FlashWorld's 24 views over an 18° arc produced the highest-scoring designated
photographic views in the original macro comparison. For assets meant to
orbit, Stackroom defaults to a spherical camera sweep with exact +90° and
−90° views and a calibrated subject volume. Turn off **Spherical orbit** and
set the elevation limit to 32° for the previous raised orbit. Use an 18° arc
with a photographic prompt for the narrow capture. The beetle preset starts at seed 73.
TripoSplat and Idol default to the shared BiRefNet, DINOv3 and FLUX.2
conditioning, 50 steps, guidance 3 and flow shift 3. The 262,144-splat Idol
default scored higher than the tested 1,048,576-splat beetle. Calibrated
reconstruction defaults to four views, with a separate recipe for combining a
mesh backing with the lower-opacity, surface-aligned splats.

The tested methods and their conditioning contracts come from the upstream
projects. [FlashWorld](https://github.com/imlixinyang/FlashWorld),
[TRELLIS](https://github.com/microsoft/TRELLIS),
[VIST3A](https://github.com/gohyojun15/VIST3A),
[Iris](https://github.com/speridlabs/iris-3b),
[TripoSplat](https://github.com/VAST-AI-Research/TripoSplat),
[Idol](https://speridlabs.com/research/idol).
