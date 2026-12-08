# Pancake alignment improvement plan

Pancake should align difficult focus sweeps and exposure brackets with
subpixel accuracy, preserve the available image area, and make it easy to
diagnose and recover from an uncertain fit. **Every decodable frame still
participates in fusion when alignment is uncertain or unavailable.** The result
carries a compact warning when alignment needs attention. The user can inspect
the affected photos, see what Pancake applied, and decide whether to retry.

The plan covers the shared registration and fusion path, desktop and browser
interaction, CLI diagnostics, and qualification against Lapstack and OpenFocus.
It uses the shared workspace conventions for controls, focus, and asynchronous
state. [Workspace design](../../DESIGN.md)

## Baseline and comparison

The audit at Pancake `5a53f81` found that a true shift of (+1.25, −0.75) px
returned identity at both precision settings. Lapstack and OpenFocus recovered
the shift with each constrained to translation. A flat frame broke the
previous-frame trajectory. A breathing fit was scored before its scale was
clamped, dropping measured correlation from about 1.00 to 0.44. Auto-crop
returned the full 128 × 128 canvas after a sequence of shifts left about 64 px
of common width. A separate pair isolated sample-lattice aliasing at reduction
factor four, and an OpenEXR pair isolated clipping of useful HDR texture.
These controlled cases establish specific failure modes. Recreate them as
versioned fixtures in the first milestone.
[Pair estimator](../src/registration/estimate.rs)
[Thumbnail sampling](../src/registration/kernels.rs)
[Crop and fusion](../src/job/stream.rs)

| Baseline | Capability to match | Opportunity for Pancake |
| --- | --- | --- |
| Pancake | The same registration geometry feeds fusion and source inspection across native and web. The CLI offers rigid, breathing, similarity, and affine models with three reference choices. | Keep a record of the applied fit, recover small motions and broken trajectories, and expose the decisions in the shared workspace. |
| Lapstack `33aa58b` | It refines through a Gaussian pyramid to full resolution by default, offers projective alignment and several resamplers, and computes an asymmetric crop from valid coverage. Its sequence follows the previous aligned frame. | Verify competing hypotheses on independent regions, recover through alternate references, and use coverage throughout fusion. [Estimator and crop](https://github.com/ragtux/LAPSTACK/blob/33aa58b9f3d8d4280873cfc8d44288c106d926c3/crates/lapstack-core/src/align.rs) · [Sequential reference](https://github.com/ragtux/LAPSTACK/blob/33aa58b9f3d8d4280873cfc8d44288c106d926c3/crates/lapstack-core/src/stack.rs#L511-L529) |
| OpenFocus `8c4cb21` | It offers a multiscale similarity search, SIFT/RANSAC homography, ECC, a combined route, and per-frame diagnostics with a failure policy. | Select the supported model and reference automatically, surface the consequence of each fallback inside the result, and make comparison and retry available from the warning. [Modes](https://github.com/Xinzhe99/OpenFocus/blob/8c4cb21085185b41608e32622c2ae3bfd9d344dd/core/algorithms.py#L398-L415) · [Similarity solver](https://github.com/Xinzhe99/OpenFocus/blob/8c4cb21085185b41608e32622c2ae3bfd9d344dd/core/openfocus_alignment.py#L831-L914) · [Fit diagnostics](https://github.com/Xinzhe99/OpenFocus/blob/8c4cb21085185b41608e32622c2ae3bfd9d344dd/core/registration.py#L1134-L1163) |

## Keep the result usable

### Record the outcome of each fit

Give the shared job one alignment record per ordered source, keyed by its
stable source identity and ordinal. Record the requested and applied model,
reference source, actual reference-to-source mapping, usable overlap, fit
evidence where measurable, and a reason code when the job falls back. Store the
original placement independently so the job can reuse it when a warp is
unavailable. Use applied geometry in the result viewer and keep fit
hypotheses in the diagnostic record.

| Outcome | Geometry used by fusion | Result detail |
| --- | --- | --- |
| Reference or confirmed unchanged | Original placement on the result canvas | A confirmed identity is an ordinary aligned outcome. |
| Aligned | Accepted map and coverage | Record the model and reference that earned acceptance. |
| Limited alignment | A simpler or bounded map that independently passed validation | Identify the motion the map could fit and the part that remains uncertain, when measurable. |
| Unaligned | Original placement and its geometric coverage | Keep the source in fusion. Describe the failure and show which source was used. |
| Disabled | Original placement | Respect the chosen setting. |

An unobservable pair is unaligned even if its fallback matrix equals a
confirmed identity. Exhausted fit attempts, unsupported motion, and an
alignment-only memory or warp error take the nonblocking fallback path. When
the source can be fused at its original placement, restore that placement and
its coverage before continuing. An unreadable source, a cancelled job, and a
compute failure that prevents fusion follow the existing job contract. Check
cancellation between bounded registration work units and before trying a
fallback. [Job registration](../src/job/registration.rs)
[Job lifecycle](../src/job/lifecycle.rs)

Commit the applied geometry and outcome together before consuming a source in
fusion. Freeze them in the finished result and use exactly that geometry for
depth, source inspection, retouch, crop, and delivery. Publish outcome deltas
on the existing job event channel when they change. Key live messages by job
generation and completed reports by result identity. On reconnect, send
current progress and alignment state over the same channel. In the CLI, write a
compact summary to stderr and add ordered frame records to the existing
structured completion event. Use the result's copy of the report in the workspace.
[Stack result](../src/job/mod.rs) · [Completion records](../src/job/events.rs)
· [Web worker](../crates/pancake-web/src/worker.rs)

### Show a small warning beside the result

- Show a compact warning button, collapsed by default, in the selected
  result's status area. Use a warning symbol and a short label such as
  **2 frames unaligned**,
  **Alignment limited**, or **Crop limited**. The accessible name includes
  the affected count and the fact that the stack completed. One button can
  summarize several issues. The details give the separate counts. Keep the
  image, result selection, and export controls available. Use readable text
  with the warning symbol and a visible focus outline in both themes.
- Hover or keyboard focus shows the first affected frame, its reason, and
  what Pancake used. For example, **Frame 8 · DSC_0048.tif. Too little shared
  detail. Used at its original position. 1 more frame.** Click, tap, or
  press Enter to open a persistent popover with all affected frames and their
  next actions. Allow Escape and outside
  dismissal, return focus to the warning on keyboard dismissal, and preserve
  the preview state. Keep the popover usable at narrow widths and at increased
  text scale. Live jobs can update the count without moving focus or
  announcing every frame. Announce the completed warning summary once.
- Start with the affected frames, grouped by observed reason and listed in
  capture order. Show frame number and filename, the reference attempted,
  what was applied, and one concrete next action. Offer **Show source** and a
  linked before/after or blink view where matching evidence can be inspected.
  A row can expand to show verified displacement or overlap, the alternate
  reference tried, and the measured residual when it changes the decision.
  Thresholds and raw scores are useful in the diagnostic record.
- Keep the warning attached to the result that produced it across result
  switches, export, and save or reopen when the project carries stack
  provenance. Keep hover text dismissible, hoverable, and persistent while in
  use. A successful retry opens a separate result tied to its source
  selection and settings. An explicit source omission is a new stack
  operation. [Shared workspace](../crates/pancake-workspace/src/workspace.slint)
  · [Accessible hover and focus behavior](https://www.w3.org/WAI/WCAG22/Understanding/content-on-hover-or-focus.html)

| Evidence available | Example row | Action to offer |
| --- | --- | --- |
| Too little shared detail | **Frame 08 · DSC_0048.tif.** Too little detail in common with frame 07. Used at its original position. | **Show source.** Offer **Use as reference** on a sharper adjacent frame with verified overlap. If the frame is fully blurred, show it for the user's decision. |
| Competing matches | **Frame 12 · DSC_0052.tif.** Two positions fit the repeated pattern. Used at its original position. | Offer **Try another reference** if the alternate introduces distinct shared detail. Show the plausible regions in the comparison when available. |
| Model too restrictive | **Frame 24 · DSC_0064.tif.** Translation left a consistent scale difference. Applied the verified translation. | Offer **Retry with Breathing** when the measured residual supports scale, or **Retry with Auto** when a more general supported model is warranted. |
| Insufficient overlap or mixed framing | **Frame 32 · DSC_0072.tif.** Too little shared area for a reliable fit. Used its original placement. | **Show overlap** and identify the mismatched framing. Offer an alternate reference only when it increases support. |
| Alignment resource limit | **Frame 41 · DSC_0081.tif.** The alignment warp exceeded the available memory. Used its original placement. | Offer a smaller alignment workload only when it can address the measured limit. For a full-size warp limit, explain that reducing input size or using a capable device addresses it. |
| Crop limited | **Common area unavailable.** Output includes areas covered by only part of the stack. | **Show coverage** to inspect the available image area. |

Make actions conditional on source availability and actual fit evidence.
Describe the observed mismatch when the cause is uncertain. Retry starts with
the affected result's ordered sources and parameter choices and makes the
proposed change visible before launch. Expose reference choice and precision
under advanced alignment settings on both frontends. Use matching frame
numbers, outcomes, and reasons in the CLI. [Desktop and browser settings](../crates/pancake-workspace/src/presentation.rs)
· [Browser job messages](../crates/pancake-workspace/src/browser/session/jobs.rs)

## Improve registration

### Use a real image pyramid and verify at source resolution

1. Establish a pixel-center coordinate convention shared by decoder,
   estimator, and warper. Normalize decoded orientation first. Choose a
   recorded reference grid and use aspect-preserving placement and an
   explicit valid footprint for mixed framing. Keep the reference-to-source
   map correct at every pyramid scale, including odd dimensions and wide
   panoramas. Enforce rigid and similarity constraints in full-resolution
   coordinates.
2. Build a band-limited, progressively reduced pyramid. Use a contiguous
   separable filter or area reduction before decimation. Form luminance and
   stable gradients from finite working samples. For HDR and exposure
   brackets, use robust local normalization with saturation and shadow
   support weights, preserving unclipped information through the pyramid.
   Validate against different exposure gains, clipping, and spatially
   changing defocus.
3. Preserve several distinct phase-correlation peaks and an identity prior.
   Start rotation and scale from a bounded coarse search when the requested
   model needs them. Score the actual valid overlap of each candidate in
   spatially distributed cells. Carry multiple hypotheses forward when
   their coarse scores are close. Keep gradients and locally normalized
   intensity available so defocused areas contribute only the agreement
   they can support.
4. Jointly refine the transform across pyramid levels with a robust loss
   and a bounded optimizer. Evaluate all fitted parameters together.
   Refine the candidate on deterministic, full-resolution samples from
   informative tiles. Use the precision control to change this sampling
   budget and termination tolerance. Reuse device buffers and return
   compact summaries per batch. [Current estimator](../src/registration/estimate.rs)
   · [Current spectral seed](../src/registration/spectral.rs)
   · [Direct and feature-based alignment reference](https://www.microsoft.com/en-us/research/publication/image-alignment-and-stitching-a-tutorial/)
   · [ECC reference](https://pubmed.ncbi.nlm.nih.gov/18703836/)

### Validate the geometry that will be applied

Fit the breathing scale inside its bound and measure translation at the
reference center. Define the scale constraint as a fraction per adjacent
capture. Apply the bound across elapsed steps when matching a farther
reference, using composed scale limits. Score the exact applied map after any
model downgrade or numerical adjustment. Measure overlap, independent
support across the image, residual on held-out tiles, agreement with competing
solutions, and forward–reverse consistency when affordable.

Use parameter uncertainty to decide whether evidence supports a small motion.
Permit subpixel moves when spatially separated evidence agrees and the
estimated displacement is identifiable. Detect underconstrained axes and
repetitive patterns through the fit and competing peaks. Compare proposals
on shared valid support. Validate both the amount and spatial spread of
that support independently, so a tiny well-matched patch cannot overwhelm a
larger credible fit. Select the simplest adequately supported model and
calibrate acceptance using correctness and coverage on the development split.
[Current plausibility and confidence checks](../src/registration/estimate.rs)

### Recover across a focus sweep

- Keep **First** and **Middle** as explicit anchor choices. For **Previous**,
  advance trusted references on verified fits. Search the last trusted
  neighbor and the fixed anchor when a pair fails. Retry in a bounded
  radius tied to how far apart the frames are in the capture sequence.
- In **Auto**, sample reference candidates across capture order and choose
  an anchor using shared informative coverage, fit connectivity, and
  centrality in the sweep. Add matching constraints from adjacent,
  nearby, and anchor frames. Use robust, weighted optimization to check
  cycles and reduce accumulated drift, applying a single final inverse map
  per source. Strong links can bridge a textureless frame. Mark unresolved
  frames individually. Keep source order for fusion and use a fixed budget
  of candidate neighbors and retained proxies.
- Plan compact geometry before fusion where multi-reference optimization
  needs it. Carry the existing streaming path for explicit modes and
  resource-constrained jobs, using bounded reference recovery. For the
  planning pass report **Aligning frames**. Start progressive fusion after
  each submitted source has final geometry for its generation. Reuse the
  same plan for slab overlaps, previews, and downstream inspection. Check
  pause and cancellation between decodes, fit batches, graph iterations,
  and warp tiles. [Registration and reference ownership](../src/job/registration.rs)
  · [Streaming fusion](../src/job/stream.rs)

### Add projective and spatial correction in stages

Add a projective model for verified perspective change with enough distributed
correspondences, stable denominators, and no foldover across the usable region.
Use deterministic multiscale keypoint matching and robust consensus as a
fallback on cases where direct matching cannot initialize. Require independent
improvement over affine before Auto applies a projective map. Qualify the
descriptor and matcher for strongly defocused, low-texture and repetitive
subjects. Implement shared portable math or use a dependency that passes the
workspace's existing review. [Scale-invariant feature reference](https://www.cs.ubc.ca/~lowe/papers/ijcv04.pdf)
· [Dependency policy](dependency-policy.md)

Evaluate spatial correction on held-out 3D macro and hand-held scenes after
the global path passes its gates. Fit bounded radial breathing or a smoothly
regularized mesh residual only where independent patches support it. Keep
local motion separate from occlusion and differences in focal visibility.
Require positive local Jacobians, coherent tracks, and gains on regions held
out of the fit. Use the verified global map in unsupported regions. Surface
residual local motion when the scene provides insufficient correspondence.
Ship a spatial correction only when it improves geometry without eroding fine
structures or selection accuracy. [Macro motion and visibility model](../../research/06-synthetic-generation/pipeline-design.md)

## Apply coverage throughout fusion

- Carry the geometric validity of each mapped source, including original
  placement after a failed fit. Use analytic footprints or bounded tile/row
  masks. Track both in-bounds samples and usable interpolation support.
  Keep unavailable source samples out of focus and exposure weights,
  pyramid reductions, depth, and contributor provenance. Normalize
  supported values where filters meet a coverage edge. Use the reference
  contribution where only it covers a pixel. Display uncovered regions
  explicitly where the selected canvas can contain them.
- Derive auto-crop from the largest usable pixel-aligned rectangle in the
  actual common footprint. Use the full rectangle for identity and for
  transforms whose samples all remain inside the source. Permit asymmetric
  cropping and keep crop offsets in result coordinates. If no usable common
  region exists, keep the masked full result and attach **Crop limited**.
  The coverage view identifies single-frame and uncovered areas. Use the
  same geometry for manual crop and exported bounds.
- Resample each input at most once into the fusion grid. Evaluate a
  support-aware cubic kernel for normal fractional motion and a band-limited
  kernel when shrinking. Check luminance detail, color, highlights, halos,
  and overshoot together. Use the proper working transfer function for
  interpolation. Measure peak host and device allocations independently.
  Reuse the original upload and compute masks and warps in bounded tiles.
  Align common 45–61 MP inputs when the job budget supports fusion, and
  exercise the alignment-only memory fallback when it does not.
- Introduce a versioned applied map when moving beyond affine. Extend
  pixel-to-source inspection, retouch source projection and relinking,
  depth bounds, and source attribution to consume it. Load older affine
  recipes using their stored placement, sampling and crop. Save new
  provenance against the exact result. Any new rendered artifact follows
  the shared export contract. [Warp and limits](../src/registration/kernels.rs)
  · [Retouch project](../src/retouch/project.rs)
  · [Export plan](export-plan.md)

## Qualification against Lapstack and OpenFocus

### Fixtures and fair comparisons

- Add small deterministic fixtures for identity, fractional shifts, off-center
  rotation and shear, combined breathing and translation, transformations just
  inside and outside bounds, perspective, alternating sharpness, peripheral
  texture, repeated detail, flat frames, HDR, and input lattice aliasing.
  Include drift and broken links in long and reversed sweeps, one-sided
  overlap and empty intersection, mixed framing, and injected resource,
  pause, and cancellation paths.
- Use BokehForge for seeded motion and recorded pixel mappings, visibility
  masks, and independently placed landmarks. Include calibrated rail and
  tripod captures, handheld macro, deep defocus with complementary sharp
  regions, large bright/dark brackets, and moving subjects. Separate development
  and holdout by scene and lens or capture setup. Generate one stack for each
  declared seed and publish every completed stack. Preserve all run outcomes
  with input, tool, settings, platform, and output provenance. [BokehForge data](../../bokehforge/README.md)
  · [Measurement protocol](../../research/03-measurement/benchmark-design.md)
  · [Dataset split](../../research/04-datasets/split-protocol.md)
- Run the pinned tools on the same ordered inputs. Use matched transform
  restrictions for analytic tests. For end-to-end runs, compare Lapstack's
  full-resolution default alignment and its documented projective mode, and
  OpenFocus similarity, homography, ECC and combined modes where applicable.
  Choose a best supported preset per condition on the development set and
  freeze it for the holdout. Report native product defaults separately.
  Measure alignment independently using source maps, aligned sources, or
  landmarks in a fixed evaluation grid. Record each tool's output anchor and
  convert it into that grid using the known synthetic or calibrated mapping.
  For delivered-stack comparisons, use the normal fusion path and blind
  the outputs. Only the benchmark's fixed
  coordinate conversion may be applied before scoring. [Stackroom comparison runners](../../bokehforge/docs/review.md)

### Proposed release gates

Freeze the numbers and scene cohort after measuring the baseline. Use the
separate development split to tune candidates and open the holdout after
locking the implementation, presets and fit thresholds. Count unaligned frames using their actual fallback maps
when ground truth exists. Report fit coverage and gross-error rates across
the full cohort alongside conditional fit accuracy. Report scene-level paired
confidence intervals and per-condition distributions, including failure cases.

| Area | Gate for the new default alignment |
| --- | --- |
| Small motion and identity | On observable analytic rigid, breathing and affine fixtures, median landmark error ≤ 0.20 px and scene P95 ≤ 0.50 px at original resolution. A confirmed-identity stack preserves its geometry and delivers no warning. |
| Geometry on difficult scenes | At least 30% lower median scene P95 landmark error and at least 50% fewer unflagged grossly wrong frames than the stronger pinned comparator in the difficult holdout. Use > 2 px scene-verified P95 as the initial gross-error threshold. Recover at least 95% of the controlled frames with sufficient independent support. Examine hard cases at comparable coverage. |
| Usable area and fidelity | Recover at least 99% of the independently computed largest valid crop on exact geometry fixtures. Invalid samples contribute zero fusion weight and zero source attribution. Preserve fine detail and avoid new seams, halos, or geometric distortions on the clean control cohort. Require a 2:1 win ratio among non-ties in blinded preferences on difficult stacks and report the interval. |
| Completion and diagnostics | Every injected recoverable alignment failure completes with the right applied map, source identity and reason. Verify warning count, stable result association, retry, and export through the normal entry points. Verify disconnected, fully ambiguous, and moving regions remain visible in qualification results. |
| Warning usability | On desktop, browser, keyboard-only, and touch paths, at least 90% of participants can locate the affected frame, explain how Pancake used it, and find an applicable next action within 20 seconds. Against the stronger comparator on equivalent tasks, improve correct completion at 20 seconds by at least 20 percentage points or halve median time with at least equal completion. Count unfinished tasks at 60 seconds and report export interruptions. |
| Latency and resources | Aim for no more than 25% added P95 time on the clean 24 MP CPU cohort relative to the current release while staying within the platform working budgets. Record registration time per frame, time to first fused preview, full-stack time, peak host/device allocations, and pause/cancel latency at 24, 45 and 61 MP. Test long stacks on native CPU, physical GPU, and browser WebGPU. |

## Delivery milestones

| Milestone | Work | Exit check |
| --- | --- | --- |
| 1. Baseline and warning | Freeze the fixtures and competitor presets. Add shared outcome records and nonblocking original placement, propagate them to CLI and retained results, and build the compact warning and frame details. | A flat or failed frame is kept, the result can be exported, and the warning identifies the exact frame and action on desktop and browser. |
| 2. Coverage and coordinates | Establish one pixel-center mapping, aspect-preserving placement, validity-aware Parfait and Exposure Fusion, and actual overlap crop. | The five-frame crop fixture returns about half width, identity retains the canvas, and invalid pixels contribute zero weight at every scale. |
| 3. Pair solver | Ship the antialiased HDR-aware pyramid, mask-aware fitting, constrained breathing, reliable small-motion acceptance, and bounded native-resolution refinement. | The subpixel, HDR, aliased texture, defocus, and constrained-scale fixtures meet their error and outcome contracts. |
| 4. Reference recovery and projective | Add trusted-reference recovery, graph consistency, Auto, feature initialization, and the projective model. Thread actual maps through diagnostics and saved geometry. | Long sequences recover after a failed link without drift, planar keystone fixtures qualify, and saved projects reopen with the correct source coordinates. |
| 5. Difficult-scene quality | Qualify resampling and evaluate supported radial or local correction under the held-out geometry and visual gates. | Ship the correction that passes the geometry, distortion, fine-detail and resource gates. Run the full comparison with the stronger global path as a control. |
| 6. Release and defaults | Run the held-out benchmark, task study, platform matrix and project compatibility tests. Publish settings, release thresholds, and results with the upgrade notes. | Promote Auto for new desktop and browser stacks when the gates pass. Existing CLI invocations retain their alignment setting, and saved recipes replay their stored settings and applied geometry. |

Each behavior change starts with a focused failing test. Run headless lint and
CPU tests from `pancake/`, shared workspace tests for the warning interactions,
and the browser worker tests following a Wasm build. Qualify physical GPU and
desktop rendering paths, plus pause/resume, focus handling, source selection,
crop and project reopen. Compare outcome and geometry within stated numeric
tolerances across compute backends, and check that rendering and source
attribution agree with the retained map on each backend. Use the baseline
implementation as a control throughout the migration. [Verification commands](../DEVELOPING.md#tests-and-assurance)
