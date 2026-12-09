# BokehForge

BokehForge downloads verified focus-stacking datasets, generates seeded stacks with Bokehforge Synth, and benchmarks delivered stacks against all-in-focus references. The Rust engine handles alignment, damage measurement, scoring, and Inspection inference. The Python package provides the CLI, NumPy API, dataset loaders, and stacker plug-in interface.

## Install from source

Use Python 3.12, `uv`, Rust 1.100 or later with Cargo, and a C++17-capable toolchain. A matching platform wheel includes the compiled engine.

| Platform | Source build tools |
| --- | --- |
| Linux x86-64 | A C/C++ compiler and linker, such as GCC and binutils |
| macOS 15 or later on Apple Silicon | Xcode Command Line Tools |
| Windows x64 | Rust’s MSVC toolchain, Visual Studio C++ Build Tools, and a Windows SDK |

The source build downloads and statically links the pinned Tracel LLVM 23.1.0-4 bundle for CubeCL. From this directory, install the locked environment, including the Inspection runtime and model conversion dependencies.

```sh
uv sync --frozen
```

BokehForge's first-party code is licensed under the [GNU GPL, version 3 or later](LICENSE).
Keep the matching source and dependency notices with any wheel you distribute.
Inspection models and CUDA runtimes are obtained from their upstream publishers.

The mushroom cap masks are downloaded on demand and adapt the texture atlases of
[Mushroom - Boletus Edulis by DxDen1004](https://sketchfab.com/3d-models/mushroom-boletus-edulis-158cfa9cb5064e2886ebc6270c5c1528)
and [Mushroom by Evan](https://sketchfab.com/3d-models/mushroom-ade09b61de8b4a7d9e850b710d3eb151).
The masks are distributed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).

## Download data

Download InfinigenDefocus (D29) by default. Select MicroSplat or BokehMe BLB with `--dataset`. The loaders provide full-resolution float32 linear-sRGB pixels, optional TIFF bytes, and source provenance.

```sh
uv run --frozen bokehforge data download
```

The downloader, Python library, benchmark, and Stackroom share one per-user dataset directory across installations and Git worktrees. Set `BOKEHFORGE_DATA_ROOT` to reuse an existing directory. See the [data guide](docs/data.md) for platform defaults and custom sources.

## Generate with Bokehforge Synth

Bokehforge Synth uses Blender and Cycles to render one scene per seed. Each stack includes an all-in-focus reference, a depth map, and a generation receipt. Install Blender 5.3 or later for the full asset catalog, then try a small sweep and open it in Stackroom.

```sh
uv run --frozen bokehforge synth generate --seed 42 --width 480 --max-frames 5
uv run --frozen bokehforge review --dataset synth
```

The first run downloads and prepares the selected assets. Full sweeps default to 4K. [Capture settings](docs/data.md#generate-with-bokehforge-synth)

## Benchmark stacks

Run a Python stacker against the downloaded targets or score rendered TIFFs from an external tool. BokehForge automatically selects CUDA, Apple Metal, or CPU. The benchmark prints one reference-fidelity score and saves per-scene diagnostics.

```sh
uv run --frozen bokehforge bench --algorithm mean --output ../artifacts/bench-mean --no-attention
```

Omit `--no-attention` to use the default attention weighting. The first Inspection run downloads and converts the pretrained models. Later runs reuse the verified model cache. [Benchmark setup, stacker contract, and saved-output replay](docs/benchmark.md)

![BokehForge scoring workflow from the reference and stacker images through alignment, damage measurement, and aggregation to the final 0–100 benchmark score.](docs/assets/benchmark-scoring.svg)

## Browse and rate stacks in Stackroom

Stackroom is BokehForge’s local focus stack review app. Launch it from the repository root.

```sh
uv run --project bokehforge --frozen bokehforge review
```

See the [Stackroom guide](docs/review.md) for dataset selection, stacker setup, and rating export.
Open **Gaussian splats** to navigate saved 3D Gaussian assets and queue generation with the research presets. [Splat viewer and generation](docs/review.md#view-and-generate-gaussian-splats)

## Compare image-interest heatmaps

Open the image-interest viewer to compare all-in-focus reference photos and their raw or processed heatmaps.

```sh
uv run --frozen bokehforge heatmaps
```

Open the printed URL, normally `http://127.0.0.1:8765/`. Select the datasets you want to browse and click **Generate heatmaps** if any are missing. The app downloads verified originals as needed and shows progress while it prepares the datasets and generates the maps. To browse Bokehforge Synth references, render stacks first and select **Bokehforge Synth**. Completed galleries are cached under `<data-root>/.bokehforge/heatmaps/` in the [shared BokehForge data directory](docs/data.md). They open automatically on later launches from any worktree.

The viewer generates **Texture & light** maps and a center-only comparison. On a CUDA machine, the **Inspection models** group generates the blend and its component maps. Use `--port` to choose a different port and Ctrl+C to stop the server. [Inspection setup](docs/benchmark.md#install-the-inspection-models)

## Use from Python

Install BokehForge in your Python 3.12 environment from this project directory or a wheel. For example, run `python -m pip install /path/to/focus-stacking/bokehforge`. The package includes the source configuration and file hashes. `load_dataset` downloads missing originals with live progress and decodes scenes as you iterate.

```python
from bokehforge import DATASET_INFINIGEN_DEFOCUS, load_dataset

dataset = load_dataset(DATASET_INFINIGEN_DEFOCUS)
for batch in dataset.batches(8):
    for sample in batch:
        frames, reference = sample.frames, sample.reference
    # Optional NumPy arrays when the shapes match:
    frames, references = batch.frames(), batch.references()
```

Pass a list of dataset constants or `DATASET_ALL` to load multiple built-in sources. Set `download=False` to use only local data. The [data guide](docs/data.md) covers batch shapes and the lower-level catalog and PyTorch-compatible views.

See the [data guide](docs/data.md) for sample fields, color and provenance contracts, and source configuration. Run the project tests with `uv run --frozen pytest`.

Run local CUDA, Metal, and Core ML tests with `uv run --frozen pytest -m hardware_accelerator -v`.
These tests report which accelerators ran and why the others were skipped.
