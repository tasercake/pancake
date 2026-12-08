# Alignment geometry comparison

Pancake Auto, Lapstack, and OpenFocus received identical ordered three-frame
brackets at 384 × 288. The reference was the first frame. Each moving frame
had 80 independent interior landmarks. The error uses the actual applied
map, including original placement after a fallback. The score for each scene
is the larger of the two moving frames' 95th-percentile errors.

## Results

| Method | Synthetic holdout median scene P95, 8 scenes | BokehForge D31 median scene P95, 3 scenes | Unflagged frames over 2 px, synthetic / D31 |
| --- | ---: | ---: | ---: |
| Pancake Auto | 0.177 px | 0.202 px | 0 / 0 |
| Lapstack Similarity, CLI default | 2.840 px | 0.265 px | 7 / 0 |
| Lapstack Projective, selected on development | 1.243 px | 0.307 px | 5 / 1 |
| OpenFocus Homography, CLI default and development selection | 1.151 px | 0.516 px | 0 / 0 |

Development selected the comparison presets by the median landmark P95 across
two separate brackets. Lapstack considered Similarity, Affine, and Projective.
OpenFocus considered Homography, ECC, and OpenFocusAlign. All methods
returned results for all 11 holdout and D31 brackets. The D31 inputs use the
same rendered camera, with the experiment applying independent known shifts
to each focused exposure. [Lapstack revision](https://github.com/ragtux/LAPSTACK/tree/33aa58b9f3d8d4280873cfc8d44288c106d926c3) · [OpenFocus revision](https://github.com/Xinzhe99/OpenFocus/tree/8c4cb21085185b41608e32622c2ae3bfd9d344dd) · [BokehForge dataset guide](../../../bokehforge/docs/data.md)

On the synthetic holdout, the median paired scene difference for Pancake
relative to Lapstack Projective was −0.855 px, with a 95% paired bootstrap
interval of [−2.629, −0.453] px. Against OpenFocus Homography it was −0.567 px,
with an interval of [−1.080, 0.112] px. The sample covers eight scenes and
the latter interval spans zero. The six observable rigid, breathing, and
affine frames had Pancake landmark medians of 0.013–0.035 px and P95 errors of
0.027–0.049 px. A separate pixel-grid check confirmed that all 13 computed
crops had the largest supported area for their applied maps, with zero
unsupported crop pixels.

Pancake recovered 14 of 15 observable synthetic frames. It retained one
occluded frame at original placement after the nearby and fixed references
disagreed. That scene reached 7.849 px P95 for Pancake and 1.259 px for
OpenFocus. OpenFocus also had lower error on the perspective holdout
(0.193 px scene P95 versus 0.305 px). Pancake and OpenFocus both flagged the
deliberately flat frame and recovered the frame after it. These results
measure applied geometry. Blinded fused-image comparisons, warning task
timings, calibrated physical captures, and hardware verification are tracked
in the [qualification plan](../../../pancake/docs/alignment-plan.md).

## Reproduce

Build the Pancake CLI with its pinned Rust toolchain from `pancake/` and build
the Lapstack CLI from its pinned source. Place the comparison checkouts and
outputs in the repository's ignored `artifacts/` directory. Use a new output
directory for each run. The measured Python environment was 3.13.2 with
`numpy==2.5.5`, `opencv-python-headless==5.1.0.95`, `openexr==3.5.5`,
`pillow==13.0.0`, `scipy==1.18.1`, `threadpoolctl==3.8.0`, and
`tifffile==2026.11.26`.

```sh
python research/experiments/alignment/measure.py \
  --pancake pancake/target/debug/pancake-cli \
  --lapstack artifacts/alignment-qualification/lapstack/target/release/lapstack \
  --openfocus artifacts/alignment-qualification/openfocus \
  --bokehforge-data "${BOKEHFORGE_DATA_ROOT:-$HOME/.local/share/pancake/datasets}" \
  --output artifacts/alignment-qualification/new-run
```

Omit `--bokehforge-data` to run just the generated cases. The script saves the
fixtures, raw diagnostics, selected presets, per-frame metrics, and paired
summary. Lapstack writes its reported transforms at the CLI's printed
precision. Its elapsed time includes fusion, so elapsed times from the
three tools should stay separate.

For the CPU sampler measurements, run `cargo build --locked --example alignment_sampler`
from `pancake/`. Pass `45` or `61` to the built executable. The 45.0 MP case
took 9.76 seconds and peaked at 1,151,132 KiB RSS. The 61.2 MP case took
12.71 seconds and peaked at 1,530,912 KiB RSS. These times cover the fractional
warp under a 1.65 GB working budget. The fixture checks tile boundaries,
an uncovered edge, and constant scene-linear highlights.
