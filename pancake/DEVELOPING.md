# Developing Pancake

## Build from source

Install [Rust with rustup](https://rustup.rs/). The Pancake workspace selects
the toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml).

| Platform | Desktop build prerequisites |
| --- | --- |
| macOS on Apple Silicon | Xcode with its command-line tools selected, and Zstandard (`brew install zstd`). |
| Ubuntu 24.04 x86-64 | A C/C++ toolchain, `pkg-config`, and the packages in [ci-linux-native-deps.sh](scripts/ci-linux-native-deps.sh). |
| Windows x64 | Visual Studio Build Tools with **Desktop development with C++**, the Windows SDK, and the x64 MSVC Rust host toolchain. |

Clone the repository and build the desktop app and CLI.

```sh
git clone https://github.com/bureauofmissingtools/pancake.git
cd pancake/pancake
cargo build --locked --release --workspace --bins
```

Launch `target/release/pancake-gui`, or `target\release\pancake-gui.exe` on
Windows. To check the CLI with the bundled synthetic frames, run this command
from the same directory. It writes `stacked.tif` in the current directory.

```sh
cargo run --locked --release -p pancake-cli -- --cpu --input ../assets/quickstart/focus-near.png ../assets/quickstart/focus-far.png --output stacked.tif
```

For CLI-only builds, use `cargo build --locked --release -p pancake-cli` to
skip compiling the desktop dependencies. Add `--timings` to a Cargo build to
see per-crate compile times in the generated HTML report.

For packaged builds, use the [release guide](docs/releases.md).

## Build and verify the browser app

From `pancake/`, install the pinned Rust target and the matching `wasm-bindgen` CLI.

```sh
source scripts/tool-versions.sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version "=$PANCAKE_WASM_BINDGEN_VERSION" --locked --root target/tools
bash scripts/build-web.sh
python3 -m http.server 8070 --bind 127.0.0.1 --directory target/web
```

Open [the local browser app](http://127.0.0.1:8070/) in Chromium with WebGL 2
and WebGPU enabled. For distribution, run `bash scripts/build-web.sh --release`
from committed source and serve the contents of `target/web/` from an HTTPS origin.
Serve `.wasm` as `application/wasm`. The `wasm-release` Cargo profile optimizes
both modules for download size. The workspace embeds its fonts. Both apps
fetch the [sample catalog and covers](docs/releases.md#publish-browser-samples)
from the CDN and download frames when someone opens a sample.
The entry page loads scripts and WebAssembly from a fingerprinted
runtime directory so cached files from different builds cannot mix.

The browser build inlines the loading screen artwork, styles and startup module
with matching CSP hashes. Its progress uses the decoded sizes of both built Wasm
files and reserves completion for a rendered workspace and a qualified WebGPU
worker. If the worker script cannot load, startup offers a reload. If only
WebGPU is unavailable, the workspace can still preview photos, reopen cached
results and save projects for desktop stacking.

The build packages the compute worker as a classic script with the generated
bindings, download progress helper and decode queue included. It checks that
the classic and module bindings use identical Wasm bytes. Keep the two helpers
self-contained so the worker can load without module imports. If the browser
blocks the nested preview worker, the compute worker decodes queued requests
between stacks.

To regenerate the small browser copies of the original branding, run these
commands from `pancake/`.

```sh
ffmpeg -i ../assets/pancake-stacker-wordmark.png -vf scale=280:280:flags=lanczos \
  -frames:v 1 -c:v libwebp -quality 82 -compression_level 6 crates/pancake-web/site/startup-wordmark.webp
ffmpeg -i ../assets/pancake-stacker-icon.png -vf scale=48:48:flags=lanczos \
  -frames:v 1 -c:v png crates/pancake-web/site/favicon.png
```

The Wasm worker uses the shared frame loader, registration and fusion kernels,
and encoder. The binding accepts browser `File` handles and validated settings,
reports progress and acknowledges pause, resume and cancellation through worker
messages, and returns display pixels and encoded export bytes. Only the worker owns the GPU device and
full-resolution retained results in the browser.
The browser target selects WebGPU and browser entropy. The desktop target keeps
its native GPU selection, synchronous entry points, and CPU backend.

`bash scripts/check.sh web-lint` checks the Wasm crates with the reviewed
dependency policy. After building, run `node --test scripts/test-web.mjs`
with Node 22 or newer and hardware WebGPU available to Chromium. Use
`PANCAKE_CHROME` to select the Chromium executable, which defaults to `google-chrome`.
Set `PANCAKE_CHROME_FLAGS` to a JSON array of any adapter flags your machine
requires. Set `PANCAKE_CHROME_VISIBLE=1` to see the test window. Set
`PANCAKE_NATIVE_CLI` to a built CLI to compare 16-bit pixels with
the native CPU result. The check also exercises source loading, registration,
Parfait and Exposure Fusion, pause and cancellation, result retention, source
inspection, and actual TIFF downloads. The browser CI job runs the workspace, preview codec,
and Wiggle worker checks in Chromium with
`node --test --test-skip-pattern='on a hardware WebGPU adapter' scripts/test-web.mjs`.
For a software-only CI display, set `PANCAKE_CHROME_FLAGS` to
`["--enable-unsafe-swiftshader", "--use-angle=swiftshader"]`. For full hardware
verification, use a visible Chromium window if the headless GPU compositor
fails to deliver canvas redraws.
Desktop CI runs the same keyboard, workspace, and CLI tests on macOS,
Windows, and Linux. The Windows and Linux lanes also launch the native app
and check roles, names, and focus through UI Automation and AT-SPI.

The desktop and browser instantiate
[the same Slint workspace](crates/pancake-workspace/src/workspace.slint)
with the same fonts, presenter and live-view state. The workspace crate compiles
the layout and authored design values in its Cargo build script. Both frontends
load the embedded layout using the same pinned Slint format. Use
[shared option definitions](src/config/options.rs) for processing choices,
ranges, and defaults. Use [workspace.json](workspace.json) for the palette
and layout data, and [pancake-ui](crates/pancake-ui/) for interface rules.
Use desktop behavior as the reference for changes.

The browser runs the workspace on the main thread and exchanges events with the
compute worker. Its JS adapters handle browser file permissions, downloads and
profile storage. The accessibility adapter projects visible roles, labels, states
and actions from the Slint runtime into Chromium's accessibility tree. Define
new control semantics in Slint. When changing the Slint pin, verify keyboard
activation and the Chromium accessibility tree alongside the desktop GUI tests.

### Qualify large capture workflows

Use an optimized native CLI on a machine with sufficient host memory and
scratch disk space. The qualification generates deterministic 16-bit TIFF
brackets at 9,504 × 6,336 and 11,648 × 8,736. It checks the known translation,
saves and reopens a workfile, relinks a full-size original, paints at capture
coordinates, and checks the dimensions and precision of both TIFF deliverables.
The 102 MP profile also exercises the disk-backed snapshot path for encoded
originals over 512 MiB.

```sh
cargo build --locked --release -p pancake-cli
python3 scripts/qualify-capture-resolution.py --cli target/release/pancake-cli \
  --output-directory ../artifacts/capture-resolution
```

Select a single case with `--profile 61mp` or `--profile 102mp`. Use a fresh
output directory. The native planner admits large brackets under a checked
24 GiB logical working budget, including the selected alignment and slab
configuration. For browser verification, check that an oversized raster
is reported before blending and that **Save project…** in the desktop handoff carries the
same bracket to the desktop CPU.

### CLI documentation and accessibility checks

After changing the command tree, regenerate the checked-in reference from
the same definitions used by `--help`. The CLI integration test checks for
drift.

```sh
cargo run --locked --quiet -p pancake-cli -- reference > docs/cli-reference.md
cargo run --locked --quiet -p pancake-cli -- reference --check docs/cli-reference.md
```

Verify the full workflow in an interactive desktop session with VoiceOver
on macOS, Narrator or NVDA on Windows, and Orca on Linux. Repeat it in
Chromium with the platform's screen reader. Load the two quickstart frames
with the keyboard, select a stacking method, check frames, and start a
stack. Check that focus stays visible and that progress, completion, and an
invalid setting are announced. Inspect a pixel with the arrow keys, open Retouch, draw a rectangle with
the keyboard, undo and redo the selection, and export the edited revision. Confirm the saved path is announced and Escape restores focus
to the invoking control. Verify that excluded frames and the pinned repair source have distinguishable states.

GitHub Actions caches compiled dependencies by the dispatched source's Cargo
graph and native toolchain. An exact candidate build-input match also reuses
workspace outputs. A new candidate version can still reuse its dependencies.
Cargo checks the lockfile and fingerprints on every run, and each package is
staged and smoke-tested again. Change the cache key version in the workflow
when changing how build outputs are produced or stored.

For a clean compile benchmark on the package runners, use
`gh workflow run pancake-release.yml --ref <branch> -f mode=build-only -f cold_build=true`.
Package jobs skip cache restores and saves and upload per-platform Cargo
timing reports beside the verified packages.

The release profile applies cheaper optimization to the Slint compiler, the
host-side CubeCL and LLVM IR crates, and the largest native platform bindings.
Use the release profile when benchmarking application throughput so the
measurements match the shipped CLI and desktop app.

## Tests and assurance

Run the Lightroom plug-in contract checks from `pancake/` with `luajit lightroom/test_open_stack.lua` or Lua 5.1.

From the `pancake/` directory, install the pinned tools once with `bash scripts/bootstrap.sh`.
The script uses Bash, rustup, jq and Python 3.11 or newer. It places Cargo tools
in `target/tools`. The lint gates also use actionlint and ShellCheck at the
versions in [tool-versions.sh](scripts/tool-versions.sh).

| Command | Scope |
|---|---|
| `bash scripts/check.sh` or `bash scripts/check.sh test` | Everyday loop. Debug Nextest for the core and headless CLI, including real CPU kernels, registration, fusion, codecs, cancellation, resource limits, and CLI integration. No display or physical accelerator is needed. |
| `bash scripts/check.sh release-ready` | Read-only platform policy, version rewrite and lockfile preflight. |
| `bash scripts/check.sh lint` | Repository policy and script regressions, formatting, and Clippy for the core and CLI. |
| `bash scripts/check.sh test-gui` | GUI package tests, including the Slint workspace and software-renderer contracts. Use a supported desktop environment for tests of native window integration. |
| `bash scripts/check.sh gpu` | Physical-GPU integration tests in debug and release. Validation fails if the runtime falls back to software. |
| `bash scripts/check.sh test-cpu` / `test-release` | All CPU tests, including the GUI package, for the debug or release profile. |
| `bash scripts/check.sh test-full` | All workspace targets in debug and release, plus doctests. If any workspace package declares Cargo features, also runs the feature powerset. Requires a physical GPU. |
| `bash scripts/check.sh fast` | Workspace-wide lint and private Rust documentation in addition to the policy checks. |
| `bash scripts/check.sh all` | Run the full local gate sequence, including physical GPU, coverage, mutation, and platform-appropriate nightly checks. |

**Pancake required** runs `lint` and `test` on pull requests and pushes to
`main`. Its headless Linux runner installs Fontconfig development files for
the shared Slint workspace. Pushes to PR branches use the pull request run.
Git hooks check staged whitespace and formatting and run no tests. Install the
hooks from the repository root with `git config --local core.hooksPath pancake/.githooks`.

Use the **Pancake assurance** manual workflow for checks appropriate to a
change or release.

| Workflow input | Checks |
|---|---|
| `platform` | Linux and macOS workspace lint plus debug and release CPU suites, including the GUI crate. Windows builds and links every test target with MSVC. |
| `coverage` | Independent stable line/function/region coverage and nightly branch coverage on Linux. |
| `nightly` | Canonical macOS Miri and independent randomized-layout jobs on Linux and macOS. |
| `sanitizers` | Independent Linux address and thread sanitizer jobs for CPU targets. |
| `policy` | Advisory and unused-dependency checks, vendored patch fixtures, and lint, coverage, and mutation guardrail fixtures. |
| `release` | Platform, native macOS and Windows builds, policy, nightly layout and Miri checks, and Linux address and thread sanitizers. |
| `all` | Every hosted assurance group. |

Run physical GPU and native desktop checks on a suitable machine, especially
for changes to device routing, kernels, rendering, or desktop workflows. Local
commands also expose `coverage`, `branches`, `deps`, `guardrails`, and
`sanitizer address` or `sanitizer thread` on Linux x86-64. Coverage thresholds,
the [Miri host contract](assurance-platforms.json), and
[dependency policy](docs/dependency-policy.md) apply when their gates run.

The main ruleset requires headless checks, Chromium and the three desktop jobs.
Desktop CI omits cross-crate LTO for test linking. Packages retain release LTO.
On Chromium failure, download `pancake-browser-failures` for the screenshot,
accessibility tree and recent workspace events. Local runs use
`target/browser-failures/`.

For changes to platform selection or the dependency graph, run
`python3 scripts/miri_host_policy.py . describe` and compare its output with
`assurance-platforms.json`. Review affected configuration branches, native
imports and the locked graph before updating the changed entries. The scanner
tracks common Rust platform selectors, not arbitrary behavior inside a branch.
Review host-specific changes in macros and build scripts directly. Run the
nightly assurance workflow for the revision being qualified. Its summary
identifies the exact commit that passed Miri.

Miri checks host-side library code on macOS using the x86-64 Darwin target.
Nextest runs two interpreter processes at a time.
It allows host access for temporary TIFFs and ICC profile timestamps and
enforces strict provenance and symbolic alignment. Native macOS checks
exercise ARM64 color conversion. The layout and sanitizer jobs exercise
projective proof and coarse registration recovery through the native
CubeCL CPU runtime. The bit-exact comparison of the direct and tiled filters
with an ordered float32 host reference runs in `cpu_parfait_filter`.

Full workspace mutation analysis is an explicit local or dedicated-runner
operation. Start with an affected file or shard and keep the full CPU suite for
each mutant, for example
`bash scripts/check.sh mutants-cpu --file src/lib.rs`. Omit the selector for the
full roster. The routine lane keeps the substantive CPU cases, and the
specialized lanes retain the hardware and instrumentation checks. The runtime
savings come from avoiding repeated builds and test passes on every change.

The [engineering archive](docs/archive/) links to historical plans and test
results and lists the records still used by the workspace.
