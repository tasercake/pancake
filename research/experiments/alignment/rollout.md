# Alignment rollout qualification

**Decision.** Keep Auto opt-in and keep bounded radial and local corrections
experimental. The automatic reference mode passed the controlled geometry
checks. The calibrated clips and fused-image comparison did not meet the
release goals. Automated measurements and keyboard actions supplied the
evidence for this run. Participant preferences and task times were unmeasured.

## Geometry

The published eight-scene benchmark reproduced on main at `ae3ada2`. One
occluded frame still used original placement. Auto now compares conflicting
maps on the same visible anchor regions in both directions. The regression
covers an unmoving foreground occluder that biases a nearby reference. A
conflict without adequate shared evidence still uses original placement and
produces a recoverable warning.

The fresh analytic holdout contained 24 scene seeds and 45 moving frames with
observable geometry. Three deliberately flat frames are outside that recovery
denominator. A recovery requires an accepted map and landmark P95 at most
2 px. Scene P95 is the largest moving-frame P95. Comparator presets were
selected on the separate development scenes. The automatic-reference results
are expressed relative to the first original for a common coordinate system.
[Published benchmark and comparator revisions](README.md)

| Method | Median scene P95 | Unflagged frames above 2 px |
| --- | ---: | ---: |
| Pancake Auto on the earlier main | 0.137 px | 0 |
| Pancake Auto with the updated verifier | 0.096 px | 0 |
| Lapstack Similarity (CLI default) | 1.765 px | 21 |
| Lapstack Projective (development selection) | 1.315 px | 16 |
| OpenFocus Homography (CLI default and development selection) | 0.741 px | 2 |

Auto recovered 45 of 45 observable frames, up from 42 of 45 on the earlier
main. Its rigid, breathing, and affine fixtures reached a worst frame median
of 0.050 px and a worst frame P95 of 0.128 px. All 24 independently audited crops
retained the largest supported rectangle with zero unsupported pixels. The
first-reference control recovered 44 of 45 and had one unflagged affine error
of 5.824 px P95.

On the three rendered D31 controls with imposed shifts, the median scene P95
was 0.168 px for Pancake, 0.265 px for Lapstack Similarity, 0.307 px for
Lapstack Projective, and 0.516 px for OpenFocus Homography. Only Lapstack
Projective had an unflagged error above 2 px, on one frame.

### Calibrated camera captures

Six fixed-zoom focus ramps came from distinct InFlux scenes across the Canon
and Fujinon lenses. The author-calibrated camera intrinsics initialize local
tracking. Forward and reverse tracking then establish widely distributed
landmarks independently of the compared registration maps. This includes
viewpoint and scene motion that the intrinsic calibration alone does not
explain. The 768-pixel-wide evaluation keeps every clip and every unavailable
observation. [InFlux dataset](https://huggingface.co/datasets/princeton-vl/InFlux-Real/tree/b39c3a09134814e26644f0b2b0692d053d4ca9f4) · [Calibration methodology](https://influx.cs.princeton.edu/methodology/)

Only 7 of 18 moving frames retained enough distributed tracks. Across the
four clips with observable frames, Pancake's scene P95 ranged from 5.706 to
29.767 px. Lapstack Projective beat Pancake on two of those clips and OpenFocus
Homography beat it on three. This cohort tests cinema lenses and scene motion.
A calibrated macro capture cohort would be needed to establish transfer to
macro stacking.

## Automated fused-image comparisons

Twelve independent InfinigenDefocus scenes supplied complete nine-frame
focus sweeps and separately rendered all-focus references. The experiment
imposed known camera motion and used a common cubic interpolator and Parfait
fusion so the compared alignments drive the differences. Its fixed interior
region and known-motion and unaligned controls remain part of every scene.
A quantitative win requires at least 5% lower linear-light edge-gradient
error, RGB mean absolute error within 0.01 of the other result, and at least
99% shared support. [BokehForge dataset guide](../../../bokehforge/docs/data.md)

| Comparator | Pancake wins | Losses | Ties |
| --- | ---: | ---: | ---: |
| Lapstack Projective | 2 | 8 | 2 |
| OpenFocus Homography | 8 | 1 | 3 |

The Lapstack comparison missed the plan's 2:1 target even under this
automated criterion. The known-camera control improved edge-gradient error
over the unaligned control on every scene.

## Radial and local correction

Six deterministic scenes put fine wires and a wider object in front of a
second textured depth. The prototypes fit a bounded radial residual and a
regularized local grid from reciprocal image matches. They select candidates
using separate observed tiles and a positive Jacobian guard. Evaluation uses
the projected surfaces and their independently rendered contributor labels.

| Model | Median scene P95 | Median thin-structure P95 | Median wrong contributor area |
| --- | ---: | ---: | ---: |
| Global | 2.289 px | 3.200 px | 1.353% |
| Radial | 0.224 px | 3.407 px | 1.476% |
| Radial plus local grid | 0.393 px | 3.358 px | 1.462% |

The prototypes improved full-image error on several scenes. Both worsened
median thin-structure error and contributor accuracy. In one combined case,
the held-out image-match guard approved both maps while their true error
increased. This is sufficient evidence to keep the prototypes out of the
stacking pipeline.

## Long stacks and warning recovery

| Platform | Frame dimensions | First preview | Completed stack | Pause acknowledgement | Cancel acknowledgement |
| --- | --- | ---: | ---: | ---: | ---: |
| Native CPU | 6,000 × 4,000 | 6.25 s | 110.39 s | 0.82 ms | 470 ms |
| Native RTX 3090 | 6,000 × 4,000 | 3.28 s | 33.67 s | 0.59 ms | 79 ms |
| Chromium WebGPU on RTX 3090 | 3,072 × 2,048 | 2.59 s | 125.76 s | 55.60 ms | 63 ms |

All three 40-frame jobs kept the flat original at its original placement and
completed. Native peak process RSS was 2,655,316 KiB on CPU and 2,034,920 KiB
on the RTX 3090. Browser figures cover worker events. The WebGPU buffer limit
was 2,147,483,644 bytes. Native GPU oracles and the hardware browser codec,
export, and checkpoint checks also ran through the physical device. The host
used verified extraction of the matching driver libraries for the test
processes. [NVIDIA driver archive](https://download.nvidia.com/XFree86/Linux-x86_64/580.178.04/)

Four paired clean native CPU runs used the same three 24 MP originals,
automatic reference selection, and CPU affinity. The median end-to-end time
was 7.690 s on the earlier main and 7.665 s with the new verifier. The sample
P95 was 8.22 s and 8.03 s respectively. This small sample showed no increase
against the plan's 25% limit.

The browser fixture opened the compact warning by keyboard, identified the
source and cause, and opened the exact original in 91 ms of scripted
interaction. It also verified that Retry submits the recorded inputs and
settings. On a real Linux result with two warnings, the scripted AT-SPI
check reached the second frame's comparison by tabbing through the panel.
That focused run took 0.72 s. Human navigation and comparative warning
usability remain unmeasured.

## Reproduce

Use the pinned tool and Python environment from the
[geometry benchmark](README.md#reproduce). Set `pancake_cli` and `lapstack_cli`
to the built executables, `openfocus_source` to the pinned checkout,
`data_root` to the shared BokehForge dataset directory, and `run` to a fresh
directory under `artifacts/`. To replay the earlier main, build the CLI from
`ae3ada2` and pass that executable to the same analytic command. The clean CPU
timings used the first three generated resource inputs in an 8-bit TIFF stack
with Auto alignment and automatic reference selection.

```bash
common=(--pancake "$pancake_cli" --lapstack "$lapstack_cli" --openfocus "$openfocus_source")
directory=research/experiments/alignment
python "$directory/measure.py" "${common[@]}" --suite rollout --pancake-reference auto --output "$run/geometry"
python "$directory/optical.py" "${common[@]}" --data-root "$data_root" --output "$run/optical"
python "$directory/fused_quality.py" "${common[@]}" --data-root "$data_root" --output "$run/images"
python "$directory/local_geometry.py" --pancake "$pancake_cli" --output "$run/local"
python "$directory/resource_inputs.py" --output "$run/resources"
```

Build the native worker benchmark from `pancake/` with
`cargo build --release --locked --example alignment_capacity`. Pass `cpu` or
`gpu` and the ordered `"$run"/resources/inputs/frame-*.tif` files. For hardware
browser verification, use the packaged browser build and run
`node --test --test-name-pattern='40-frame Auto stack' scripts/test-web.mjs`
with a physical WebGPU adapter. [Platform checks](../../../pancake/DEVELOPING.md#tests-and-assurance)
