# Reproducible evaluation datasets

## Download verified originals

Run from the `bokehforge/` project directory. The project pins Python 3.12.12 and dependency wheel hashes. The default command downloads InfinigenDefocus (D29), about 9.09 GB in native files.

```sh
uv sync --frozen
uv run --frozen bokehforge data download
```

Repeat `--dataset` to select individual configured sources. Use `--reserve-gib 15` to control the disk reserve. The downloader, benchmark, Stackroom, and `load_dataset` default to one shared per-user data directory.

```sh
uv run --frozen bokehforge data download --dataset D30 --dataset D31
uv run --frozen bokehforge data download --dataset D32
```

| Platform | Default dataset directory |
|---|---|
| Linux | `$XDG_DATA_HOME/pancake/datasets` or `~/.local/share/pancake/datasets` |
| macOS | `~/Library/Application Support/pancake/datasets` |
| Windows | `%LOCALAPPDATA%/pancake/datasets` |

Set `BOKEHFORGE_DATA_ROOT` to an absolute path shared by your shells and worktrees. If you previously downloaded data to a checkout’s `datasets/` directory, point the variable there or move that directory to the new default to reuse the files. A CLI `--root` overrides the environment variable for that invocation. With neither override, a custom source configuration can set `defaults.data_root` relative to its own file.

The [bundled source policy](../src/bokehforge/data/sources.json) specifies which original files to fetch and how to verify them. The writable lock for bundled sources lives at `<data-root>/.bokehforge/sources.lock.json`. For a custom `--config`, the lock defaults to `sources.lock.json` next to that configuration. Pass `--lock` to specify a different file. To resolve custom source revisions without fetching payloads, use `--refresh-lock --resolve-only`. Older entries in the lock and on disk are used only when listed in the active source configuration.

```text
<data-root>/
  raw/Dxx/
    download-manifest.json
    …                          # native files
  .bokehforge/
    logs/download.log
    reports/download-report.json
    probes/
    locks/data.lock
    sources.lock.json          # writable lock for the bundled policy
```

The downloader reports transfer progress and checksum verification in the terminal and saves a local log. It resumes partial HTTP transfers, verifies checksums before reusing files, and publishes verified downloads atomically. Reports distinguish completed, disabled, unavailable, and incomplete sources. A disabled source is an intentional skip. An unavailable or incomplete selected source causes exit code 2. Completed datasets are usable from their download manifests.

## Generate procedural stacks

Install Blender with Cycles and run `data generate` from the BokehForge project. Pass `--blender /path/to/blender` if the executable is outside your path.

```sh
uv run --frozen bokehforge data generate
uv run --frozen bokehforge data generate --seed 42 --count 100 --width 1280
uv run --frozen bokehforge review --dataset procedural
```

Each seed samples a subject and arranges compatible scanned props around it, then chooses the support material, lighting, and camera. The seven contexts span outdoor scenes, furnished interiors, tabletop food, studio products, botany, axial macro, and workshops. Restrict the draw with repeatable `--scenario` arguments. `--count` renders consecutive seeds, so a scene can be regenerated on its own with its seed and the same options.

The generator caches Poly Haven models, PBR maps, and photographed HDR panoramas in the data folder on the first run. Use `--asset-cache` to share the cache across data roots. Blender selects an available Cycles GPU by default. Select `--device cpu` for CPU-only rendering or `--device gpu` to require a GPU. Use `--samples`, `--width`, and `--max-frames` to control render cost.

Cycles samples the camera aperture at each focus setting and renders an all-in-focus reference at the middle pose. Actual scene depths determine the bracket. In a rail sweep the lens focus stays fixed and the camera moves along its optical axis. The rail bracket follows the visible specimen. The catalog stores the lens, sensor, aperture, focus distances, rail positions, and asset choices. Completed sweeps use half-float linear EXRs under `raw/procedural`. The loader exposes float32 arrays and optional canonical TIFF bytes. Completed scenes are reusable when you resume a batch.

### Curate an evaluation set

1. Draw more seeds than you need. Cover each context and both capture modes, and sample across focal lengths, apertures, and depth ranges. Include hard cases such as fine foliage, glossy surfaces, and near objects against distant backgrounds.
2. Check the sharp reference and near, middle, and far inputs in Stackroom. Keep deliberate detail crops and varied lighting. Drop cases with obscured subjects, implausible placement, or focus sweeps that miss important features.
3. Record the chosen seeds and render settings. If you split the set for training and testing, keep renders of the same subject scan together. Use D29 and the real ZEDD captures alongside the generated set when reporting transfer to photographic stacks.

### Design basis

Infinigen and ProcTHOR demonstrate how geometric and semantic placement constraints produce varied, coherent scenes. We use support and clearance constraints with a library of scanned assets. Infinigen's published optimized examples include several minutes of geometry generation per full outdoor scene on one CPU, so the pilot reuses meshes and textures and spends render time on the focal sweep. [Infinigen Nature](https://arxiv.org/abs/2306.09310), [Infinigen Indoors](https://arxiv.org/abs/2406.11824), [Infinigen performance](https://infinigen.cs.princeton.edu/docs/latest/OptimizedImplementations.html), [ProcTHOR](https://arxiv.org/abs/2206.06994)

Poly Haven supplies photographed PBR materials and HDR panoramas for relighting. BlenderProc demonstrates configurable Blender-based scene assembly and rendering, and Infinigen Defocus shows how to produce matched physically rendered focal frames and a sharp target. BokehForge uses Cycles persistent render data to reuse geometry across each sweep. [Poly Haven standards](https://docs.polyhaven.com/technical-standards/textures), [BlenderProc2](https://joss.theoj.org/papers/10.21105/joss.04901), [Infinigen Defocus](https://arxiv.org/html/2603.26658v2#A2), [Cycles performance](https://docs.blender.org/manual/en/latest/render/cycles/render_settings/performance.html)

## Read data from Python

Add BokehForge to your Python 3.12 environment as a local project or wheel dependency. `load_dataset` accepts a dataset ID, a list of IDs, or `DATASET_ALL` for all downloadable datasets and any generated data present locally. It uses the shared data directory and downloads missing public data on the first call. Use `download=False` to require local data. For `load_dataset("procedural")`, run `data generate` first. Catalog verification and indexing happen when the function opens the data. Pixel decoding happens when you iterate.

A sample contains one full ordered focus stack in `sample.frames`, its scene ID in `sample.scene_id`, and its all-in-focus image in `sample.reference` when exactly one reference is available. Use `dataset.batches(batch_size)` for iterable, indexable batches. The last batch may be shorter. The arrays contain native-resolution float32 linear-sRGB pixels.

| Batch method | Result |
|---|---|
| `batch.frames()` | `(B, F, H, W, C)` when focal counts and frame shapes match |
| `batch.references()` | `(B, H, W, C)` when every sample has a reference of the same shape |

The batch methods raise `ValueError` when the corresponding shapes are incompatible. Individual samples remain accessible through iteration or indexing.

### Low-level catalog and sample views

Use `SceneCatalog` to select individual frames, frame windows, or fusion pairs. Pass the downloader’s data root and optionally provide a custom source config.

```python
from bokehforge import FrameWindowDataset, FusionPairDataset, SceneCatalog

catalog = SceneCatalog("/path/to/datasets")
scene = catalog.scene(catalog.scene_ids[0])
frame = catalog.frame(scene.frame_ids[0])
decoded = catalog.decode(frame.id)
windows = FrameWindowDataset(catalog, window_size=8, stride=2, scene_ids=[scene.id])
pairs = FusionPairDataset(catalog, scene_ids=[scene.id], output="tiff")
```

| API | Result |
|---|---|
| `catalog.scene(id)` | Ordered `frame_ids` and `reference_ids`, plus scene metadata and a leakage group |
| `catalog.frame(id)` | Native member path, source SHA-256, page, ordinal, role, and focus metadata when available |
| `catalog.decode(frame_id)` | One frame or reference with `.data`, optional `.alpha`, and `.provenance` |
| `windows[i]` | `scene_id`, `frame_ids`, and consecutive focal `frames` within one scene |
| `pairs[i]` | The same fields for an adjacent focal pair, plus `reference_id` and `reference` |

Both views return full-resolution float32 HWC RGB NumPy arrays by default. Their frame payloads are tuples. Set `output="tiff"` on a view or on `catalog.decode` for canonical TIFF bytes. Payloads with source alpha include a separate alpha field. Fusion pairs come from scenes with exactly one reference. Windows advance by one frame when `stride` is omitted.

Catalog construction verifies native hashes, hashes optical archive members, and counts TIFF pages. Reuse the catalog across views to pay that cost once. It reads native files and archives directly, and decodes only the frames you request. Pass `lock=` to read source pins from a snapshot, `config=` to select a different source configuration, or `datasets=` to select specific configured downloads. Inspect `catalog.quarantine` for layout exclusions. Pixel decode failures surface when the affected frame is read, and each window or pair checks its focal dimensions.

For PyTorch, `DataLoader(windows, batch_size=4)` collates equal-shaped arrays by frame position. Use `collate_fn=list` for mixed resolutions or alpha layouts. Use `multiprocessing_context="spawn"` when decoding camera RAW in worker subprocesses. Keep batches and prefetching small for large frames.

## Color and provenance

Decoded RGB pixels use linear sRGB at native resolution. The decoder uses declared transfer functions and records its explicit sRGB assumption for undocumented inputs. It transforms embedded ICC profiles through LittleCMS and develops camera RAW with LibRaw, camera white balance, linear output, and AHD demosaicing. Float input headroom and negative values are preserved. TIFF encoding uses lossless DEFLATE compression and omits wall-clock timestamps.

Frame provenance records native identity, page, source hashes, color or RAW decode metadata, and the conversion recipe hash. TIFF results include an output SHA-256. Sources with alpha return it separately. Existing all-focus images, depth maps, scale bars, and published outputs retain their source roles. Recipe metadata records the decoder and loader code hashes, package versions, and runtime. TIFF byte reproducibility is verified on the pinned runtime and platform.

Leakage groups join exact source and reference byte overlaps and known specimen families across the selected corpus. Scene metadata retains known source partition and reference semantics for downstream evaluation.

## Dataset sources

| ID | Source | Selected data | Download size |
|---|---|---|---:|
| D29 | [InfinigenDefocus](https://huggingface.co/datasets/venkatsubra/InfinigenDefocus) | 200 views at f/1.4 and f/4, with nine frames per aperture | 9.09 GB |
| D30 | [MicroSplat](https://huggingface.co/datasets/splatmicro/microsplat/tree/main/synthetic_scans) | One 30-frame rail sweep each for almond, pinecone, and rock | ~180 MB |
| D31 | [BokehMe BLB](https://juewenpeng.github.io/BokehMe/) | Three Blender scenes with ten focus positions at the third blur setting | ~185 MB |
| D32 | [ZEDD](https://huggingface.co/datasets/venkatsubra/ZEDD) | 100 indoor and outdoor photographic scenes at f/1.4 and f/4, with nine frames per aperture | 8.54 GB |
| procedural | `bokehforge data generate` | Seeded photographic scenes and focal sweeps rendered locally | Varies |

D29 exposes 400 stacks from the native archive. Each stack runs from 0.8 m to 8.0 m and has an all-in-focus RGB reference. Frame metadata records the f-number and focus distance, and views from the same scene seed share a leakage group.

MicroSplat and BLB include a rendered sharp reference per stack. MicroSplat uses the sharp render at rail pose 15. ZEDD provides a stopped-down f/16 photograph at the middle focus setting for visual comparison in Stackroom.
