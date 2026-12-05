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
uv run --frozen bokehforge data generate --scenario insects --scenario jewelry --seed 42 --count 10 --width 480
uv run --frozen bokehforge review --dataset procedural
```

Each seed selects a subject, compatible props, support, material, lighting, and camera. Contexts cover outdoor scenes, interiors, tabletop food, studio products, flowers and foliage, workshops, insects, fungi, textiles, electronics, jewelry, and feathers. Repeat `--scenario` to restrict the draw. `--count` renders consecutive seeds, so a scene can be regenerated on its own with the same seed, asset cache, and options.

Blender reuses render data across the focal frames of each scene. The command starts a fresh process for each seed, releasing the previous scene's geometry and textures, and publishes each completed stack as it goes. Rerun the same command to resume an interrupted batch.

The generator queries Poly Haven catalogs for models and materials that fit the scene, then downloads the chosen assets and HDR panoramas. It also fetches selected models from Objaverse and DISC3D. Textiles include scanned fabric with modeled folds and stitches. Feather variants include geometry for the shaft, barbs, and fine filaments. Use `--asset-cache` to share assets and the catalog snapshots across data roots.

At 4K, selected shell, rock, laptop, and fabric assets use native 8K maps where available. Selected fungal and beetle scans keep their mapped pigment and use tiled microrelief. Each mushroom cap mask follows its source UVs so the stem and gills keep their own surface finish.

Renders default to **3840 × 2160**. Set `--width 480` for a 480 × 270 preview, or set `--height` to choose another aspect ratio. Blender selects an available Cycles GPU. Use `--device cpu` to render on CPU or `--device gpu` to require a GPU. `--samples` sets the focal-frame sample ceiling.

Cycles renders a sharp reference with depth of field and motion blur disabled. Its full-resolution camera-space Z pass records the first visible surface at each pixel. Each seed draws 2–150 focal slices, with 15 the most probable count. The sweep brackets the nearest and farthest visible depths and adds distant focus when the HDRI is visible. The generator can choose a smaller sensor and an equivalent focal length to preserve framing, then stop down enough to keep modeled defocus within one output pixel across the full bracket. `--max-frames` lowers the upper bound on the draw.

Every focal frame uses the same camera position, orientation, focal length, sensor, and aperture. The lens's focus distance changes across the focal frames. The catalog stores lens and sensor settings, depth range, aperture, focus distances, and asset sources. Each scene stores half-float linear RGB EXRs and a float32 `depth.npy` sidecar under `raw/procedural`. Its pixels align with the reference and sky is represented as infinity. Stackroom and the streaming loader read the completed frames and reference. Repeating the command reuses complete scenes with matching sweep settings and regenerates requested scenes captured with earlier sweep pipelines.

### Curate an evaluation set

1. Draw more seeds than you need. Cover each context and sample across focal lengths, apertures, and depth ranges. Include hard cases such as fine foliage, glossy surfaces, and near objects against distant backgrounds.
2. Check the sharp reference and near, middle, and far inputs in Stackroom. Keep deliberate detail crops and varied lighting. Drop cases with obscured subjects, implausible placement, or focus sweeps that miss important features.
3. Record the chosen seeds and render settings. If you split the set for training and testing, keep renders of the same subject scan together. Use D29 and the real ZEDD captures alongside the generated set when reporting transfer to photographic stacks.

### Design basis

Infinigen and ProcTHOR demonstrate how geometric and semantic placement constraints produce varied, coherent scenes. We use support and clearance constraints with a library of scanned assets. Infinigen's published optimized examples include several minutes of geometry generation per full outdoor scene on one CPU, so the pilot reuses meshes and textures and spends render time on the focal sweep. [Infinigen Nature](https://arxiv.org/abs/2306.09310), [Infinigen Indoors](https://arxiv.org/abs/2406.11824), [Infinigen performance](https://infinigen.cs.princeton.edu/docs/latest/OptimizedImplementations.html), [ProcTHOR](https://arxiv.org/abs/2206.06994)

Poly Haven supplies photographed PBR maps and HDR panoramas. Objaverse and DISC3D provide specimen and jewelry geometry. Infinigen Defocus shows how to render focal frames and a matching sharp target. The sweep planner uses the perspective aperture and focal-plane geometry implemented in Cycles. [Poly Haven standards](https://docs.polyhaven.com/technical-standards/textures), [Objaverse](https://objaverse.allenai.org/docs/objaverse-1.0/), [DISC3D](https://data.disc3d.org/), [Infinigen Defocus](https://arxiv.org/html/2603.26658v2#A2), [Cycles camera implementation](https://github.com/blender/blender/blob/main/intern/cycles/kernel/camera/camera.h)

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
