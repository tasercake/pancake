# Stackroom

Stackroom is BokehForge’s local app for comparing and rating focus stacks. Launch it from the repository root and open one of the HTTP URLs it prints.

```sh
uv run --project bokehforge --frozen bokehforge review
```

Stackroom uses attention-weighted scores by default. The standard install includes the Inspection runtime. Stackroom downloads missing [model files](benchmark.md#install-the-inspection-models) on first use. Start Stackroom with `--no-attention` for the unweighted score.

## Reload during development

From a checkout, run `uv run --project bokehforge --frozen bokehforge review --reload`. Changes to browser assets refresh open tabs. Python edits restart the server at the same address after any active evaluation or download finishes, then connected tabs refresh. The URL restores the current view, and pending rating edits resume from the browser's session storage.

For edits to the TypeScript URL state, first run `npm --prefix bokehforge/web ci`. Stackroom runs the existing frontend build on changes and refreshes when it succeeds. Build errors appear in the terminal.

The server listens on all IPv4 interfaces by default. From another device, open `http://<hostname>:8765` using the server's hostname or its LAN or Tailscale IPv4 address. The Tailscale MagicDNS short name works when it matches the server's hostname. Any device that can reach the port can review images, save ratings, and start downloads or evaluations. Use `--host 127.0.0.1` for access from the host computer only, or bind to a specific interface by giving its IPv4 address.

Stackroom uses the [shared data directory](data.md#download-verified-originals) used by the BokehForge CLI and Python library. Set `BOKEHFORGE_DATA_ROOT` across worktrees or pass `--root /path/to/datasets` for this server. By default, Stackroom indexes the configured datasets that are available locally. Use `--config` for a different source configuration, repeat `--dataset` to select specific configured datasets, or pass `--lock` for a pinned source snapshot.

After [rendering stacks with Bokehforge Synth](data.md#generate-with-bokehforge-synth), select **Bokehforge Synth (synth)** in **Scenes** or launch Stackroom with `bokehforge review --dataset synth`.

When configured data is missing, select **Download dataset** in Stackroom. The meter shows bytes received and estimated time remaining once there is enough transfer history. You can browse and rate existing scenes during the download. As each dataset is verified and indexed, its scenes appear automatically. Stackroom receives catalog, transfer, and stacking updates over its WebSocket connection. When the browser reconnects, it receives the current state. Downloads continue while the browser is closed. Retrying resumes partial files when the provider supports byte ranges. See the [dataset guide](data.md) for manual downloads and local logs.

Open **Scenes** in the command bar to scroll through scene previews and filter by dataset. Select a scene, enter a scene number, or press Up and Down to switch scenes. Scroll the filmstrip horizontally or press Left and Right to scrub the source frames in focus order.

Stackroom saves a verified scene index after opening a dataset. On later launches it reuses the index while the source files, dataset configuration, and loader match. You can browse indexed scenes while Stackroom verifies new or changed datasets. Checksum progress shows bytes read from the current file, and archive inspection and indexing show counts as they advance.

Choose an **Evaluation** in the scene bar below the command bar, then select an output in the sidebar. The left pane follows your selection in **Sources**. Hover over a source or reference thumbnail to preview it in the left pane, or hover over a ready stacker button to preview its output in the right pane. Move away to return to the selected images. The available reference comes first, followed by the input frames. Use Left and Right to move through the strip. Hold the period key (`.`) to view the reference in the right pane, then release it to return to the stacker output. The scene bar indicates when ground truth is unavailable.

Use the diagonal-arrow button in either image header to collapse the viewer into a vertical strip with its caption. Select the button again to expand it.

Click any comparison image or the expand control on a thumbnail to open it in the zoomable lightbox. Scroll the lightbox strip to browse the source frames, ready outputs from the selected evaluation, and any references. Hover over a thumbnail to preview it and move away to return to the selected image. Click or tap a thumbnail to select it, or use Left and Right to wrap through the strip. Zoom and pan stay fixed as you browse. Select **Swipe reference** and drag the divider to compare the image with its reference, or hold the period key (`.`) to see the reference across the whole view. You can pan while holding the key and the image resumes at the same position when you release it.

Use the rating section beneath the stacker output image to grade an output from 1 to 5, with 5 best, and add an optional comment. Press **1** through **5** in the workspace to grade the active output. Stackroom saves both automatically, including comments entered before a grade. The status shows when the server confirms the save. Pending edits resume when the connection returns. If a save fails, the edit stays in the form and **Retry save** appears. **Export ratings** downloads saved grades and comments for every run as CSV, with a blank grade for comments saved on their own.

Use **Appearance** to set the accent. Stackroom remembers it in your browser and adjusts dark colors for contrast. **Reset accent** restores white.

For scenes with one supported RGB ground-truth image, each ready output shows the benchmark’s per-scene score out of 100 on its stacker button in the sidebar and in the lightbox header while you view or preview the output. Stackroom uses the [benchmark scorer](benchmark.md#the-score). It infers where the output belongs on the sharp reference and grades retained area and native-resolution fidelity. Exact crops earn their share of the reference area. The sidebar shows why an invalid delivery scored zero. In the lightbox, select the **i** beside **Invalid delivery** or press **I** to read the reason. Stackroom saves complete score diagnostics as each scorable output finishes. Older deliveries are scored on demand when opened.

**Score details** in the sidebar shows the inferred area, resolution cap, overlap quality, and match confidence. In the lightbox, select **Explain score** to see the same details. **How alignment was inferred** shows search evidence and the score contribution of each retained placement. An unmatched delivery still has an explanation with the reason.

Use **Heatmaps** in the output sidebar or the floating controls in the lightbox when an output is selected. **Attention** shows which reference regions the scorer emphasizes, on a 0–1 scale. It is available for attention-weighted scores with an aligned output. **All damage** combines the six damage types using the benchmark’s weights. Use the individual icons to view one type at a time. Hover over an icon for its label, and select the active icon again to turn the heatmap off. Use the grid button below the icons to switch between 8- and 32-pixel tiles. The opacity slider shows the original output at 0% and the heatmap at 100%, with the viewer matte filling areas without measurements. Expand a damage family in the score details to see its pooling values and weights.

Damage uses the Inferno palette and attention uses Viridis. The display gives low values more of the color ramp, and the legends show the original values.

The overlay, damage type, tile size, and opacity carry over when you switch outputs or move between the main viewer and the lightbox. Heatmaps use the leading placement and load on demand. The lightbox keeps the heatmap aligned during zoom and pan and confines it to the output side of a reference swipe. The full reference stays clear for comparison.

## Share a review view

Copy Stackroom’s URL to reopen the same scene, evaluation, source frame, reference, and stacker. It also preserves collapsed viewers, heatmap controls, score details, the open lightbox and its viewport, and open control panels, including an unsent evaluation configuration. Back and Forward restore previous selections. The destination Stackroom server needs the same dataset and saved evaluation for the link to resolve those images.

Ratings and comments stay in the Stackroom store. Hover previews and held-key comparisons are temporary. Existing links using `#dataset=…&scene=…&run=…` still open. Stackroom opens older links to Bokehforge Synth scenes using the current `synth` IDs.

## View and generate Gaussian splats

Open **Gaussian splats** in the Stackroom command bar. Select a saved Gaussian
PLY to load it in the viewer. Drag to orbit, right-drag to pan, and
scroll to dolly. **Fly** enables free camera motion and roll. The controls
below the viewer describe the keyboard shortcuts and restore the frame or
switch to a saved camera.

Stackroom refines each asset to full detail automatically. With a prepared
stream, a coarse view appears first. You can move the camera as the viewer
replaces preview Gaussians with their finer children. **Full detail** appears
when every source Gaussian is available to the renderer at the stream's
encoded precision, including the source color bands. For an asset without a usable
stream, Stackroom loads its PLY and uses PlayCanvas GPU sorting when hardware
WebGPU is available, or Spark over WebGL 2.
[PlayCanvas Gaussian splat renderers](https://developer.playcanvas.com/user-manual/gaussian-splatting/rendering-architecture/renderers/)

On a Linux NVIDIA host, install the optional FlashGS renderer for large
binary PLYs. Build it with the BokehForge Python environment, a compatible
CUDA toolkit, a C++ compiler, and Git. Pass the same splat store that
Stackroom opens.

```sh
uv sync --frozen
bash scripts/install-flashgs.sh /path/to/splat-store
```

Run the same command again after updating Stackroom to install the current
renderer build.

Open Stackroom at `http://127.0.0.1:8765/splats` in Chromium.
**CUDA** beside the asset means the host is sorting and
compositing the original Gaussians. Stackroom sends the rendered viewport
over loopback as lossless RGB video at the viewport's resolution. The
browser renderers handle remote connections, mesh-backed assets, and
viewports where the CUDA renderer is unavailable.
[FlashGS source](https://github.com/InternLandMark/FlashGS)

VIST3A exports all four bands of view-dependent color by default. Stackroom
opens these PLYs directly in PlayCanvas on WebGPU or WebGL 2, which both render
all four bands. Enable **Export DC color only** for a smaller VIST3A PLY with
fixed color per Gaussian.

**Save PLY** downloads the source file. For a hybrid
asset, **Show mesh** toggles its GLB backing.

Stackroom can prepare compact, progressively streamed views for binary PLYs
with at least 65,536 Gaussians. With the Spark 2.4.0 encoder installed, it
prepares them in the background at startup, on library refresh, and as new
assets finish generating. The viewer opens the PLY directly until its cache
is ready. Stackroom compresses its browser code and serves streamed pages as
individually cacheable files so revisiting an asset can reuse those pages.
For example, the 4,055,040-Gaussian FlashWorld beetle streams in about 152 MB
from a 616 MB source PLY.
Stream caches are saved in `viewer-cache/` under the splat store.
[Spark streaming format and encoder](https://sparkjs.dev/docs/lod-getting-started/)

Build the pinned encoder from a Spark checkout and point Stackroom to it.
Stackroom also discovers it in `tools/spark-2.4.0/bin/` under the splat store.

```sh
git clone --branch v2.4.0 --depth 1 https://github.com/sparkjsdev/spark.git
cargo install --locked --no-default-features --path spark/rust/build-lod --root /path/to/splat-store/tools/spark-2.4.0
```

Use `--splat-lod-tool PATH` when the `build-lod` executable lives elsewhere.

The library lives in `.bokehforge/splats` under the shared data root. Use
`--splat-store DIRECTORY` for a different volume and `--splat-root PLY_OR_DIRECTORY`
to include saved files from other locations. Repeat `--splat-root` as needed.
Use **Refresh** after adding files. The store can also contain a `library.json`
with an `assets` array. Each entry has a `ply` path relative to the store or
an absolute path, and optional `label`, `id`, `method`, and `up` (`y` or `z`)
fields. Place `generation.json`, `trajectory.json`, and optionally `backing.glb`
beside a PLY to supply its recipe, OpenGL camera-to-world poses, and mesh.

In **Generate splats**, select FlashWorld, TRELLIS-text-xlarge, VIST3A-1.3B,
TripoSplat, Idol, or calibrated RGB-D reconstruction with optional mesh
backing. Use an editable research preset or enter your own prompt. For
TripoSplat or Idol, choose an image relative to the input folder or leave the
image blank to use Iris. **Model settings** exposes the method-specific
dimensions, samplers, and conditioning controls. You can also attach a
staging mesh to a learned model's output. [Pinned CUDA model setup](../../research/experiments/splat-generation/README.md)

FlashWorld starts with a **spherical orbit**. It places cameras around the
subject, including straight down from above (+90°) and straight up from below
(−90°). Stackroom fits the saved orbit to the visible subject and records the
conditioning poses with the asset. Describe the complete subject, with room
around the silhouette. **Isolate the full-orbit subject** trims splats beyond
the **Subject radius / camera radius**
setting. Increase the ratio or disable isolation to include a wider setting.
Lower the elevation limit for a narrower band, turn off **Spherical orbit** for
a raised orbit, or use a shorter arc or calibrated trajectory for a specific
view.

VIST3A requests spherical motion in its video prompt and saves the estimated
camera poses. For every asset, **Camera view** offers exact overhead and
underside review views alongside any available asset cameras.

Choose a count, starting seed, and seed step. Seeds wrap through the unsigned
32-bit range. Stackroom runs batches serially on the host. Each completed PLY
is saved with a generation receipt and appears in the library immediately.
Cancel a batch to stop it and keep the completed assets. The batch log shows
setup, inference, and failures. Generated files live under `generated/` in
the splat store.

### Supply calibrated observations

Use `.bokehforge/splats/inputs` in the shared data root or set
`--splat-inputs DIRECTORY`. For a calibrated project, put each observation
in its own subdirectory. Use names such as `-16`, `overhead`, and `underside`.
Both RGB-D methods use every calibrated observation by default. Enter numeric
observation angles in **Model settings** to use a subset of the numeric
folders. Include `camera.json`, `depth.npy`, and `color.npy` or `linear.exr`
in each observation. Depth
is positive axial camera-space distance in the same units as the pose.
The registered color array is linear Rec.709 RGB, with the first row at the
top. A camera record looks like this.

```json
{
  "camera_to_world": [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]],
  "perspective_window": [-0.4, 0.4, -0.3, 0.3]
}
```

The perspective window contains left, right, bottom, and top coordinates at
unit depth in the OpenGL camera convention. Supply an optional `camera.json`
at the project root to identify the reference pose. For a mesh-backed
reconstruction, supply a binary glTF mesh in the same world space or set its
scale, rotation, and translation in **Model settings**. Paths may contain
`{seed}` to choose different observations, images, or poses for each asset.

## Set up the stackers

Choose the stackers in **New evaluation** or **Run stackers**. When you start the batch, Stackroom uses the available open-source stackers and prepares any others you selected before processing scenes. First-time setup may download dependencies. The progress banner shows what is being installed, and setup failures include a log for the affected stacker. Other selected stackers can continue when one setup fails.

Stackroom builds Pancake Stacker with its pinned Rust toolchain and lockfile. The host needs [Rust with rustup and the platform's build tools](../../pancake/DEVELOPING.md#build-from-source) for this step. Stackroom builds Lapstack from its pinned submodule with the upstream Cargo lockfile and wgpu support for Vulkan, Metal, and DirectX 12. It installs OpenFocus from its pinned submodule in a separate Python environment. Both are installed under the Stackroom store’s `tools/` folder. Stackroom reuses completed setups on subsequent runs.

Use `--pancake`, `--lapstack`, or `--openfocus` to use an existing executable. Stackroom also recognizes the repository's standard build and submodule environment paths, and looks for the `pancake-cli`, `lapstack`, and `openfocus` commands on `PATH`. A source checkout builds a current Pancake executable if the automatically discovered one cannot run Parfait. Pancake offers Parfait for focus stacks and Exposure Fusion for exposure brackets.

On Linux, macOS, and Windows, **Zerene Stacker** uses the licensed or trial installation on the computer running Stackroom. Sign in to the desktop on that computer, open Zerene once to record its launch settings, then quit the interactive app before starting an evaluation. On Linux, Stackroom reads `~/.ZereneStacker/zerenstk.launchcmd`. Stackroom runs the local Java batch process and saves the result alongside the other stackers. See the [Zerene Batch API](https://zerenesystems.com/cms/stacker/docs/batchapi).

**Helicon Focus** uses an active trial or license on the computer running Stackroom. Stackroom finds the app in Applications on macOS and in Program Files on Windows. Use `--helicon` to point to a custom executable or macOS `.app` bundle. [Helicon Focus downloads](https://www.heliconsoft.com/software-downloads/)

On Linux, install the Windows build in Wine. Stackroom uses `WINEPREFIX` when set, or searches `~/.local/share/wineprefixes/helicon-focus` (under `XDG_DATA_HOME` when set) and `~/.wine`. Set `WINELOADER` to select a Wine executable. Wine 11 was used to verify Linux rendering.

If the Linux Stackroom server starts without `DISPLAY`, it gives each Zerene or Helicon Focus run a private X11 display. Install `xvfb` and `xauth` on Debian or Ubuntu, or provide `xvfb-run`, `Xvfb`, and `xauth` on the server's `PATH`.

## Configure an evaluation

Use **New evaluation** to start a separate evaluation. To add outputs to the selected evaluation, choose **Run stackers** beside the evaluation selector. Stackroom opens with the stackers and settings from that evaluation's latest batch. Choose the current scene, selected scenes, the current dataset, selected datasets, or all indexed datasets. Open a stacker's **Settings** to adjust its processing options.

| Stacker | Quick-run settings | Options |
| --- | --- | --- |
| Pancake Stacker | Parfait fusion, alignment off, automatic device | Fusion method, alignment, cropping, CPU or GPU selection |
| Lapstack | Laplacian pyramid fusion with alignment, cropping, and automatic device selection | Alignment, cropping, CPU or automatic GPU with CPU fallback |
| OpenFocus | StackMFF V3 with soft blending and exposure matching, alignment off, automatic device | Fusion method, alignment, exposure matching, V3 blend mode, CPU or automatic acceleration for supported methods |
| Zerene Stacker | Aligned PMax fusion | PMax or DMap, alignment, DMap contrast percentile and filtering radii |
| Helicon Focus | Aligned Method B (depth map), radius 8, smoothing 4 | Methods A, B, and C, alignment, radius for A and B, and smoothing |

With **Align frames** selected, Helicon Focus uses its local alignment limits. Stackroom sends the source frames in focus order and saves the resulting TIFF alongside the other stackers. [Helicon Focus command-line guide](https://www.heliconsoft.com/focus/help/english/HeliconFocus.html#HF_COM_LINE)

Stackroom skips saved outputs when the evaluation, scene, stacker, installed build, and settings match and the source images and saved TIFF are still available. Different builds or settings appear as separate outputs with their own ratings. Legacy outputs, including those from retired stackers, remain reviewable. Stacking the same scene again records a versioned output alongside the legacy one.

Batches run serially in the background while you browse. The progress banner shows the active scene and stacker, the current step, and the numbers of outputs saved, skipped, and failed. Stackroom prepares full-resolution 16-bit sRGB TIFFs from BokehForge's linear frames, clipping to the SDR range for the external tools. Select **Stop stacking** in the banner to end the current batch. Saved outputs are available for review and are skipped if you run the batch again with matching settings.

## Local files

By default Stackroom writes to `artifacts/bokehforge-review/`. Use `--store` to choose a different location. **Export ratings** downloads `stackroom-ratings.csv`. A saved rating belongs to one evaluation, scene, and output configuration.

```text
ratings.sqlite3
scene-index-v1/                                 # Verified scene indexes, rebuilt as needed
previews-v2/                                    # Bounded display cache, rebuilt as needed
tools/                                          # Automatically installed stackers
runs/<evaluation-id>/
  run.json                                      # Output IDs, stacker builds, settings, and interchange format
  batches/<batch-id>/
    batch.json                                  # Scene scope and requested stacker settings
    progress.json                               # Batch state, output totals, and batch timings
    timings/<scene-id>.json                     # Scene staging and per-output phase timings
    <stacker-name>-setup.log                     # Setup output, when needed
  <output-id>/
    images/<scene-id>.tif                       # Full-resolution float32 linear-sRGB RGB
    results/<scene-id>.json                     # Outcome, input fingerprint, and relative file paths
    score-explanations/<scene-id>.json          # Full diagnostics for new evaluations
    scores/<scene-id>.json                      # On-demand benchmark cache for older evaluations
    logs/<scene-id>.log                         # Tool command and output
```

A scene ID includes the dataset ID. The `images/` directory for any output configuration can be passed to [`bokehforge bench --candidate-dir`](benchmark.md) for automated scoring. Select the matching scenes or dataset and a scoring profile appropriate to the output dimensions. The ratings CSV columns `run_id`, `scene_id`, and `stacker` refer to the evaluation ID, scene ID, and output ID.

Batch timings record wall-clock and tool setup seconds, including setup by stacker. Each scene timing records wall-clock seconds and the shared input staging time, including source decoding and TIFF conversion and writing. Its `outputs` entries use the output IDs from `run.json`. They record time in the stacker, normalized TIFF save, and reference scoring. Diagnostic JSON time is included in scoring and is also recorded separately. Each batch keeps its own timings, and a skipped output keeps its previous result. Timing fields are present for phases the batch reached.
