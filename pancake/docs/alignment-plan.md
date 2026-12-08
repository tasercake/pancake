# Pancake alignment improvement plan

When a fit fails, Pancake keeps the frame at its original position on the
stack canvas and continues fusion. The finished result shows a compact warning
with the affected frame, the attempted reference, the reason, and an action
that helps the photographer investigate. Alignment quality and warning
usability are qualified separately against the pinned Lapstack and OpenFocus
revisions. [Workspace design](../../DESIGN.md)

## Implemented foundation

| Area | Current behavior | Evidence |
| --- | --- | --- |
| Result warnings | The selected result shows a collapsed warning. Hover or focus shows the first affected frame. Click, tap, or keyboard activation opens the affected frames and their next actions. **Show source** and **Show reference** leave the next stack's source membership intact. Clean results omit the warning. | [Shared workspace](../crates/pancake-workspace/src/workspace.slint) · [Browser interaction tests](../scripts/test-web.mjs) |
| Uncertain and failed fits | The job records disabled alignment, reference frames, verified identity, aligned frames, and original-placement fallbacks. It retains the applied source map and emits ordered outcomes in completion observations. Recoverable fit and warp failures use original placement when fusion can consume it. | [Job registration](../src/job/registration.rs) · [Completion observations](../src/job/events.rs) |
| Sequential references | In **Previous** mode, only a successfully applied fit advances the reference. A flat frame stays in fusion while the next frame can match the last trusted source. Desktop and browser expose reference choice and higher precision under **Advanced settings**. | [Reference tracking](../src/job/registration.rs) · [Shared settings](../crates/pancake-workspace/src/presentation.rs) · [Stack regressions](../tests/cpu_stack_plan.rs) |
| Common crop | The crop is based on the actual source footprints. Identity retains the canvas and one-sided shifts keep the shared area. A missing common crop keeps the full result and shows **Crop limited**. | [Overlap geometry](../src/registration/overlap.rs) · [Crop integration](../src/job/stream.rs) |
| Coverage-aware fusion | The applied source map determines valid pixels, including original placement after a failed fit. Parfait excludes unsupported focus estimates and blend weights through slab merging, depth estimation, and source attribution. Exposure Fusion carries valid support through its pyramids and batch merges. A sole contributor supplies its original registered pixel. | [Coverage geometry](../src/registration/overlap.rs) · [Parfait](../src/fusion/focus/parfait.rs) · [Exposure Fusion](../src/fusion/exposure/coverage.rs) · [Stack regressions](../tests/cpu_stack_plan.rs) |
| Mixed aspect ratios | Sources are centered and scaled uniformly on the first-frame canvas. A fit that would compare stretched proxies uses original placement with an explanation. Result details and JSON reviews report partial coverage on the full canvas. | [Source placement](../src/job/registration.rs) · [Review metadata](../src/job/review.rs) |
| Pair estimation | The estimator can accept small measurable gains, evaluates breathing candidates within their scale limit, and preserves useful HDR texture. Reduced thumbnails integrate the source footprint before smoothing. | [Estimator](../src/registration/estimate.rs) · [Proxy kernels](../src/registration/kernels.rs) · [CPU registration tests](../tests/cpu_registration_contract.rs) |
| Fit validation | Candidate and original placement are compared on identical valid pixels. Search includes the outer bands when the interior lacks detail or fails to verify a fit. A weak fine-proxy match can recover at one of four reduced levels if both fitted directions agree across the frame. Motion limits use the reference center. | [Estimator](../src/registration/estimate.rs) · [Browser worker checks](../scripts/test-web.mjs) |

The warning belongs to the retained stack that produced it. The CLI prints
per-frame fallbacks to stderr and keeps its progress output separate. An
unreadable source, cancellation, or a runtime failure that prevents fusion
follows the job's existing error contract.
[CLI reporting](../crates/pancake-cli/src/main.rs) · [Job lifecycle](../src/job/lifecycle.rs)

## Remaining implementation

### 1. Qualify resampling

- Evaluate a support-aware cubic resampler for fractional motion and
  band-limited sampling for aligned reduction. Evaluate reuse of warped
  originals across slab overlaps within the working budget. Test highlights,
  edge overshoot, fine detail, and 45–61 MP inputs.
  [Warp and limits](../src/registration/kernels.rs) · [Fusion pipeline](../src/job/stream.rs)

### 2. Refine and validate fits across resolutions

- Use the fallback pyramid to seed refinement back through finer levels.
  Refine on bounded full-resolution tiles. Keep several coarse
  phase-correlation peaks and seed rotation and scale when useful. Jointly
  refine model parameters with robust weights and locally normalized
  intensity or gradient evidence.
  Check moving-scene and exposure-bracket cases for clipping and occlusion.
- Require distributed evidence from independently sampled cells and reject
  poorly constrained axes. Apply held-out residual and forward–reverse checks
  to distinguish small motion from repeated texture across all fit paths.
  Score after any model downgrade and keep the simplest fit that passes.
- Apply the breathing bound per capture step and compose the limits when
  using a farther reference. Preserve the intended geometry of rigid and
  similarity models across rounded or nonuniform proxy grids. Use partial
  proxy support to estimate mixed-framing fits without stretching.
  [Direct and feature-based alignment](https://www.microsoft.com/en-us/research/publication/image-alignment-and-stitching-a-tutorial/)
  · [ECC reference](https://pubmed.ncbi.nlm.nih.gov/18703836/)

### 3. Recover through alternate references and perspective change

- Keep a fixed anchor and a bounded set of verified nearby references.
  In **Auto**, select a reference using shared informative coverage across
  the sweep. Verify links against multiple neighbors and the anchor, use
  cycle consistency to detect drift, and fit stable source-to-anchor maps.
  Keep capture order for fusion and record each applied map before its
  preview or slab pass consumes it.
- Add a projective model with deterministic feature initialization when
  direct matching cannot start. Verify distributed correspondences,
  denominator safety, spatial support, and improvement over affine before
  applying it. Keep a portable shared implementation under the existing
  dependency policy. [Scale-invariant features](https://www.cs.ubc.ca/~lowe/papers/ijcv04.pdf)
  · [Dependency policy](dependency-policy.md)
- Evaluate bounded radial breathing and regularized local correction on
  real and synthetic 3D scenes after the global fit qualifies. Use the
  verified global map where local evidence is weak. Test occlusion, thin
  structures, local foldover, and contributor accuracy before enabling
  spatial correction. [Macro motion and visibility](../../research/06-synthetic-generation/pipeline-design.md)

### 4. Extend diagnostics and saved provenance

- Publish live outcome changes over the existing job event channel and
  send current state when a view reconnects. Keep completed diagnostics
  attached to the exact result. Use versioned applied maps and preserve
  older affine recipes, their sampling, and crop coordinates on reopen.
  Update depth, retouch projection and source relinking alongside new maps.
- Add a linked comparison of source and applied geometry, and open a retry
  from the result's frozen source list and settings. Suggest a different
  reference or model only when the evidence supports the change. Preserve
  the previous result so both can be reviewed or exported.
  [Job lifecycle](../src/job/lifecycle.rs) · [Retouch project](../src/retouch/project.rs)
  · [Export workflow](export-plan.md)

## Qualification and rollout

Lapstack `33aa58b` supplies full-resolution multiscale alignment, projective
fits, and a coverage crop. OpenFocus `8c4cb21` supplies multiscale similarity,
SIFT/RANSAC homography, projective ECC, and structured alignment diagnostics.
Compare the pinned versions on identical ordered inputs. Use matched models
for analytic tests and freeze each competitor's best supported preset on the
development split. Report native defaults separately.
[Lapstack estimator](https://github.com/ragtux/LAPSTACK/blob/33aa58b9f3d8d4280873cfc8d44288c106d926c3/crates/lapstack-core/src/align.rs)
· [OpenFocus modes](https://github.com/Xinzhe99/OpenFocus/blob/8c4cb21085185b41608e32622c2ae3bfd9d344dd/core/algorithms.py#L398-L415)
· [OpenFocus diagnostics](https://github.com/Xinzhe99/OpenFocus/blob/8c4cb21085185b41608e32622c2ae3bfd9d344dd/core/registration.py#L1134-L1163)

- Use deterministic BokehForge fixtures and calibrated real stacks. Cover
  small motions, cumulative breathing, perspective, changing focus,
  peripheral and repeated detail, HDR, broken reference links, mixed
  framing, occlusion, and low or empty overlap. Freeze a holdout by scene
  and lens or capture setup. Keep every completed stack and report all
  failures. Measure in a fixed evaluation grid using independent landmarks
  or rendered geometry. Count the actual map for every fallback and report
  usable coverage alongside residuals.
- Include blinded delivered-stack comparisons and tasks that ask users to
  identify an affected frame, explain how Pancake used it, and recover or
  export. Test desktop and browser with keyboard, pointer, and touch.
  Record time to first preview, full stack time, working set, numerical
  agreement, and pause or cancel responsiveness. [Measurement protocol](../../research/03-measurement/benchmark-design.md)
  · [Stackroom runners](../../bokehforge/docs/review.md)

Freeze release thresholds and presets before opening the holdout. Use
these initial targets to design the comparison and publish scene-level
paired uncertainty intervals.

| Area | Target before promoting Auto |
| --- | --- |
| Analytic geometry | Median landmark error ≤ 0.20 px and P95 ≤ 0.50 px on observable rigid, breathing, and affine fixtures. |
| Difficult geometry | At least 30% lower median scene P95 error and 50% fewer unflagged grossly wrong frames than the stronger pinned comparator. Use > 2 px verified landmark P95 as the initial gross-error threshold. Recover at least 95% of controlled frames with sufficient evidence. |
| Image area and detail | At least 99% of the independently computed valid crop, zero contribution from invalid samples, and a 2:1 blinded win ratio among non-ties on difficult stacks. Check clean controls for new seams, halos, or distortion. |
| Warning usability | At least 90% of participants identify the affected frame and a valid next action within 20 seconds. Against the stronger comparator, improve completion at 20 seconds by 20 percentage points or halve median time with at least equal completion. |
| Resources | On clean 24 MP CPU stacks, aim for P95 time within 25% of the current release. Stay within verified platform budgets and exercise long native CPU, physical GPU, and browser stacks. |

Promote Auto for new desktop and browser stacks when the quality and
usability gates pass. Saved recipes replay their recorded settings and maps.
Run the headless, shared workspace, desktop, and browser checks, then
qualify physical GPU and platform paths before release.
[Verification commands](../DEVELOPING.md#tests-and-assurance)
