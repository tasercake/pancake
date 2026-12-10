# Pancake Stacker command line

Run `pancake-cli --help` or append `--help` to any subcommand. The [command reference](cli-reference.md) is generated from the same definitions.

Get the command-line executable for your platform. [Pancake Stacker downloads](install.md)

- On Ubuntu, install the DEB and run `pancake-cli`.
- On macOS, install the app and run `"/Applications/Pancake Stacker.app/Contents/MacOS/pancake-cli"` in Terminal. Adjust the path if you installed the app elsewhere.
- On Windows, download `pancake-cli-<version>-windows-x64.exe` and run it from PowerShell in the download folder. Use `.\pancake-cli-<version>-windows-x64.exe` with the version in your downloaded filename, or `.\pancake-cli.exe` if you renamed it.

## Stack files

Use `--input` to list two or more files and `--output` to name the result. Quote paths that contain spaces. For example, this command uses the CPU and writes a 16-bit TIFF.

```sh
pancake-cli --cpu --input "near.tif" "far.tif" --output "stacked.tif"
```

For an entire series, pass a quoted glob such as `"frames/*.tif"`. Save the
output outside that pattern so it stays out of the next run. The output
extension selects the format.
TIFF and PNG default to 16 bits per channel. Use `--bit-depth 8` for an 8-bit
TIFF or PNG. JPEG uses 8-bit precision and OpenEXR uses 32-bit float.

To work with a stack from the [browser's sample gallery](browser.md), save
its JPEGs locally and pass them to `--input` in capture order.

Native CPU processing supports captures up to 110 megapixels when the bracket
fits the selected method's working memory. Start with **16-bit TIFF** for
full-resolution interchange. For larger brackets, `--check-frames` reports
the first frame's decoded byte count and estimated working memory. The estimate
depends on the method, alignment, and slabs.

When the browser offers a desktop handoff, **Save project…** selects CPU processing.
Keep it with the photos in the original relative folder structure and run
`pancake-cli project run browser-desktop.pancake --output stacked.tif`.

## Check inputs and render a project

Run `--dry-run` to decode each input and validate settings and destinations
without stacking or writing an export. An unreadable capture fails the check
and is named in the error. Use `project create` to save an
editable bracket before rendering. Use `project run` to render it later.

```sh
pancake-cli --input "frames/*.tif" --output stacked.tif --dry-run
pancake-cli project create --input "frames/*.tif" --output bracket.pancake
pancake-cli project run bracket.pancake --output stacked.tif
```

Use `--keep-order` with literal input filenames to supply the same order you
set in the workspace. Existing outputs need the corresponding replacement
flag. Use `--project-output stack.pancake` to save an editable project for a
finished result.

`--json` writes one versioned result to standard output. `--events=jsonl`
streams one JSON object per line. Stack `progress` records include source
frame counts and `progress_bps`, from 0 to 10,000. The work fraction advances
during preparation, processing, and finalization. For each additional export,
`artifact_progress` records report
encoder work with `state: "encoding"`, then publication with
`state: "saved"` and the committed path. The last `finished` event records
the outcome of the entire request, including every artifact.
Diagnostics go to standard error. An invalid request
exits with code 2, and a failed operation exits with code 1. Ctrl+C requests
cancellation at a processing boundary and exits with code 130 when acknowledged.
Completed stacks with alignment or crop warnings still write the requested
files and report those warnings. An individual export counts as `saved`
after the file commits. If delivery stops partway through, the final record
keeps the saved paths, identifies the failed or cancelled artifact, and marks
later files as `not_attempted`.

`--inspect-pixel X Y` returns the dominant source and original coordinates
for a Parfait stack. Coordinates are zero-based in the reference canvas.
`--registration-report` adds each source's alignment status and transform to the
structured result.

`--quality-report` includes measured output sharpness and the sampled source
quality findings in the structured result. The
`local_brightness_change` advisory identifies a local luminance step with
preserved spatial structure. `possible_motion` identifies changes with
evidence of a changed or relocated pattern.
If the output already exists, use a new filename or pass `--replace-output`
to replace it. The same flag applies to flattened images from `retouch render`.

## Export depth, Wiggle, and source attribution

Give each artifact a destination to save several files from one stack.

```sh
pancake-cli --input near.tif far.tif --output stacked.tif --bit-depth 16 --depth-output depth.png --wiggle-output wiggle.apng --source-attribution-output sources.png
```

- `--depth-output` writes a 16-bit grayscale PNG at the cropped result size. The fused image guides depth interpolation near visible edges. White represents the first focus plane and black represents the last.
- `--wiggle-output` writes a looping 8-bit animated PNG at the result size, up to 8,388,608 pixels per frame. Use either `.apng` or `.png` for its filename. Set `--wiggle-magnitude` as a percentage of the long edge, `--wiggle-speed` in turns per second, and `--wiggle-pivot` as a percentage of the depth range. Their defaults are 3, 1, and 50.
- `--source-attribution-output` writes an RGB16 data PNG. Red is the zero-based frame index. Divide green by 65,535 for the Parfait contribution weight. Blue is 65,535 for a valid record and zero if unavailable. The embedded manifest gives the ordered original filenames, crop, and registration transforms. This output requires Parfait and enough memory to retain the records.
- Omit `--output` to save only the requested diagnostic files. Use distinct paths in existing folders. Existing diagnostic files are protected by default. Pass `--replace-diagnostics` to opt in to replacement. Each file commits independently, so earlier files remain available if a later write fails.

The CLI writes each completed diagnostic path to standard error so progress output on standard output stays machine-readable.

## Choose settings

- Parfait is the default for focus stacks. Nearby detail stabilizes the blend, and resolved outlines help suppress defocused copies in the surrounding background. Parfait checks color ramps at two distances to distinguish diffuse edges from fine detail. It uses nearby texture to preserve tone in small, smooth areas such as pores. It smooths source weights through gradual ramps to reduce striping near defocused edges. Use `--kernel-size` to adjust its focus neighborhood.
- Use `--method exposure_fusion` for an exposure bracket shot at the same focus distance. Use `--pyramid-levels` to set the number of pyramid levels.
- Alignment defaults to `auto`. Pancake selects a geometric model based on
  shared detail and always refines it at high precision. Aligned stacks crop
  to the shared area by default. Use `--no-auto-crop` to keep the full canvas.
  Use `--alignment-mode off` for frames that already share a pixel grid. Add
  `--auto-crop` to explicitly crop with alignment off. The same crop flags
  are available in `project create`. [Desktop alignment settings](desktop.md#browse-sources-and-adjust-the-workspace)
- The default reference, `--alignment-ref auto`, selects a fixed anchor using
  shared detail and verifies fits against nearby sources. When two
  independently measured nearby links agree, Auto can resolve a conflict
  with a distant fit. When the anchor has too little shared detail to choose
  between fits, Auto checks the same candidates against nearby verified frames.
  For a short gap with an unresolved fit, Auto can use
  a nearby verified placement and report `provisional` in the registration
  report.
- Use `--alignment-correction 2,3.5,-2` to move the second included frame 3.5
  canvas pixels right and 2 pixels up relative to its estimated placement.
  The registration report records the applied map and `corrected` status.
  With `project run --variant NAME`, the same option uses the saved geometry
  and verifies the originals before rendering the adjusted image to `--output`.
- Run `--check-frames` for a standalone JSON report of the bracket's source and
  alignment findings and usable shared crop. Pass the source files and omit the
  output path. The report honors the selected alignment mode and manual shift.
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

Ordinary stacks, reopened projects, and queued jobs check included files during
processing and report findings to standard error. A failed source names the
file and its recovery. The queue records the failed bracket and proceeds to
the next entry. If a fit fails, stacking continues with the affected frame at
its original position or a nearby verified placement. The CLI prints the frame,
attempted reference, reason, and a next step to standard error. With
`--alignment-ref previous`, Pancake uses the last verified reference and checks
fit against the anchor. Automatic cropping retains the largest rectangle
shared by the frames. If there is no usable common area, the CLI reports
that warning and exports the full canvas. Use `--registration-report` to
see the recorded fit and crop.

## Work with projects and queues

Use `project create` to save an ordered bracket before rendering. Open these
files in [graphical project tabs](desktop.md#work-with-the-keyboard) or use
`project run` to stack a saved bracket.
`project inspect` reads Pancake projects and prints the
settings, exclusions, geometry, and named variants as JSON. Look under
`geometry.review.frames` in a saved variant for per-frame alignment findings
and applied transforms. Use `project run --variant "Parfait 1"` to verify
the saved originals, reuse the recorded registration, and check the rebuilt
pixels and crop before exporting. Relative source links resolve beside the
workfile. Older variants without source identities can still be opened from a
retained image. Run without `--variant` to compute a new result with the current
settings. `--settings-from` copies the settings from an existing project.

```sh
pancake-cli project create --keep-order --input near.tif far.tif --output fern.pancake
pancake-cli project run fern.pancake --cpu --output fern.tif
```

Use `project edit` to apply a render's recorded settings, frame order, and
exclusions to the editable bracket, or to delete a named result. This works from
the project metadata, including when the image is unavailable locally. Each
command writes a new project file. Open it with **File → Open project…**,
or return to the input workfile to use the previous settings.

```sh
pancake-cli project edit fern.pancake --output fern-restored.pancake restore-settings "Parfait 1"
pancake-cli project edit fern.pancake --output fern-without-preview.pancake delete-result "Parfait 1"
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
look up its exact saved path. New projects and imported brackets use 16-bit
TIFF for queue delivery. A project with an existing precision setting keeps
that choice. For moved originals, use `queue relink ID FOLDER`,
then `queue retry ID` and resume with `queue run`. An interrupted render
returns to waiting. When you resume, the queue verifies and publishes any
TIFFs it already sealed, including those held by earlier versions. If an
unrelated file occupies the destination, move it and retry the job. The queue
preserves the previously sealed bytes. `queue remove ID` removes the
submission and its unpublished staging file.

## Review source quality

`--check-frames` includes a `quality` object in the bracket report.
For a finished stack, use `--json --registration-report` to read the same
object under `registration`. Its `frames` array follows the report's source
order. `sharpness` is the sampled fine luminance contrast from zero to one.
`brightness` is the median sampled luminance. `exposure_deviation` is the
signed fractional brightness change from the adjacent frames when they
corroborate an isolated change. It is omitted for exposure-fusion jobs.

`dominant_share` is the fraction of sampled, covered result pixels where
the original has the largest Parfait weight. It is available on finished
results when attribution fits the working budget.

`regions` identifies `weak_focus` and `possible_motion` candidates with a
column, row, width, and height in the reference canvas. `related_frames` and
`donor` refer to zero-based original indices. Measurements are advisory and
remain attached to that exact bracket or result. Use
`retouch inspect … --region X Y WIDTH HEIGHT` on a saved Retouch workfile,
or open the area in the graphical
[Retouch workspace](desktop.md#review-bracket-and-stack-quality).

## Proof a region and compare saved renders

Use four comma-separated values for the zero-based column, row, width, and
height in the capture canvas. The proof uses original-scale Parfait with
Slabs off and equally sized upright originals. Use `--project bracket.pancake`
to reuse a project's included originals, order, Parfait settings, and alignment.
The selected rectangle can contain up to 1,048,576 pixels.

```sh
pancake-cli proof render --cpu --input "frames/*.tif" --region 320,160,512,384 --output proof.tif
pancake-cli proof compare --a first.pancake --b second.pancake --region 320,160,512,384 --output-a a.tif --output-b b.tif
```

The comparison opens the automatic render in each Retouch project at the same
coordinates inside both delivered crops. Use projects from the
same capture canvas. TIFF and PNG proofs use 16-bit channels and the working
ICC profile. EXR proofs use floating-point linear RGB. Existing files are
protected. Each accepted output is reported after it commits.

## Render a retouch project

Check a saved workfile and inspect its crop, captures, donors, layers, and revisions.

```sh
pancake-cli retouch validate portrait.pancake
pancake-cli retouch inspect portrait.pancake --json
```

Add `--region X Y WIDTH HEIGHT --output region.png` to inspect an exact part
of the reference canvas. To paint from an original in a linked project, relink
that capture using its zero-based position in the `captures` list. Inspect the
new workfile for the donor ID. This example uses capture 0 and donor 1.

```sh
pancake-cli retouch edit portrait.pancake --output linked.pancake relink 0 frames/far.tif
pancake-cli retouch edit linked.pancake --output paint.pancake stroke "120 80, 125 84" --donor 1
pancake-cli retouch edit paint.pancake --output finished.pancake name Finished
pancake-cli retouch render finished.pancake --revision Finished --output portrait.tif
```

Each edit writes a new workfile. Use `retouch edit --help` to discover actions
for applying a coverage mask and rebuilding a region. Leave out `--revision`
to export the project's current edit. TIFF and PNG default to 16-bit channel
precision for Retouch exports.

`retouch edit … stroke` takes `--brush-size` and `--detail-scale` in image
pixels by default. To use the same screen-pixel sizes as the graphical
workspace, supply `--zoom` as screen pixels per image pixel. With
`--brush-size 24 --zoom 2`, a 24-pixel brush at 200% covers 12 image pixels.
The stroke points still use reference-canvas coordinates.

Use the stable layer ID from `retouch inspect --json` with `retouch edit … layer`
to change a layer's name, visibility, or opacity.

To deliver separate editing files from the same revision, choose any of these destinations.

```sh
pancake-cli retouch render finished.pancake --revision Finished --layered-tiff-output portrait-layers.tiff --patch-bundle-output portrait-patches.tar --project-output portrait-copy.pancake
```

- `--layered-tiff-output` writes a 16-bit TIFF with the merged image and layer masks for compatible editors.
- `--patch-bundle-output` writes a TAR archive with floating-point TIFF repair patches, grayscale PNG masks, and a placement manifest.
- `--layer-mask-output` writes the 16-bit grayscale mask for the repair named by `--layer-mask-id`. Use the stable ID from `retouch inspect --json` for the same revision. The PNG records its position in the first-frame canvas.
- `--project-output` writes an editable project copy with the selected revision, history, named versions, authored changes, and original file links. Use `retouch --originals FOLDER render …` to find moved photos when reopening a project.

These options can accompany `--output` or be used on their own. Use distinct destinations. Existing specialist exports and project copies require `--replace-diagnostics` to replace them. Pancake protects the input workfile and its linked originals even with that option.
