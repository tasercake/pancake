# Grading focus stacks without an all-in-focus reference

Use this rubric when you have a focus bracket and one rendered result. Grade
the image against its intended use and use the bracket to establish what the
stack preserved, lost, or changed. A result can make good use of a limited
bracket and still fall short of the intended image. Report both judgments.

The unit of evidence is a feature at a location under a stated viewing
condition. Different source frames can support the location of an edge, the
texture on either side of it, and the color of the same surface. Two scenes
that produce indistinguishable brackets can have different hidden or
unresolved detail. Record uncertainty wherever it matters to the grade.

## 1. Define the target

Write a short brief from the assignment and the sources before examining the
result. Use the same brief for every result from the bracket.

| Decision | What to record |
| --- | --- |
| Intended use and scale | For example, web at 1,600 px long edge, print at a stated size and distance, or inspection at native pixels. List any required reading, counting, identification, or measurement task and its tolerance. |
| Sharp region | Outline the required visible surfaces or depth range. Mark areas where blur should be preserved and areas where either treatment is allowed. A smooth surface may belong in the sharp region even when its interior lacks a measurable focus cue. |
| Critical features | Name the individual markings, outlines, filament branches, faces, characters, or margins whose loss or alteration changes the task. Specify the smallest required feature or tolerance if the task has one. |
| View, pose, and layers | Choose a target view and, if relevant, a reference instant or an allowed coherent source pose. For transparency, microscopy, or deliberate projection, specify which layers may coexist and what the composite represents. |
| Framing and rendering | Set the target canvas or content bounds, allowed crop and resolution loss, and intended color, exposure, blur, cleanup, and export treatment. Specify where clipping, substitution, or reconstruction is allowed if it matters to the use. |

For an unbriefed review, use a coherent view anchored to a well-supported
frame, aim for extended focus across the identifiable subject, preserve
composition and natural appearance, and record the assumed delivery size.
Inspect the saved image at native pixels as well. If sharpened background
detail or a different moment could change the judgment, state the assumption
and give the affected grades under each plausible brief. A whole-scene target
includes visible background detail. A subject-only target can require that
background to stay soft. Both approaches can be intentional. [Jacobs, Baek,
and Levoy, *Focal Stack Compositing for Depth of Field Control*](https://graphics.stanford.edu/papers/focalstack/)

Treat the anchor as a coordinate, appearance, or pose reference only for the
properties it actually shows. For example, registering a rail sweep to one
frame can reconcile scale without reconciling perspective at every depth.
A microscopy projection can show structures at several depths while being
unsuitable for counting crossings or assigning their axial order. [Li and
Nguyen, *Perspective-consistent multifocus multiview 3D reconstruction of small objects*](https://arxiv.org/abs/1912.03005)

## 2. Prepare and inspect

1. **Inventory the data.** Record source IDs and order, result ID, file
   dimensions, orientation, visible crop, and any uncertain or missing
   inputs. Verify chronological and focus order independently when possible.
   Lens return sweeps, repeated planes, unknown EXIF, and focus hunting can
   separate the two orders. Use the actual saved output. Check decode,
   channel interpretation, alpha, color profiles, and transfer functions.
   For raw inputs, fix the development recipe and avoid auto adjustments per
   frame. Log assumptions for untagged inputs.
2. **Set up comparable views.** Use a common color-managed display and the
   same rendering and resampling convention. First view the whole image at
   delivery size, then use linked native-pixel views and optional magnification
   to diagnose issues. At high zoom, check whether viewer interpolation creates
   the apparent defect. When resolutions differ, compare matched scene areas
   at the same effective sampling for appearance and check the saved result's
   resolution against the brief. Compare tone as delivered before trying any
   diagnostic exposure compensation.
3. **Establish coordinates.** Map the output to the target using declared
   crop, orientation, and scale, or stable landmarks distributed over the
   image and across depths. Declare any admissible global correction. Verify
   the map on landmarks outside the region being tested. Preserve the actual
   output geometry for grading. Use local registration only as a separately
   labeled aid to finding source counterparts. Include its uncertainty when
   measuring an edge shift or texture difference. Grade the missing part of
   the intended canvas even if it sits outside the overlap.
4. **Mark the review areas from the sources.** Mark every critical feature,
   at least one representative and one difficult area from each distinct
   depth band where they exist, and any important foreground/background
   crossing. Include plain regions, textured interiors, material changes,
   source motion, highlights and shadows, and the perimeter where present.
   For a quick review use a 3 × 3 sweep of the canvas so quiet areas get
   attention. For comparisons, freeze a grid or stratified sample before
   seeing candidates and keep the same areas in every review. Log defects
   found outside the sample as additional findings.
5. **Alternate the result and its local witnesses.** Survey the sweep for
   candidate frames. Step through the frames around each local focus peak,
   check alternative peaks or poses, and use wide context to identify the
   same feature. At a boundary inspect a focused foreground frame, a focused
   background frame, and the transition. Use all plausible frames before
   declaring that a required feature was never adequately recorded. In long
   brackets, thumbnails or local focus curves can locate candidates quickly.
   Revisit the originals where a decision depends on a thin edge, small
   displacement, saturation, or a possible outlier.
6. **Log extent, origin, and confidence.** Mark each issue where it occurs,
   give the source witnesses and a possible confounder, and grade its effect
   at the declared scale. Report which critical features and review areas
   were assessed. An unvisited critical check makes a review provisional.

### Source witnesses

Classify the support for each claim at the resolution and in the target view
needed for that claim. A frame can be a strong witness for position while
clipping a highlight or leaving a surface too soft for texture identification.

| Support | What the bracket shows | Permitted judgment |
| --- | --- | --- |
| Direct | The same feature is visible with adequate focus, signal, and correspondence in a compatible view, pose, and light. One convincing frame can suffice. | Compare the actual feature to the witness. If relevant, report the excess loss beyond the best credible evidence. |
| Partial | The feature is constrained by adjacent or complementary observations, with blur, veil, motion, clipping, or uncertain correspondence in each relevant sample. | Grade what those observations constrain, such as the side of a silhouette or continuation of a line. Qualify exact shape, texture, or color where ambiguous. |
| Limited | The bracket has a demonstrated gap at the required scale. Examples include a missed focus interval, a surface outside every usable frame, and detail clipped in every suitable exposure. | Record the practical capture limit. Grade the visible shortfall against the brief and any additional avoidable damage the sources establish. |
| Indeterminate | The sources conflict, the mapping is uncertain, there is no useful focus cue, or the relevant frames could not be checked. | Describe the observable result and keep unsupported factual judgments open. A plain surface can still be graded for seams, tone, and noise. |

Look for identifiable shape and stable spatial phase, such as the same ridge
ending at the same fork in adjacent frames, before maximizing a local focus
measure. Defocused bright edges, demosaicing, compression, oversharpening,
and random noise can all compete with genuine detail in a frequency-based
measure. The cleanest usable witness may have lower gradient energy than the
noisiest frame. [Pertuz et al., *Generation of All-in-focus Images by Noise-robust Selective Fusion of Limited Depth-of-field Images*](https://fusiello.github.io/papers/tip13.pdf)

Distinguish local availability from joint feasibility. A leg may be sharp
only when the subject is in a different pose, or a rail shift may expose
background absent in the anchor view. Two individually sharp patches can be
incompatible in the chosen image. A broad foreground blur can also veil
otherwise focused background in every relevant slice. Judge the extent of the
veil and the constraints the sources do establish. [Jacobs et al.,
occlusion analysis](https://graphics.stanford.edu/papers/focalstack/focalstack.pdf#page=5),
[Xu et al., *Towards Reducing Severe Defocus Spread Effects for Multi-Focus Image Fusion*](https://arxiv.org/abs/2012.14678)

## 3. Score the evidence

Score each criterion in Section 4 twice, using the same 0–4 scale.

- **Delivered image** measures how well the saved image meets the brief. An
  inherited blur, visible dust spot, or missing required area can lower this
  grade when it matters to the use. Record the origin alongside the score.
- **Stacking contribution** measures loss introduced or avoidably amplified
  during production of the result, including omitted source-supported
  content, an avoidable join, excess crop, or a rendering error. Grade the
  evidenced incremental harm. A sharp alternative counts only within the
  same target view, pose, visibility, and rendering constraints. If the cause
  within the pipeline is uncertain, cite the observed difference and the
  evidence for avoidability.

Assign an origin for each issue using the evidence below. Use the impact
anchors independently for incremental harm, since the grades are ordinal.

| Origin | Decision rule |
| --- | --- |
| Inherited or capture-limited | Relevant sources show the same defect or lack the required information. A blurred label can remain unreadable at delivery with no observable added blur. Record limitations that affect the intended task. |
| Added or avoidably amplified | The result introduces a pattern absent in compatible sources, discards credible detail, or makes a source defect worse. Check that an alternative representation would satisfy the relevant pose, coverage, and rendering constraints. |
| Mixed | Both effects are evidenced. A missed focus plane can leave a label soft, with a second edge added by combining misaligned frames. Grade delivery for the combined effect and contribution for the added ghost. |
| Unresolved | Competing explanations remain plausible, such as a soft occlusion band whose extent varies across all available slices. Record the visible effect, the candidate explanations, and the missing evidence. |

### Impact and grade

Assign impact 1–4 to each defect. Completed checks that meet the brief have
impact 0. Anchor impact to the brief and record the viewing scale, extent,
and affected feature. A one-pixel change can be major when it alters a
required count. A faint wide variation can be major when it breaks a
product's required finish. Use the higher impact for a recurrence only when
its cumulative effect meets that anchor.

| Impact | Grade | Anchor |
| --- | --- | --- |
| 0 | **4 · Clean** | Relevant checks meet the brief at the declared scales and tolerances. |
| 1 | **3 · Minor** | A trace or isolated imperfection with negligible effect on the intended use. Often evident only with inspection or blinking. |
| 2 | **2 · Noticeable** | A clear defect in the intended view or task area. The essential content remains usable, with a visible compromise. |
| 3 | **1 · Major** | A significant loss of appearance, readability, or fidelity. The image or affected requirement needs repair to be used as intended. |
| 4 | **0 · Unusable** | A defect defeats an essential requirement or broadly breaks the image. Examples include a wrong required count, an unreadable mandatory identifier, or missing critical subject content. |

For the delivered image, verify the appearance or task failure at the
specified scale. For the stacking contribution, also verify that the result
is worse than the bracket supports under the brief. Use **confirmed** when
the check resolves material alternatives, **probable** when a reasonable
alternative remains, and **unresolved** when the evidence cannot decide.
Confidence in the observed defect and confidence in its origin can differ.
Use probable or unresolved findings to qualify the grade whenever they could
change it.

### From issues to a grade

1. Give each issue a primary criterion and a single location or grouped
   extent. Cross-tag effects that matter elsewhere. For example, grade a
   doubled silhouette caused by misalignment under G, with B as a cross-tag.
   If the same area also has an independently evidenced broad veil, log that
   as a second issue. Count overlapping damage once for combined extent.
2. In each view and criterion, take the highest verified impact and subtract
   it from 4. Zero impact requires relevant inspection. Grade the combined
   effect of repeated defects under the impact anchors. For each issue use the
   appropriate unit, such as area, edge length with halo width, line length,
   object count, or lost canvas dimensions. Give the denominator or say
   explicitly that the extent is a local observation.
3. Use **N/A** when the check is inapplicable under the brief, such as layer
   ordering in a confirmed homogeneous plane. A row is N/A if all its checks
   are inapplicable. Use **?** when an applicable check could materially affect
   the grade and there is no verified defect to cap it. Show **≤g** when
   verified defects cap the grade at `g` and an open question could lower
   it further. A verified 0 stays 0.
   A known capture limitation can yield a numeric contribution grade for the
   observable degradation even though finer factual claims remain uncertain.
   Flag any such claim if the brief requires it.
4. Report both grade vectors and the lowest applicable criterion grade for
   each view. Use the lowest finite grade or bound as an upper bound if any
   material question is open. Use `?` when there is no meaningful bound below
   4, and retain `0` if an essential failure is already verified. The minimum
   is a gate, so a fault on a critical detail survives any number of clean
   regions. Read the vector, extent, and coverage to tell apart results with
   the same overall grade.

A default delivery decision is **pass** at 3–4, **conditional** at 2, and
**fail** at 0–1. Apply a stricter published brief where one exists. Use
**inconclusive** if unanswered checks could change the decision. A bound
of `≤1` still establishes failure. If a run has no usable saved image, log
**undelivered** as a delivery failure and leave the visual grades open.
When grading only the supplied files, record missing or unreadable files as
observed and avoid inferring the reason they are missing.

Keep coverage in the grade record. Report the number of intended critical
features and sampled areas checked, the support counts for each relevant
criterion, and the portion of the intended canvas retained if known. Use
reviewed feature counts or masks as denominators. A crop, an occlusion, a
capture gap, and an unvisited tile mean different things. If coverage is
estimated from sparse checks, report the sample counts and the selection
rule. Pixel-wide coverage claims require pixel-wide evidence.

## 4. Criterion cards

Use the impact anchors above for both columns. The examples below describe
typical progression from 4 to 0. Interpret them at the specified viewing
scale and apply the actual brief's task tolerances.

### F · Focus coverage and local sharpness

Check where the focus range starts, travels, and ends, including corners,
sloped surfaces, recessed features, and the spaces between sampled planes.
Compare broad texture and edge definition with a homologous focused witness
in each required region. Look for bands of softness, abrupt sharp-to-soft
islands, and loss across an entire source plane. Inspect the transition into
any region meant to stay defocused. Examine neighboring points before
assigning softness to a smooth patch. Field curvature can move the local
focus peak across an apparently flat subject.

**4** retains useful sharpness across the required supported range and
respects the blur policy. **3** has trace softness on an incidental patch.
**2** has a clear soft band or an unwanted change in background blur while
essential subject detail remains usable. **1** loses useful focus across a
prominent area or several depth bands. **0** leaves an essential part of the
required range unreadable or unresolvable. For a claimed depth-of-field gain,
identify at least two locations where complementary frames provide detail
and the result keeps both. If one frame already covers the brief, grade the
preservation it achieves.

### S · Fine structure and factual fidelity

Trace complete structures at the same location and scale. Check tip position,
branch count, joins, gaps, line width, character identity, and the location
and phase of texture motifs. Compare low-contrast features as well as bold
ones. Distinguish denoising or deconvolution that preserves supported form from
repeat patterns, merged hairs, waxy texture, disjoint lines, and sharpening
that alters the structure. Several frames may together constrain a feature
that no single frame resolves completely. Check the combined evidence for
corroboration or contradiction before assigning a grade to novel detail.
For an evidentiary brief, an unverifiable claim stays open or fails a
declared verification requirement.

**4** preserves the relevant identities and topology. **3** slightly changes
an incidental width or contrast. **2** erases or changes isolated small
features while the intended reading survives. **1** repeatedly removes or
introduces recognizable features, or compromises an important feature.
**0** changes a required code, count, identity, or other essential factual
conclusion. Keep ordinary softening under F and give S priority when a
specific structure or reading changes.

### B · Boundaries, occlusion, and material layers

Inspect across the contour and along it, including both sides, crossings,
gaps between fine structures, and concave corners. Compare the source where
the foreground edge resolves and the source where adjacent background texture
resolves. Look for a broad bright, dark, or colored veil, loss of background
detail, opaque interiors leaking background, erased gaps, and conflicting
layer order. Trace the known contour through the affected section. Report halo
width, affected contour length, and the side of the edge when meaningful.
Test whether the color or softness follows a real shadow, optical fringe,
reflection, translucent edge, or the expected bokeh. An opaque layer and a
translucent layer have different expectations.

**4** preserves recognizable contours and visibility relationships. **3**
has a faint or short trace on a secondary edge. **2** has a clear but localized
halo, spill, or boundary blur with legible layering. **1** shows repeated or
prominent halos, false transparency, or lost separations. **0** destroys an
essential silhouette, material distinction, or layer relationship. A clean
looking boundary achieved by erasing a thin foreground structure still fails
the relevant fidelity check.

### G · Geometry and temporal coherence

Blink landmarks across several depths and near the edges of the frame. Use
points with stable identities, multiple edge directions, and layout context
when textures repeat. Look for doubled or jagged contours, broken straight
lines, radial stretching, bent grids, and inconsistent local scale. Compare
moving objects against credible source poses. Look for a single coherent
placement of each essential moving element and its occlusions within the
brief. Check for different moments in reflections, shadows, and nearby
occluders. For geometric measurement, use only tolerances and coordinates
that the available calibration and source evidence support.

**4** is coherent in the target view or permitted source pose. **3** has a
small isolated displacement with negligible impact. **2** has visible local
jitter, doubling, or warp with the main shapes intact. **1** shows broken
geometry or incompatible poses where they materially affect use. **0**
invalidates essential shape, placement, measurement, or moment. When viewpoint
or subject movement prevents a clean match, record the constraint and judge
any demonstrably avoidable ghost or distortion separately from it.

### T · Tone, color, illumination, and highlights

Follow a smooth surface across focus zones and inspect neutral patches,
shadows, gradients, saturated colors, and specular points. Compare several
corresponding sources. Look for depth-correlated color or exposure seams,
patchy contrast, magenta/green casts, new clipping, flat shadows, lost or
doubled highlight cores, and disconnected defocused highlight disks. Use an
unclipped source and a known display transform to test tonal loss. Apply a
declared global adjustment consistently. Preserve lighting variation that
belongs in the target, such as a gradient or a real coherent reflection.
Brackets with exposure mismatch are a specific stress case for fusion across
depth. [Li et al., *EDMF*](https://www.mdpi.com/1424-8220/24/22/7287)

**4** shows coherent tone and credible material appearance. **3** has a
small, low-impact bias. **2** shows a visible seam, cast, or tonal loss in a
secondary area. **1** has conspicuous patchiness, substantial clipping, or a
material change in color or gloss. **0** destroys essential tonal or color
information or the required appearance. If exposure, light, or view changed,
grade consistency against the brief and the available witnesses. Report the
limits of color accuracy when the sources provide only uncalibrated renderings.

### N · Noise, optics, and processing artifacts

Inspect flat patches, real fine textures, and isolated edges. Compare
matched-exposure witnesses for grain level and grain structure. Check for
speckle picked as focus, noise seams, sharpened grit, waxy denoising, zippering,
moiré, blocks, banding, and alternating overshoot and undershoot around edges.
Track suspect specks in original sensor coordinates across frames to test for
fixed dust or bad pixels that become streaks after registration. Check lens
fringes and source compression at native scale before blaming fusion. Keep
the evidence for clean texture and low noise together.

**4** has clean or coherent texture and noise for the intended use. **3**
has minor native-scale grain or a processing trace. **2** has visible but
tolerable grit, banding, ringing, or similar artifacts. **1** substantially
degrades important texture or appearance. **0** makes essential areas
unusable through corruption, noise, or processing. Score capture damage in
delivery as appropriate and record how much the result amplified or spread.

### C · Canvas coverage and saved rendering

Compare the required content and framing to the saved pixels. Inspect the
outer border, corners, valid support where views shift, and any internal
unsupported holes. Look for unintended crop, content reused to fill a margin,
transparency or black where real content is needed, excessive resampling,
misorientation, wrong aspect, and precision or profile loss that affects the
use. Confirm whether the source views contain the excluded content and whether
that content can coexist in the target framing. Inspect unusual borders against
real dark or transparent regions before assigning failure.

**4** delivers the required framing, support, and rendering. **3** has a
negligible difference in a secondary margin or property. **2** has a visible
but survivable loss such as an incidental border intrusion. **1** withholds a
substantial part of usable framing, sampling, or rendering. **0** cuts off
essential content or fails a mandatory delivery property. Use T for tonal or
color appearance and C for the saved canvas or file requirement responsible
when that distinction is evidenced.

## 5. Stress cases and controls

| Bracket or subject | How to grade it fairly |
| --- | --- |
| Well-controlled macro with rails, hairs, scales, or pollen | Test tip and branch continuity and both sides of depth edges. Separate a softened or missing capture plane from fine detail that appears clearly in one or more sources. Verify there is enough shared geometry for the comparison, including on the far side of the subject. |
| Two shallow-focus shots or irregular focus spacing | Review every plausible source for each critical patch. Where all frames are soft, verify the gap using a real edge or texture. The same apparent softness can come from failed selection between well-recorded planes. |
| Handheld capture, wind, moving people or insects, flowing water | Distinguish camera movement from deformation or subject motion using stable context. Check permitted poses and disocclusions. A coherent pose may require a localized focus compromise. Duplicated anatomy or a mosaic of mutually incompatible moments still harms delivery. |
| Landscape, architecture, or wide-angle interior | Sample near, middle, and far, including field edges. Check branch silhouettes, repeated lines, horizons, and real shadows. Haze, distance, diffraction, and atmospheric shimmer can limit far-detail witnesses. Repeated patterns need context to distinguish a correct match from a one-period shift. |
| Smooth objects, planar documents, or brackets with deep focus throughout | Check across true edges and on corners for field curvature. Grade blank areas for tone and seams. Test the exact text or graphics that the brief requires. Preserving the sufficient source detail can meet the brief when the bracket offers little additional depth. |
| Jewelry, glass, wet surfaces, metal, or backlit filaments | Examine reflected, refracted, and transmitted structure under the chosen viewpoint. Check when glints move, clip, or turn into bokeh disks. Treat a one-frame reflection with credible optical context differently from doubled highlights without a coherent view or a fabricated opaque contour. |
| Microscopy, transmitted light, or multiple channels | Declare the projection and what a merged channel or apparent crossing means. Confirm small objects and connectivity in the actual slices. A visible overlap can be expected in a projection and insufficient to infer physical contact. Quantitative work requires its own axial and lateral tolerances. |
| High ISO, underexposure, JPEG artifacts, phone processing | Check flat patches and known low-contrast texture together. Inspect each relevant source for grain, quantization, block boundaries, preexisting multiframe ghosts, demosaic false color, and oversharpened edges. Grade output amplification and preservation, with uncertainty when signal falls below the input noise. |
| Mixed exposure, white balance, flicker, moving light, or vignetting | Compare the same material in multiple frames, normalize only known exposure gains for diagnosis, and inspect for output discontinuities across depth. If all compatible frames clip, grade the appearance against the brief and flag the source limit. If an unclipped compatible frame exists, check whether the usable tones survived. |
| Chromatic aberration, diffraction, directional shake, or rolling shutter | Blink individual channels and edges of different orientations. Lateral fringing can follow field position, axial fringing can switch across focus, and motion blur can follow direction. Check whether the output only inherits the pattern or adds colored bands, edge copies, or geometry inconsistent with every acceptable source pose. |
| Mixed frame sizes, orientation, very large crop, or extreme breathing | Measure the output against the declared canvas and mark which source regions support it. Verify target geometry independently at several depths. Record captured-but-excluded and never-captured regions with separate reasons. |

## 6. Optional measurements and repeatability

Use measurements to test specific diagnoses. Keep raw observations and
declare the mask, comparison scale, sampling, and tolerances. Choose them
before comparing results.

| Question | Measurement | What can invalidate it |
| --- | --- | --- |
| Did an isolated edge get softer or move? | In comparable linear luminance or individual channels, take several edge-normal profiles. Record the span from 10% to 90% of the local step, the center displacement, and overshoot or undershoot separately. Compare the same edge in an adequately focused compatible source. | Mixed foreground and background, texture on the plateaus, diagonal sampling, clipping, interpolation, or registration error comparable to the change. |
| Was local focus coverage extended? | For predeclared features, count how many meet the local detail requirement in the result and in the best single compatible frame. Compare each feature with its own witness. Estimate a focus curve with a robust contrast or band response after accounting for exposure and noise. | Incorrect matches, an outlier selected for peak noise, a required region with no focus cues, or changing material or view. Record source opportunity and supported retention alongside any gain. |
| How much thin detail survived? | Trace supported lines or count reliably identified markings. Report matched length or count over the supported total and report extra or duplicated structures with locations. | Occlusion or uncertain identity. A width change within registration and sampling uncertainty has weak evidentiary value. |
| How large is a halo, seam, or ghost? | Report width, affected length or area, and contrast. Inspect both sides of the contour and use unaffected nearby stretches as controls. Report the worst patch as well as typical extent. | Genuine shadow or reflection, inherent defocus spread, inaccurate contour, and candidate-dependent masks. |
| Is the texture rougher, or is there a tone jump? | On homologous patches with comparable illumination, inspect a detrended flat-area residual and record robust spread or spatial pattern. Use matched, unclipped regions to measure luminance or color differences. | Signal-dependent noise, real fine texture, different raw development or transfer curves, and actual changes of light. Treat a single flat-patch residual as a noise proxy. |

Gradient energy, entropy, generic image-quality scores, and max-over-source
similarity can prioritize inspection. Each is also sensitive to factors such
as sharpening, grain, composition, crop, exposure, or source pose. PSNR or
SSIM against a selected frame measures similarity to that frame over the
chosen region, including its blur and rendering. Use local witnesses and
verified features to decide fidelity. Report measurement uncertainty and the
fraction of applicable checks the measurement could address. [Metric
evidence audit](05-synthesis/metric-evidence-audit.md)

For comparative evaluation, label outputs anonymously, randomize viewing
order, and give reviewers the same brief, source access, scales, and base
areas. Score each output independently before comparing the results or
discussing claims. Then compare the same preselected regions side by side
at native scale using the same color rendering. Check tone, color, and
geometry alongside detail. Use source witnesses to establish whether
stacking introduced or avoidably amplified a difference. Record each
verified change with its criterion, location, viewing scale, impact, and
source witnesses, even when both outputs earn the same overall grade.
Keep any output-only aesthetic preference as a separate observation.

Calibrate with shared practice cases featuring both defects and benign
lookalikes. Include hard source cases, clean controls, and examples where
refusing to certify detail is correct.

Resolve disagreements by locating the disputed feature, checking
the witnesses and scope, and retaining uncertainty when evidence remains
insufficient. Track disagreement about support, severity, and applicability
as well as the overall grade. Across a corpus, use independent scenes or
capture groups as the unit of comparison. Keep all failed deliveries and
inconclusive cases in cohort accounting. Report per-criterion distributions,
coverage, and worst cases by scene or capture condition. [Research
validation protocol](03-measurement/validation-protocol.md)

## 7. Review record

Copy this form for each result. Use original filenames or stable frame IDs.
Give pixel coordinates or a clearly described feature and, for a contested
issue, name a competing explanation and the check used to resolve it.
For numerical locations, use zero-based coordinates from the top left and
name the canvas. For comparisons, record who reviewed each result and the
rubric revision used.

```text
Bracket and result IDs
Brief, critical features, target view and pose, depth and blur policy
Target canvas, allowed crop, rendering, judging scales and tolerances
Source ordering, decode and color assumptions, correspondence method
Critical features and sample areas checked / intended, by stratum if sampled
Source support tally by relevant check (direct / partial / limited / indeterminate)
Retained canvas and sources of missing coverage

Issue | Target location and scale | Required feature | Output observation
      | Witness frame IDs and what they show | Support and origin confidence
      | Extent and denominator | Delivered impact | Stacking impact | Open check

Criterion             F   S   B   G   T   N   C   Overall
Delivered image       _   _   _   _   _   _   _   _
Stacking contribution _   _   _   _   _   _   _   _

Paired change | Criterion and grades by result | Target location and scale
              | Impact | Witness frame IDs and what they show

Delivery decision and the evidence or open question that determines it
```

## 8. Worked examples

### Spot checks on rendered brackets

These observations use saved Pancake TIFFs and their corresponding slices.
The local `pancake-cli 0.1.0` build used its recorded defaults, including
Parfait with a 3 px window, alignment off, and no crop. The runs used CPU
and wrote 8-bit TIFFs. Inspect the following areas at native scale using
the zero-based rectangles `[left, top, right, bottom)` on the output canvas,
with right and bottom excluded.
The spot checks illustrate individual findings. The two D29 views use the
nine f/1.4 slices of InfinigenDefocus, with the stated perturbations applied
to separate copies. [InfinigenDefocus dataset](https://huggingface.co/datasets/venkatsubra/InfinigenDefocus)

This invocation makes the main rendering choices explicit for replay.
[Pancake CLI guide](../pancake/docs/cli.md)

```sh
review_dir=$(mktemp -d)
pancake-cli --input "$HOME/Pictures/pancake-sample-images/beetle-2/*.jpg" \
  --method parfait --kernel-size 3 --alignment-mode off --bit-depth 8 --cpu \
  --output "$review_dir/beetle-2.tif"
```

- **Complementary detail in `beetle-2`.** In the 50-frame bracket, the
  antenna segment at `[785, 195, 1165, 455)` has resolved pits and hairs in
  `_B130643-2.jpg`. Wing-case texture at `[1480, 2310, 1860, 2570)` is
  supported by `_B130648-2.jpg`. The saved stack contains corresponding
  details in both areas. Inspect the recognizable pits and ridges to verify
  coverage under F and the individual structures under S.
- **Background policy in `ant-1`.** In the 60-frame bracket, the cellular
  backdrop at `[320, 240, 700, 500)` is soft in `_B130153-2.jpg` and resolves
  in `_B130204-2.jpg`. The stack shows the resolved cells. This is positive
  focus evidence for a whole-scene brief. If the brief requires the backdrop
  to remain soft, assess the prominence of the same change under F.
- **Lost detail versus a focus gap in D29 `31d89caf_0`.** Inspect the red
  foreground at `[435, 426, 655, 536)` as required texture in a whole-scene
  brief. The 0.80 m source resolves facets that the full stack smooths away
  across part of the patch. This supports an avoidable loss under F. With
  the four nearest slices removed, none of the remaining 3.00–8.00 m
  slices resolves those facets. The shorter stack shows the shortfall under
  F for delivery, with limited source support for this detail. Its rendition
  is similarly soft to the remaining sources. Grade any separately evidenced
  added artifacts on their own evidence.
- **Uneven tone from global exposure differences in D29 `6d67dcd1_0`.**
  Reduce exposure of the 2.30, 3.00, and 3.80 m slices by 0.7 stops in
  linear RGB and encode back to 8-bit sRGB. The resulting stack shows a
  dark patch across the painted upper wall. For two wall patches
  `[70, 80, 188, 128)` and `[70, 173, 188, 196)`, the log base 2 ratio of
  median linear-sRGB luminance is about −0.28 stops in the output and ranges
  from −0.03 to +0.02 across the nine modified-bracket sources, rounded to
  hundredths. Source exposure variation is inherited. The localized tonal
  discontinuity is added and belongs under T. The cast shadow on the
  cupboard has corresponding shape in the sources and is a control for
  the same check.

### Example grade record

Consider a product photo at its print evaluation scale. The brief requires
a readable serial number and an intact whole product, with the background
left soft. The reviewer checks every required feature, the perimeter, and a
fixed tile sample. A bracket gap leaves a secondary recessed screw visibly
soft, with the result as legible there as the best credible source (F,
delivered impact 2, stacking impact 0). The last digit of the required
serial number is legible in two compatible sources and the result turns it
into a different digit (S, impact 4 in both views). A short contour has a
faint added veil (B, impact 1 in both views). The other four criteria pass
their relevant checks. The vectors in F/S/B/G/T/N/C order are `2/0/3/4/4/4/4`
for delivery and `4/0/3/4/4/4/4` for contribution. Both overall grades are 0
because the factual error defeats an essential requirement.

If the digit were clipped in every relevant source, a clean-looking digit
in the result would have unknown identity. For a brief requiring the correct
digit, mark delivery inconclusive on identity. If the brief also requires
source verifiability, grade S at 0 for delivery. The contribution grade can
still reflect observable damage, with identity unresolved. If the output
cropped away the serial entirely, grade C at 0 for delivery and also for
contribution when the target canvas could have included it. The crop stays
in the denominator for required content.
