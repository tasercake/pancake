# Pancake alignment qualification

Pancake keeps an uncertain or failed alignment at the frame's original
placement on the stack canvas. Parfait and Exposure Fusion continue using its
valid pixels. The result keeps the warning and applied geometry for inspection
and export. [Desktop guide](desktop.md#adjust-a-stack)

## Shipped implementation

| Area | Behavior | Evidence |
| --- | --- | --- |
| Resampling | Fractional alignment uses range-limited cubic interpolation with available source samples. Reductions use a band-limited filter scaled to the map at each pixel. Large sources stage only the pixels needed by each output tile. Slabs can reuse one overlapping warp within the registration budget. Older recipes retain bilinear sampling. | [Warp](../src/registration/kernels.rs) · [Source tiles](../src/registration/tiles.rs) · [CPU tests](../tests/cpu_registration_contract.rs) · [Large-raster fixture](../examples/alignment_sampler.rs) |
| Fit recovery | Registration considers several coarse peaks, seeds rotation and scale together, and refines accepted coarse estimates on finer proxies. Bounded full-resolution patches verify subpixel corrections. Mixed-aspect frames preserve their shape and can match independently verified patches in their common area. | [Estimator](../src/registration/estimate.rs) · [Native refinement](../src/registration/estimate/perspective/native.rs) · [Stack regressions](../tests/cpu_stack_plan.rs) |
| Auto and Perspective | Auto can choose an informative bracket reference, retain verified neighbors, and check alternate paths in the anchor's coordinates. Perspective requires a measurable held-out improvement over affine, distributed correspondences, and a stable projective map. The engine records each actual placement before fusion. | [Reference tracking](../src/job/registration.rs) · [Perspective verification](../src/registration/estimate/perspective.rs) |
| Valid pixels | Parfait excludes unsupported focus and blend weights through slab merging, depth, and attribution. Exposure Fusion preserves support through its pyramids and batch merges. A sole contributor supplies its registered color. The crop follows the applied footprints. If the common crop is too small, the result keeps its canvas and explains the margin issue. | [Coverage](../src/registration/overlap.rs) · [Parfait](../src/fusion/focus/parfait.rs) · [Exposure Fusion](../src/fusion/exposure/coverage.rs) |
| Warnings and recovery | Start stack and Batch check sources through the shared engine. Live updates report frame findings. The selected result shows a compact warning with the affected frames, attempted references, placement, and next actions. The user can inspect the source and reference, compare the original and applied alignment at the same zoom and pan, and retry the frozen bracket. The preceding result remains available. | [Shared workspace](../crates/pancake-workspace/src/workspace.slint) · [Job events](../src/job/events.rs) · [Browser tests](../scripts/test-web.mjs) |
| Applied geometry | Results, caches, project recipes, CLI observations, attribution, and retouch use the recorded geometry. Saved donor metadata records its sampler, original coordinates, and crop. Older affine records remain readable. | [Project geometry](../src/project.rs) · [Frame review](../src/job/review.rs) · [Retouch project](../src/retouch/project.rs) |
| Manual correction | Preview horizontal and vertical shifts at the same zoom and pan. Applying a shift to a completed result creates a new variant from its verified originals, saved affine or perspective maps, and recorded sampler. Earlier shifts remain part of the new variant. | [Comparison](../crates/pancake-workspace/src/alignment_review.rs) · [Replay](../src/job/registration/replay.rs) |

## Qualification and rollout

The [reproducible alignment experiment](../../research/experiments/alignment/)
measures landmark error on the applied map and counts original-placement
fallbacks. Run it against the pinned Lapstack and OpenFocus revisions on
identical ordered inputs. Freeze the comparator choices on development
scenes. Report default choices and the stronger supported choices separately.
Use independent landmarks and crop masks. Include calibrated optical
brackets with capture setup held out by lens and scene.

| Area | Target before promoting Auto |
| --- | --- |
| Analytic geometry | Median landmark error ≤ 0.20 px and P95 ≤ 0.50 px on observable rigid, breathing, and affine fixtures. |
| Difficult geometry | At least 30% lower median scene P95 error and 50% fewer unflagged frames with P95 above 2 px than the stronger pinned comparator. Recover at least 95% of controlled frames with sufficient evidence. |
| Image area and detail | At least 99% of the independently computed valid crop, zero contribution from unsupported samples, and a 2:1 blinded win ratio among non-ties on difficult stacks. Use clean controls to check for seams, halos, and distortion. |
| Warning usability | At least 90% of participants identify the affected frame and a valid next action within 20 seconds. Against the stronger comparator, improve 20-second completion by 20 percentage points or halve the median time with at least equal completion. |
| Resources | On clean 24 MP CPU stacks, aim for P95 time within 25% of the current release. Track time to first preview, working set, and pause and cancel responsiveness. Verify long native CPU, physical GPU, and browser stacks at their platform budgets. |

After the global fit qualifies on the calibrated cohort, evaluate bounded
radial breathing and regularized local correction on 3D scenes. Check
occlusion, thin structures, foldover, and contributor accuracy. Preserve
the verified global map wherever local evidence is weak. Promote Auto for new
stacks after the quality and usability gates pass.
[Measurement protocol](../../research/03-measurement/benchmark-design.md) ·
[Stackroom runners](../../bokehforge/docs/review.md) ·
[Platform checks](../DEVELOPING.md#tests-and-assurance)
