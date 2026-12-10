# Grading focus stacks without an all-in-focus reference

Grade the saved image against its intended use, with the original focus
bracket as evidence. For each rendered stack, return **one integer from 0
to 100**. For a batch, return one integer per line in the supplied result
order. Return the numbers alone.

## 1. Set the brief from the sources

Before opening candidates, define the intended use, delivery scale, sharp
region, allowed background blur, critical features, acceptable view and pose,
canvas, crop, and rendering. Specify any required detail, count, color,
or geometric tolerance. For an unbriefed review, assume a macro or general
photograph with a 1,600 px long edge, extended focus on the identifiable
subject, a coherent source pose, natural color, unobtrusive background,
and the original composition. Check native pixels as well. Use the same
brief for every result from a bracket. If another brief is relevant,
choose it as a separate review.

Choose an anchor for composition, coordinates, or pose where the frame
supports those uses. A rail sweep can change perspective and visibility
across depth. A sharp region in one source can be incompatible with the
chosen pose or another depth layer. Specify how layers may coexist for
transparent subjects or deliberate projections. [Focal stack compositing](https://graphics.stanford.edu/papers/focalstack/), [perspective-consistent multifocus imaging](https://arxiv.org/abs/1912.03005)

From the source sweep, choose three or four native-pixel regions spanning
the important focus depths. Include a difficult boundary or crossing and
a representative flat or smooth control where available. Cover every
critical feature, adding focused checks if the default sample misses one.
Freeze the regions before viewing candidates. Use the same coordinates
or homologous landmarks for each result.

## 2. Review one shared sheet per bracket

The sheet is working material. Build it once from the bracket and reused
source views. A linked sheet or coordinated multi-panel view works when
the delivery and native views need different display scales.

| Panel | Contents |
| --- | --- |
| Source strip | A small fixed sample spanning the sweep in run order, with stable frame IDs, the anchor, and the selected regions marked. Note gaps, repeated planes, or uncertain order. |
| Delivery | The complete saved outputs in randomized order under anonymous IDs, using a common color-managed rendering at the brief's delivery scale. Keep the original dimensions, orientation, aspect, crop, and any decode or profile flags visible. |
| Native comparisons | One row per selected region with the same area of every output and one or two likely source witnesses at 1:1. Label the coordinate or landmark and frame ID. At a depth edge, include witnesses for both sides. |
| Perimeter | Cover all four edges and corners. Make the original native pixels available where changes in support, geometry, or rendering are suspected. |

Verify decode, channels, orientation and color interpretation from the
actual files. Document any default for untagged files and use a fixed raw
development recipe when needed. Use the same display treatment and compare
tone as delivered. Establish correspondence from the declared geometry or
stable landmarks across depths. A local transform may help identify a
source feature. Grade the actual saved geometry, including missing content.

Scan the delivery views first for focus, composition, color and larger
discontinuities. Inspect the native rows and perimeter for structure, seams,
occlusion and processing traces. Evaluate each output against the brief
independently. Side-by-side comparisons can point to a missed issue. Check
the originals before changing a grade when correspondence or origin matters.

Use evenly spaced thumbnails, a local focus curve, or source access to
locate witnesses. Confirm that a witness shows the same feature with
adequate signal and compatible pose, light, visibility and sampling. Noise,
sharpening, defocus edges and moving reflections can win a focus metric.
At a difficult boundary, inspect focused foreground, focused background,
and the transition when a claim depends on them. An inherited limitation
and a stacking defect can both reduce the delivered-image score. Use
origin to test the finding internally. [Noise-robust focus evidence](https://fusiello.github.io/papers/tip13.pdf), [defocus spread at boundaries](https://arxiv.org/abs/2012.14678)

### Escalate a specific check

Expand inspection when a critical feature was missed, a visible defect
needs diagnosis, or resolving an ambiguity could change a criterion's
anchor or the total's severity band. Common triggers include a lost margin,
a doubled line, incompatible poses, apparent loss of source-supported
detail, and source-limited softness in a required area.

1. Open the area in the saved image at native scale. Inspect likely source
   peaks and their neighbors, or the alternate pose, depth edge, channel,
   or margin that tests the ambiguity. Compare matched locations and check
   context beyond the proposed defect.
2. If the answer could still change the grade, widen the search to the
   plausible frames and regions. Use the criterion cards and controls below
   for the disputed check. Exhaust the plausible correspondence or focus
   evidence before calling a gap capture-limited.
3. If evidence remains ambiguous, assign the lower of the plausible anchors
   supported by the observed saved image and brief. Where only the origin is
   uncertain, grade the visible impact. A failure of mandatory verification
   defeats that requirement when the brief explicitly requires verification.

Keep enough working evidence to repeat the check, such as the location,
scale, candidate and witness IDs, and plausible causes. A routine review
ends when the shared sheet covers the critical features and any remaining
questions cannot change the grade.

## 3. Calculate the total

Assign each relevant criterion its lowest supported anchor. Multiple
separate defects can raise the impact when their combined extent warrants
it. Count each defect under its primary criterion. For example, a doubled
silhouette from misalignment belongs under geometry. An independent veil
on the same edge belongs under boundaries.

| Anchor | Impact on the intended use |
| ---: | --- |
| 100 | Clean at the specified scales and tolerances |
| 90 | Minor trace with negligible effect on use |
| 75 | Noticeable compromise with essential content still usable |
| 50 | Major defect that requires repair for the intended use |
| 0 | Unusable because an essential requirement is defeated or the image broadly fails |

| Criterion | Weight |
| --- | ---: |
| F · Focus coverage and local sharpness | 25 |
| S · Fine structure and factual fidelity | 15 |
| B · Boundaries, occlusion, and material layers | 20 |
| G · Geometry and temporal coherence | 15 |
| T · Tone, color, illumination, and highlights | 10 |
| N · Noise, optics, and processing artifacts | 5 |
| C · Canvas coverage and saved rendering | 10 |

Compute the weighted mean of the applicable anchors. Exclude a criterion
only if all its checks are inapplicable to the brief. Divide by the sum of
applicable weights and keep the unrounded mean. A missing or unreadable
result scores 0.

The lowest applicable anchor determines the delivery band. Within that band,
map the weighted mean linearly from its input range to the total range. The
lower input endpoint maps to the lower total endpoint.

| Lowest anchor | Weighted mean range | Total range | Delivery |
| --- | ---: | ---: | --- |
| 100 or 90 | 90–100 | 85–100 | Pass |
| 75 | 75–98.75 | 70–84 | Conditional |
| 50 | 50–97.5 | 1–69 | Fail |
| 0 | Any | 0 | Fail |

The upper weighted means for the conditional and major bands come from a
single defect at the smallest criterion weight of 5, with all other criteria
clean. These endpoints stay fixed when criteria are inapplicable.

For a weighted mean `m`, input endpoints `a` and `b`, and total endpoints
`l` and `h`, use the following calculation.

```text
total = l + (h - l) × (m - a) / (b - a)
```

Round the final total to the nearest integer, with halves rounding up. Skip
the calculation and return 0 for an unusable result. A single noticeable
boundary defect with everything else clean has a mean of 95 and scores 82.
A second noticeable canvas defect lowers the mean to 92.5 and the score to
80. A major filled border with everything else clean scores 65. A wrong
required serial number scores 0. Return only the total for each render.

## 4. Criterion cards

Use the score anchors in Section 3. The examples below describe
typical progression from 100 to 0. Interpret them at the specified viewing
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

**100** retains useful sharpness across the required supported range and
respects the blur policy. **90** has trace softness on an incidental patch.
**75** has a clear soft band or an unwanted change in background blur while
essential subject detail remains usable. **50** loses useful focus across a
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

**100** preserves the relevant identities and topology. **90** slightly changes
an incidental width or contrast. **75** erases or changes isolated small
features while the intended reading survives. **50** repeatedly removes or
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
layer order. Trace the known contour through the affected section. Check halo
width, affected contour length, and the side of the edge when meaningful.
Test whether the color or softness follows a real shadow, optical fringe,
reflection, translucent edge, or the expected bokeh. An opaque layer and a
translucent layer have different expectations.

**100** preserves recognizable contours and visibility relationships. **90**
has a faint or short trace on a secondary edge. **75** has a clear but localized
halo, spill, or boundary blur with legible layering. **50** shows repeated or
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

**100** is coherent in the target view or permitted source pose. **90** has a
small isolated displacement with negligible impact. **75** has visible local
jitter, doubling, or warp with the main shapes intact. **50** shows broken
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

**100** shows coherent tone and credible material appearance. **90** has a
small, low-impact bias. **75** shows a visible seam, cast, or tonal loss in a
secondary area. **50** has conspicuous patchiness, substantial clipping, or a
material change in color or gloss. **0** destroys essential tonal or color
information or the required appearance. If exposure, light, or view changed,
grade consistency against the brief and the available witnesses. Account for the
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

**100** has clean or coherent texture and noise for the intended use. **90**
has minor native-scale grain or a processing trace. **75** has visible but
tolerable grit, banding, ringing, or similar artifacts. **50** substantially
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

**100** delivers the required framing, support, and rendering. **90** has a
negligible difference in a secondary margin or property. **75** has a visible
but survivable loss such as an incidental border intrusion. **50** withholds a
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
| How much thin detail survived? | Trace supported lines or count reliably identified markings. Check matched length or count over the supported total and report extra or duplicated structures with locations. | Occlusion or uncertain identity. A width change within registration and sampling uncertainty has weak evidentiary value. |
| How large is a halo, seam, or ghost? | Check width, affected length or area, and contrast. Inspect both sides of the contour and use unaffected nearby stretches as controls. Check the worst patch as well as typical extent. | Genuine shadow or reflection, inherent defocus spread, inaccurate contour, and candidate-dependent masks. |
| Is the texture rougher, or is there a tone jump? | On homologous patches with comparable illumination, inspect a detrended flat-area residual and record robust spread or spatial pattern. Use matched, unclipped regions to measure luminance or color differences. | Signal-dependent noise, real fine texture, different raw development or transfer curves, and actual changes of light. Treat a single flat-patch residual as a noise proxy. |

Gradient energy, entropy, generic image-quality scores, and max-over-source
similarity can prioritize inspection. Each is also sensitive to factors such
as sharpening, grain, composition, crop, exposure, or source pose. PSNR or
SSIM against a selected frame measures similarity to that frame over the
chosen region, including its blur and rendering. Use local witnesses and
verified features to decide fidelity. Keep measurement uncertainty and the fraction of applicable checks the
measurement could address in the working evidence. [Metric
evidence audit](05-synthesis/metric-evidence-audit.md)

For calibration, use clean controls, obvious failures, hard source cases,
and defects with benign lookalikes. Review independently before discussing
disagreements. Resolve disagreements at the feature and in the original
frames. Keep any comparisons, timing, and diagnostic notes with the
experiment. Use the bracket or capture group as the unit of comparison
and include failed deliveries. [Research validation protocol](03-measurement/validation-protocol.md)

## 7. Worked examples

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
