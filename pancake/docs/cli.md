# Pancake Stacker command line

Get the command-line executable for your platform. [Pancake Stacker downloads](install.md)

- On Ubuntu, install the DEB and run `pancake-cli`.
- On macOS, install the app and run `"/Applications/Pancake Stacker.app/Contents/MacOS/pancake-cli"` in Terminal. Adjust the path if you installed the app elsewhere.
- On Windows, download `pancake-cli-<version>-windows-x64.exe` and run it from PowerShell in the download folder. Use `.\pancake-cli-<version>-windows-x64.exe` with the version in your downloaded filename, or `.\pancake-cli.exe` if you renamed it.

## Stack files

Use `--input` to list two or more files and `--output` to name the result. Quote paths that contain spaces. For example, this command uses the CPU and writes a 16-bit TIFF.

```sh
pancake-cli --cpu --input "near.tif" "far.tif" --output "stacked.tif" --bit-depth 16
```

For an entire series, you can pass a quoted glob such as `"frames/*.tif"`. The output extension selects the format.
If the output already exists, use a new filename or pass `--replace-output`
to replace it. The same flag applies to flattened images from `retouch render`.

## Export depth, Wiggle, and source attribution

Give each artifact a destination to save several files from one stack.

```sh
pancake-cli --input near.tif far.tif --output stacked.tif --bit-depth 16 --depth-output depth.png --wiggle-output wiggle.apng --source-attribution-output sources.png
```

- `--depth-output` writes a 16-bit grayscale PNG at the cropped result size. White represents the first focus plane and black represents the last. The values describe relative focus depth.
- `--wiggle-output` writes a looping 8-bit animated PNG at the result size, up to 8,388,608 pixels per frame. Use either `.apng` or `.png` for its filename. Set `--wiggle-magnitude` as a percentage of the long edge, `--wiggle-speed` in turns per second, and `--wiggle-pivot` as a percentage of the depth range. Their defaults are 3, 1, and 50.
- `--source-attribution-output` writes an RGB16 data PNG. Red is the zero-based frame index. Divide green by 65,535 for the Parfait contribution weight. Blue is 65,535 for a valid record and zero if unavailable. The embedded manifest gives the ordered original filenames, crop, and registration transforms. This output requires Parfait and enough memory to retain the records.
- Omit `--output` to save only the requested diagnostic files. Use distinct paths in existing folders. Existing diagnostic files are protected by default. Pass `--replace-diagnostics` to opt in to replacement. Each file commits independently, so earlier files remain available if a later write fails.

The CLI writes each completed diagnostic path to standard error so progress output on standard output stays machine-readable.

## Choose settings

- Parfait is the default for focus stacks. Use `--kernel-size` to adjust its focus neighborhood.
- Use `--method exposure_fusion` for an exposure bracket shot at the same focus distance. Use `--pyramid-levels` to set the number of pyramid levels.
- Add `--align --auto-crop` to align shifts between frames and crop to the usable area.
- Add `--alignment-mode breathing` to account for changes in scale as focus moves.
- Run `--check-frames` with the bracket to print alignment evidence and the
  valid crop as JSON before stacking. This mode takes source files without
  an output path. With alignment off, the check estimates translation.
- Use `--keep-order` to keep the exact order of literal input paths.
  Set `--alignment-ref 3` to choose the third included frame, or
  `--alignment-region 20,20,80,80` to align using that part of the first-frame
  canvas. The four numbers are left, top, right, and bottom percentages.
- Run `pancake-cli --help` for the full list of methods, alignment modes, device choices, and output options.

Both fusion methods blend only valid source pixels. Inputs with different
aspect ratios are centered and scaled uniformly inside the first-frame
canvas. A pixel with one contributor uses that frame's color. Areas with no
coverage appear black. Frame-review JSON includes `covered_pixels` for a
source with partial coverage on the full canvas.

If a fit fails, stacking continues with the affected frame at its original
position. The CLI prints the frame, attempted reference, reason, and a next
step to standard error. With `--alignment-ref previous`, subsequent frames
match the last verified reference. Use `--auto-crop` to retain the largest
rectangle shared by the frames. If there is no usable common area, the CLI
warns and saves the full canvas.

## Work with stack projects and queues

Use `project create` to save an ordered bracket before rendering. Open these
files in the graphical app or use `project run` to re-run a saved recipe.
`project inspect` prints the recorded settings, exclusions, geometry, and
named variants as JSON. Pass `--variant "Parfait 1"` to run a particular
variant. `--settings-from` copies the settings from an existing stack project.

```sh
pancake-cli project create --keep-order --input near.tif far.tif --output fern.pancake
pancake-cli project run fern.pancake --cpu --output fern.tif
```

For a directory tree containing several brackets, each containing folder
becomes one project. Queue files survive between invocations.

```sh
pancake-cli project import captures --output-directory projects
pancake-cli project queue --file stack-queue.json add projects/fern.pancake projects/moss.pancake
pancake-cli project queue --file stack-queue.json run --output-directory results --cpu
pancake-cli project queue --file stack-queue.json list
```

Import reports skipped folders on standard error. Pass
`--output-directory results` to `queue add` to submit and start in one command.
Use `queue run --one --output-directory results` to process one waiting stack.

Each TIFF is named for the project and its job ID. Use `queue result ID` to
look up its exact saved path. For moved originals, use `queue relink ID FOLDER`,
then `queue retry ID` and resume with `queue run`. An interrupted job returns
to waiting with its interrupted status recorded. `queue remove ID` removes
the submission from the queue.

## Render a retouch project

Use the same renderer as the editor to check an editable project or export one
of its saved versions.

```sh
pancake-cli retouch validate portrait.pancake
pancake-cli retouch render portrait.pancake --revision "Finished" --output portrait.tif
```

Leave out `--revision` to export the project's current edit. TIFF and PNG
default to 16-bit channel precision for retouch exports.

To deliver separate editing files from the same revision, choose any of these destinations.

```sh
pancake-cli retouch render portrait.pancake --revision "Finished" --layered-tiff-output portrait-layers.tiff --patch-bundle-output portrait-patches.tar --project-output portrait-copy.pancake
```

- `--layered-tiff-output` writes a 16-bit TIFF with the merged image and layer masks for compatible editors.
- `--patch-bundle-output` writes a TAR archive with floating-point TIFF repair patches, grayscale PNG masks, and a placement manifest.
- `--project-output` writes an editable project copy, including the selected revision, history, named versions, and assets already stored in the workfile.

These options can accompany `--output` or be used on their own. Use distinct destinations. Existing layered TIFFs, patch bundles, and project copies require `--replace-diagnostics` to replace them. The input workfile is protected even with that option.
