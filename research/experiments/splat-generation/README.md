# Stackroom splat model setup

The first click on **Generate** queues the prompt and prepares the missing
runtime and model files. Follow the setup stages in the job list or open its
log for details. After setup, the queued prompt runs automatically. Later jobs
reuse the installed files and compiled CUDA extension.

Use a Linux x86-64 host with a CUDA-capable NVIDIA GPU, a working NVIDIA driver,
a C++ compiler and Git. Initial setup needs internet access and disk space
for the models. Stackroom uses the host's uv or downloads a verified local copy.
It installs the pinned Python 3.11.9 environment with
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

Stackroom expands the prompt into a visual specimen description using the local
Qwen3 language model packaged with FLUX.2 klein. SANA Sprint generates a studio
photograph from the prompt and description. TripoSplat
infers a 3D Gaussian representation from it. Surface normals determine the
direction of a broad reflection lobe, and the worker refines color where the
registered photograph agrees with the rendered surface. The export is a
standalone degree-two PLY in metres with Z up. Its receipt records the seed,
model revisions, effective settings, and PLY digest.

The pinned TripoSplat inference code and model weights use the MIT license.
[Upstream license](https://github.com/VAST-AI-Research/TripoSplat/blob/d8db9e018b413dd9c4a9fe22463781bf98e8e68d/LICENSE).

## Reproduce the ten-case macro benchmark

From the repository root, run the installed generator once on each fixed prompt
and seed. Use a new output directory for each trial.

```sh
uv run --project bokehforge --frozen python research/experiments/splat-generation/macro_batch.py \
  --store /path/to/stackroom-splat-store artifacts/macro-trial
```

The audit checks each PLY against its recorded prompt, seed, output hash,
Gaussian count, and degree-two color coefficients before grading.

```sh
uv run --project bokehforge --frozen python research/experiments/splat-generation/audit_macro_batch.py artifacts/macro-trial
```

Each numbered directory contains one standalone `source.ply`, its receipt,
and the calibrated review cameras. The runner stops on a generation failure.
Give an independent grader the [asset rubric](../../../bokehforge/docs/research/synth-asset-grading.md)
and ten PLY paths in numeric order, each paired with its original prompt
from [the fixed cases](macro-cases.json). Keep trial names out of the paths.
Run [review.py](review.py) separately for each pair, passing one PLY
and its required `--prompt`. Track each packet directory by input position.
Each packet includes the full spiral, 64 views and two close-ups. The
grader adapts inspection depth using that evidence and assesses every
direction, including the underside.
The grader locks all ten technical assessments, then follows the
[blind trial protocol](../../../bokehforge/docs/research/synth-asset-grading.md#one-blind-trial-per-candidate).
Only the grader that reserves a new trial spawns a fresh nested selector.
It sends the fixed selector instructions and the anonymous directory path
from the index. The selector may use only the image viewer on A–J there.
Concurrent graders wait for the same result. The grader returns ten
[final scores](../../../bokehforge/docs/research/synth-asset-grading.md#final-score)
in input order. Take their minimum only if all ten grades are complete.

For `-1` due to missing technical evidence, obtain that evidence and submit
the same PLY again. Never repeat a failed blind trial. An incomplete
measurement cannot replace the installed generator.

[Fixed prompts and seeds](macro-cases.json) · [Asset grading rubric](../../../bokehforge/docs/research/synth-asset-grading.md) · [Measured results](macro-results.md)
