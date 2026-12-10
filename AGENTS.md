# Repository instructions

Pancake Stacker is the primary product in this repository. It is a desktop app
and CLI for focus stacking and exposure fusion. The [root README](README.md)
serves photographers and starts with downloads and a first stack. Put user
guides in [Pancake documentation](pancake/docs/) and maintainer instructions in
the [developer guide](pancake/DEVELOPING.md).

## Find your area

| Path | What lives there |
| --- | --- |
| [`pancake/`](pancake/) | Rust workspace. `src/` contains image I/O, registration, fusion, and the shared job engine. `crates/pancake-gui/` contains the Slint desktop app, `crates/pancake-cli/` contains the CLI, and `lightroom/` contains the macOS Lightroom Classic plug-in. |
| [`bokehforge/`](bokehforge/) | Python toolkit for dataset downloads, lazy frame loading, and benchmarking. It includes Stackroom for local focus stack review. Start with the [BokehForge README](bokehforge/README.md) and keep its user documentation there. |
| [`research/`](research/) | Dataset and algorithm research, benchmark methods, and experiments. The comparison stackers in `.submodules/` support research and some optional review runners. Ordinary Pancake builds do not need them. |
| [`assets/`](assets/) | Pancake branding and small synthetic quickstart frames. |

## BokehForge data philosophy

All image data in the project should be deterministically reproducible by
running a small, documented set of scripts. Express dataset selection and
transformations in code. For example, filter scenes in the BokehForge loader
and keep the downloaded originals intact.

Quality should come from the rules that build each scene. Use previews, quality
checks, and novelty checks only during development to improve those rules. In
production, build one scene for every seed and render its focus sweep and
reference directly. Publish every completed stack.

## Interface design

Use [DESIGN.md](DESIGN.md) for shared visual and interaction rules across
Pancake Stacker and Stackroom.

- Use the same code for UI and functionality across native and browser wherever possible. Aim for identical appearance and behavior, with native as the reference.
- Confine unavoidable platform-specific code to the smallest possible adapters and verify changes in both builds.
- Reflect every new or changed Pancake feature in `pancake-cli` and its
  documentation in the same change. Share feature definitions and validation
  across the workspace and CLI, and generate CLI help and reference documentation
  from those definitions.
- Make Pancake workflows operable by keyboard and expose meaningful names,
  roles, values, states, and actions through standard accessibility APIs.
  Define control semantics in shared Slint and verify keyboard operation and
  the platform accessibility tree in native and browser builds.

## Pancake exports

When adding a Pancake output, register it in the shared export workflow and
specify its eligible results, name, formats, precision, metadata, and safe
resource limits. Bind export to the exact result and use the same validation
and encoders on desktop and browser. Test matching names and bytes, collision
handling, cancellation, and confirmed versus requested delivery. Keep editable
project saves distinct from rendered delivery and preserve pending workspace
actions across successful saves. See the
[Pancake export feature plan](pancake/docs/export-plan.md).

## Real-time data and events

- Do not use polling or polling-like implementations for real-time data transfer,
  progress, or events. This includes interval requests, timer-driven refreshes,
  repeated status or file checks, and long-polling fallbacks.
- Publish updates when state changes and use an event-driven or push-based
  mechanism such as callbacks, notifications, Server-Sent Events, or WebSockets.
  On reconnect, send the current state over the event channel.

## Infrastructure

- Define all Pancake web-serving infrastructure in the
  [OpenTofu configuration](pancake/infra/). Keep one active state file,
  `pancake/browser.tfstate`, in the private R2 bucket
  `pancake-infrastructure-state`.
- Run infrastructure-as-code commands only through GitHub Actions. This
  includes OpenTofu initialization, formatting, validation, tests, plans,
  imports, state commands, and applies.
- Local operational exceptions include adding data to existing databases
  or buckets, such as uploading Pancake sample images to R2, and manually
  purging caches. Manage the infrastructure configuration in OpenTofu.

## Bootstrap and verify

- For Pancake, read [`pancake/AGENTS.md`](pancake/AGENTS.md) before changing
  anything in that workspace. Run Cargo and verification commands from
  `pancake/` so the pinned toolchain and workspace configuration apply.
  `bash scripts/bootstrap.sh` installs the pinned Rust tools.
  `bash scripts/check.sh lint` and `bash scripts/check.sh test` match the routine
  pull request CI. Use the developer guide to select GUI, native GPU, and
  release checks. For Lightroom bridge changes run
  `luajit lightroom/test_open_stack.lua` or the same script with Lua 5.1.
- For BokehForge, run `uv sync --frozen` and `uv run --frozen pytest` from
  `bokehforge/` using the pinned Python 3.12 environment.
- [Pancake packages](pancake/docs/releases.md) documents the manual build and
  publish workflow for Apple Silicon, Windows x64, and Ubuntu x86-64. Keep
  download instructions in sync with the package workflow. The
  [shared LLVM notices](bokehforge/notices/llvm/) are release inputs.
- [Engineering records](pancake/docs/archive/) contain historical test evidence
  and plans. Check the current source and CI when a historical recipe differs.
  Put generated experiment outputs under the ignored `artifacts/` directory.
  Use the shared BokehForge data location for downloaded datasets. Set
  `BOKEHFORGE_DATA_ROOT` to use an existing dataset directory across worktrees.

## Zerene Stacker experiments

Use the [Zerene runner](research/experiments/zerene/run_stack.py) for unattended PMax and DMap experiments on the macOS host. Run from the repository root in a logged-in desktop session with a valid Zerene license or trial. Close the interactive Zerene app before starting a batch.

```sh
caffeinate -i python3 research/experiments/zerene/run_stack.py "/path/to/frames" \
  --output artifacts/zerene/experiment-01
```

Pass a TIFF/JPEG frame directory or an explicit list of frame files. Use a fresh output directory for each run and run batches serially. The runner saves its batch XML and log alongside the 16-bit TIFFs. Keep generated images and logs out of Git.

See the [Zerene experiment guide](research/experiments/zerene/README.md) for setup, parameter sweeps, and failure handling. Keep scripts for research experiments under `research/experiments/`.
