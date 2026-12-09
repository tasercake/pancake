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

## Generate with Bokehforge Synth

Install Blender 4.5 or later with Cycles and run these commands from the BokehForge project directory. Pass `--blender /path/to/blender` if the executable is outside your path.

```sh
uv run --frozen bokehforge synth generate
uv run --frozen bokehforge synth generate --seed 42 --count 10 --width 480 --max-frames 5
uv run --frozen bokehforge review --dataset synth
```

The generator revision and seed determine the scene type. Separate seed-derived draws vary anatomy, placement, materials, lighting, and capture settings. Omit `--seed` to allocate fresh seeds in the data root. `--count` uses consecutive seeds. The command prints its starting seed so you can resume an interrupted run explicitly. Use the same revision, asset cache, render settings, and renderer build for faithful replay.

Each seed builds one scene and renders its planned exposures and independent reference. Cycles retains scene data across the sweep. The command publishes each finished stack separately, and a replay of the same request reuses completed stacks and finished exposures. Each published stack includes its resolved `generation-request.json`.

### Scene types

| Subject | Geometry and capture |
| --- | --- |
| Botany | Imported plants and authored field flora with thin petals, separate reproductive structures, and veined foliage |
| Fungi | Varied fruiting body forms on a grooved, moss-covered host log with scanned bark and seeded wetness |
| Arthropods | Flies, wasps, beetles, spiders, and other scans staged on shaped leaves, weathered wood, or specimen boards |
| Extreme macro | Micro-CT fruit-fly head with separate corneal lenslets and setae, or a butterfly wing with tapered cover scales over a second layer of ground scales, chitin ridges, and angle-dependent color |

The other scene types cover outdoor scenes, interiors, tabletop, studio products, workshops, textiles, electronics, jewelry, feathers, and still-life macro. Their catalog snapshots also live under the shared `--asset-cache`. [Poly Haven technical standards](https://docs.polyhaven.com/technical-standards/textures)

### Asset packs and the cache

The macro scene types use the [Bokehforge Synth asset manifests](../src/bokehforge/data/asset_packs/). These record each source and license, its scene roles, and its file pins or authored geometry parameters. A generation request installs only its selected source files and runs the declared preparation when needed. The published request records the selected pack identity, source hashes, and cache-relative paths for its packed assets.

Automatic generation draws from every compatible source. Macro seeds can choose photographic depth reliefs, authored specimens and materials, models from the photographic catalog, or a captured splat. The first scene that selects an asset downloads and verifies its files in the asset cache. A complete catalog requires Blender 5.3 or later for Cycles' splat renderer. The cluster fly archive and its extracted file together use about 1.9 GB.

Photographic reliefs reconstruct a surface from a licensed photograph and its estimated depth. The source provides the surface radiance, and a prepared background fills areas revealed by the new view. Cycles renders the new view and focus sweep with directional light. High-resolution requests retain the available source detail. The depth pass describes the reconstructed geometry at an assumed metric scale recorded in the manifest. For a controlled comparison, use `--macro-source authored` or pass a [capture ID](../src/bokehforge/data/asset_packs/photographic-macro-scenes.json) in its scene family.

Point `--asset-cache` at the same directory across data roots and worktrees to share originals and prepared results. Near supports use native 4K material sets and their pinned 8K albedo variants when available for captures at least 1920 pixels wide. Distant ground can use 2K sets in smaller renders. Metric fine relief adds authored surface detail below the scan's sample spacing. Imported specimen atlases retain their native resolution and lineage.

Photographed HDRIs provide visible surroundings and ambient light. The nature scenes draw from pinned meadow, woodland, and studio probes. The capture separately meters the visible background and the illumination so a small sun or lamp can retain its highlight without overwhelming the subject exposure. Macro views soften the distant photograph to avoid visible panorama pixels. Geometry such as foliage, a specimen support, or a room wall can occupy the view in front of the HDRI.

The mounted arthropod pack uses original textured DISC3D meshes and atlases where the publisher provides them. Some original scans are several hundred megabytes. Calibrated mounts can carry anatomical aim points, foot contacts, and material regions for transmitting wings or reconstructed surface hairs. The camera fits the projected silhouette at macro scale. [DISC3D data portal](https://data.disc3d.org/)

The [Synth portfolio comparison](../../research/experiments/synth-portfolio/README.md) measures the appearance of a fixed panel of rendered scenes against macro photographs during development.

### Capture and reference

The default width is **3840 pixels**. Photographic reconstructions use the capture's aspect ratio and authored scenes use 16:9. Use `--width` and `--height` to set explicit dimensions. `--samples` controls the Cycles focal-frame sample ceiling. The default Cycles device selects an available GPU or falls back to CPU. `--device cpu` uses CPU and `--device gpu` requires a Cycles GPU.

The seed chooses a view and magnification around a feature such as a flower's reproductive structures, a fungus's fertile face, or an insect's eye. Context views can use lower magnification to show the complete subject or its surroundings. The receipt records the magnification, physical focal length, nominal f-number, and width of the object field.

The sweep spans the subject geometry inside the camera framing, with a margin for defocus and rail motion in macro scenes. Fixed-camera profiles sample in diopters. Macro rails sample in axial distance with the lens held fixed. The rail can introduce a small seeded cross-axis displacement, recorded in the capture metadata. The sampling tolerance uses detector pitch and an aperture-dependent optical resolution scale. Dense subjects may require dozens of exposures or more. `--max-frames` explicitly sparsifies the same bracket and records both the planned and rendered counts. [Cycles camera implementation](https://github.com/blender/blender/blob/main/intern/cycles/kernel/camera/camera.h)

Each focal frame is a half-float linear RGB EXR. The full-float Cycles reference is a direct central-view render with geometric defocus disabled. Both use the same pixel filter. The authored captures approximate the working aperture's diffraction core. The photographic reconstructions use a small fixed sensor footprint to preserve the optical detail in the capture. The declared subject determines the sweep coverage, while the reference also includes the surrounding scene at that view.

The float32 `depth.npy` sidecar records first-hit camera-axis depth in metres and uses infinity where rays miss. It aligns with the reference. The camera and focus metadata are in the Synth dataset manifest and Stackroom catalog. Cycles uses geometric optics with approximate tissue and thin-film materials.

### Bokehforge Synth asset credits

- The expanded arthropod pool uses DiNArDa and DISC3D scans, selected CC0 and CC BY specimens, and scans from Taylor and Reader's NERC EIDC collection. Contains data supplied by UK Centre for Ecology & Hydrology. The packed records carry the individual source and credits. [DISC3D](https://data.disc3d.org/), [Taylor and Reader's insect photogrammetry](https://catalogue.ceh.ac.uk/documents/05169766-7355-4c3c-8ade-091db0583f9d)
- The macro habitat pool includes Poly Haven color, normal, roughness, and relief maps and HDRIs under CC0. [Poly Haven license](https://polyhaven.com/license)
- The two mounted insect scans are from DiNArDa and DISC3D under CC0. BokehForge restores metric scale and removes a detached scan fragment from the housefly. [Housefly](https://sketchfab.com/models/157900941156422fbd9dcdfc38a3be19), [Grasshopper](https://sketchfab.com/models/c6477f41cdea42e89acd2b9352562c42)
- The fruit-fly geometry is from the NeuroMechFly project under Apache-2.0. The generator applies the upstream body-part transforms and adds optical surfaces. [NeuroMechFly meshes and license](https://github.com/NeLy-EPFL/NeuroMechFly/tree/6fdc6212bcf5b71fcd47bca119876c92092c2cd6)
- The host log uses ambientCG Bark 015 under CC0. [Measured bark material](https://ambientcg.com/a/Bark015), [ambientCG license](https://docs.ambientcg.com/license/)
- The authored wing scales and fly facets draw on measured geometry and optics. [Wing-scale structure and spectra](https://doi.org/10.5061/dryad.bnzs7h4js), [Nano-CT of butterfly scales](https://doi.org/10.1038/s41467-025-62010-7), [Fly facet optics](https://doi.org/10.1007/s00359-003-0390-6)
- Butterfly scales use a deterministically prepared cuticle relief atlas and color derived from reflectance spectra from the CC BY 4.0 nano-CT dataset. [Butterfly scale tomography and spectra](https://doi.org/10.5281/zenodo.12703866)
- Feather vanes use color from scanned US Fish and Wildlife Service specimens. The king oyster mushroom uses geometry and its native color atlas from Artec 3D's OBJ archive under CC BY 3.0. [Feather Atlas methodology](https://www.fws.gov/lab/featheratlas/about-method.html), [Artec king oyster scan](https://www.artec3d.com/3d-models/mushroom-pleurotus-eryngii)
- The `bittel-cluster-fly` capture uses Dany Bittel's CC BY 4.0 reconstruction from 111 focal stacks. [Macro Splats](https://danybittel.ch/macro.html)
- Photographic relief assets use licensed photographs with the credits in their manifests. A pinned Apache-2.0 Depth Anything V2 Small checkpoint estimates the relative depth used to build the meshes. [Depth Anything V2 model card](https://huggingface.co/depth-anything/Depth-Anything-V2-Small-hf)

## Read data from Python

Add BokehForge to your Python 3.12 environment as a local project or wheel dependency. `load_dataset` accepts a dataset ID, a list of IDs, or `DATASET_ALL` for all downloadable datasets and any generated data present locally. It uses the shared data directory and downloads missing public data on the first call. Use `download=False` to require local data. Use `load_dataset(DATASET_SYNTH)` to open local Bokehforge Synth stacks after running `bokehforge synth generate`. Catalog verification and indexing happen when the function opens the data. Pixel decoding happens when you iterate.

```python
from bokehforge import DATASET_SYNTH, load_dataset

stacks = load_dataset(DATASET_SYNTH)
```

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

Both views return full-resolution float32 HWC RGB NumPy arrays by default. Their frame payloads are tuples. Set `output="tiff"` on a view or on `catalog.decode` for canonical TIFF bytes. The loader omits fully opaque alpha channels and returns other source alpha separately. Fusion pairs come from scenes with exactly one reference. Windows advance by one frame when `stride` is omitted.

Catalog construction verifies native hashes, hashes optical archive members, and counts TIFF pages. Reuse the catalog across views to pay that cost once. It reads native files and archives directly, and decodes only the frames you request. Pass `lock=` to read source pins from a snapshot, `config=` to select a different source configuration, or `datasets=` to select specific configured downloads. Inspect `catalog.quarantine` for layout exclusions. Pixel decode failures surface when the affected frame is read, and each window or pair checks its focal dimensions.

For PyTorch, `DataLoader(windows, batch_size=4)` collates equal-shaped arrays by frame position. Use `collate_fn=list` for mixed resolutions or alpha layouts. Use `multiprocessing_context="spawn"` when decoding camera RAW in worker subprocesses. Keep batches and prefetching small for large frames.

## Color and provenance

Decoded RGB pixels use linear sRGB at native resolution. The decoder uses declared transfer functions and records its explicit sRGB assumption for undocumented inputs. It transforms embedded ICC profiles through LittleCMS and develops camera RAW with LibRaw, camera white balance, linear output, and AHD demosaicing. Float input headroom and negative values are preserved. TIFF encoding uses lossless DEFLATE compression and omits wall-clock timestamps.

Frame provenance records native identity, page, source hashes, color or RAW decode metadata, and the conversion recipe hash. TIFF results include an output SHA-256. Existing all-focus images, depth maps, scale bars, and published outputs retain their source roles. Recipe metadata records the decoder and loader code hashes, package versions, and runtime. TIFF byte reproducibility is verified on the pinned runtime and platform.

Leakage groups join exact source and reference byte overlaps and known specimen families across the selected corpus. Scene metadata retains known source partition and reference semantics for downstream evaluation.

## Dataset sources

| ID | Source | Selected data | Download size |
|---|---|---|---:|
| D29 | [InfinigenDefocus](https://huggingface.co/datasets/venkatsubra/InfinigenDefocus) | 200 views at f/1.4 and f/4, with nine frames per aperture | 9.09 GB |
| D30 | [MicroSplat](https://huggingface.co/datasets/splatmicro/microsplat/tree/main/synthetic_scans) | One 30-frame rail sweep each for almond, pinecone, and rock | ~180 MB |
| D31 | [BokehMe BLB](https://juewenpeng.github.io/BokehMe/) | Three Blender scenes with ten focus positions at the third blur setting | ~185 MB |
| synth | Bokehforge Synth | Seeded photographic scenes and focal sweeps rendered locally with `bokehforge synth generate` | Varies |

D29 exposes 400 stacks from the native archive. Each stack runs from 0.8 m to 8.0 m and has an all-in-focus RGB reference. Frame metadata records the f-number and focus distance, and views from the same scene seed share a leakage group.

MicroSplat and BLB include a rendered sharp reference per stack. MicroSplat uses the sharp render at rail pose 15.
