# Stackroom splat model setup

The first click on **Generate** queues the prompt and prepares the missing
runtime and model files. Follow the setup stages in the job list or open its
log for details. After setup, the queued prompt runs automatically. Later jobs
reuse the installed files and compiled CUDA extension.

Use a Linux x86-64 host with a CUDA-capable NVIDIA GPU, a working NVIDIA driver,
a C++ compiler, Git, and uv. Initial setup needs internet access and disk space
for the models. Stackroom installs the pinned Python 3.11.9 environment with
PyTorch 2.6.0 and CUDA 12.4 runtime libraries. When gsplat needs compiling,
Stackroom installs the CUDA 12.5.1 build components locally. Set `CUDA_HOME`
to use an existing toolkit. By default, the installation lives under
`models/` in the Stackroom splat store.

Use `--splat-model-archive` to use a different archive directory or a previously
installed archive. Use `--splat-model-python` for an existing CUDA Python
environment. An explicit environment needs the pinned Python packages.

To prepare an archive ahead of time, run from the repository root:

```sh
archive=/path/to/splat-models
uv run --project bokehforge --frozen python research/experiments/splat-generation/prepare_models.py "$archive"
uv run --project bokehforge --frozen bokehforge review --splat-model-archive "$archive"
```

Stackroom uses SANA Sprint to generate a studio photograph locally. TripoSplat
infers a 3D Gaussian representation from it. Surface normals determine the
direction of a broad reflection lobe, and the worker refines color where the
registered photograph agrees with the rendered surface. The export is a
standalone degree-two PLY in metres with Z up. Its receipt records the seed,
model revisions, effective settings, and PLY digest.

The pinned TripoSplat inference code and model weights use the MIT license.
[Upstream license](https://github.com/VAST-AI-Research/TripoSplat/blob/d8db9e018b413dd9c4a9fe22463781bf98e8e68d/LICENSE).
