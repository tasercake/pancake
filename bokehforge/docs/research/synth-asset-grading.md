# BokehForge Synth asset-grading rubric

Rubric version `synth-asset-realism-v2`.

Score whether an asset's visible contribution can pass for a photograph,
especially at the closest scale Synth will render. A high score requires
evidence that holds up under close inspection and blinded comparisons with
photographs. Grade the rendered contribution, including any geometry,
materials, or layers the generator places as one unit. Use the
[scene-grading rubric](synth-scene-grading.md) for the whole scene. Use asset
reviews during development to improve generation rules.

## Define the photographic brief

Freeze the brief and review plan before seeing candidate renders. Use the
same plan across revisions.

| Decision | What to fix |
| --- | --- |
| Role and use envelope | State what the asset contributes and where Synth can place it. Record supported orientations, viewing angles, lighting, nearest and farthest framing, contact with other elements, and how often it can repeat, overlap, or vary. Derive these from the generator's actual use. |
| Closest intended view | Record the field width or angular span, sensor or lens settings where relevant, native output dimensions, and effective sampling on the feature, such as micrometres per pixel. Fix which regions must be sharp. |
| Defining features | Name the visible structures or light effects that establish the subject or material at that scale. Examples include feather barbules, the root and taper of a hair, machining marks across a bevel, or the shape and softness of a reflection. Record the smallest features comparable photographs actually resolve. |
| Comparison and coverage | Choose the photos, normal setups, hardest valid setups, and held-out combinations. Fix the close crops and any deliberate variations. A different use envelope calls for a separate score. |

A supported object may keep its contact face hidden. An orbitable object must
hold up wherever its underside or back can enter a valid shot. A sky that
supplies illumination must hold up in the shadows and reflections it creates.
A sky that also serves as a backdrop must hold up at the visible angular scale.

## Collect the diagnostic evidence

1. **Keep the photographic setup matched.** Render at the declared physical or
   angular scale with the intended export resolution and ordinary production
   optics. Use the same camera, display transform, exposure, and finishing
   recipe within a matched comparison. Inspect the whole frame at a common
   size and the closest crops at one display pixel per rendered pixel.
2. **Make the detail visible.** At closest framing, inspect the defining
   feature, a representative area of the material, and a revealing edge, join,
   or reflection where applicable. Fix those crops before review and record
   additional failures you find. If depth of field obscures a relevant region,
   add a refocused frame or a depth-of-field-disabled diagnostic at the same
   framing. For focus sweeps, inspect the relevant frames on both sides of
   focus where the asset contributes silhouettes, occlusions, or reflections.
3. **Use photographs that resolve the required detail.** Match subject or
   material, condition, view, scale, focus, light, and effective resolution
   as closely as the role requires. Use multiple specimens or captures where
   natural variation could explain a difference. Identify the comparable
   feature and record mismatches that limit the comparison. Keep photos from
   asset creation or tuning as source evidence. Reserve independent captures
   for blind validation.
4. **Change the conditions that could expose the asset.** Use normal
   placements and the hardest expected conditions that the generator allows.
   Include a representative scene with scale and support cues. Change angle,
   light, focus, or orientation while fixing the other inputs for that test.
   Test repetition and overlap at the allowed density. Reserve both ordinary
   and demanding combinations from development for the panel review wherever
   the use permits them. For an effect such as relief or illumination, render
   the same fixture with a neutral or known-good input to isolate the asset's
   contribution.

An essential view, effect, or photographic comparison must be readable at the
scale that matters to the role. Mark missing essential evidence **unscored**
and name what is needed. A readable test that exposes failed coverage, an
absent feature, or an impossible effect earns the corresponding low grade.

| Asset role | Close evidence to exercise |
| --- | --- |
| Mesh, splat, or other 3D object | Resolve silhouettes, cavities, and small attachments from exposed sides. Move the key light. Check contact, reflected detail, and the same feature through focus and a nearby viewpoint. |
| Texture, decal, or relief map | Check whether pigment, height, and highlights agree at world scale. Inspect a raking view, a seam, and the allowed repeat density. Sweep light direction to check the sign and shape of relief. |
| Roughness, opacity, emission, or other material input | Place a clear highlight, dark reference, or backlight where it exposes the effect. Check intensity, structure, edges, and how the effect moves when the view or light moves. |
| Sky or lighting environment | Inspect available horizon, seams, and cloud detail. Compare rendered reflections and shadow direction, color, and softness on matte and glossy witnesses under permitted rotations. |
| Volume, foliage card, or layered subject | Check the silhouette and interior through foreground and background occlusion. Check layer order, apparent density, and backlit transmission in the closest permitted view. |

## Grade the visible contribution

Grade each applicable criterion at its worst supported outcome in the
required setups. Give the finding a primary criterion. Score a second
criterion only for a distinct visible consequence. Record the observation
and location before proposing a cause. Count visible defects inherited from
source data or introduced by rendering the asset. Use a matched fixture or
a known-good input to resolve uncertain attribution.

| Criterion | Weight | What to inspect |
| --- | ---: | --- |
| Form and scale (`form_scale`) | 15 | Silhouette, anatomy or assembly, thickness, spacing, physical proportions, and placement scale. |
| Resolved detail (`detail`) | 30 | At native pixels, compare identifiable structure, spatial variation, and edge quality. Check whether pores are discrete, hairs taper and attach, and tool marks follow the cut. Mottling, grain, and sharpening can hide missing structure. Smooth materials earn full credit when the observed surface is consistent with the photographs. |
| Material and light response (`response`) | 25 | Color, local roughness, moving highlights, shadowing, scattering, transparency, or emission as the role requires. Check whether the change under different lighting agrees with the surface or medium. |
| View and focus coherence (`consistency`) | 15 | Features stay attached, openings reveal coherent interiors, and boundaries behave across viewpoint and focus. Inspect popping, double silhouettes, halos, and changing layer order. |
| Contact and integration (`integration`) | 10 | Scale cues, contact, occlusion, cast shadows, and received or reflected light agree with the representative scene. |
| Variation and reuse (`reuse`) | 5 | Documented variation, repetition, and layering stay plausible under the actual placement rules, including in the closest revealing view. |

Decide applicability from the brief. Where a criterion genuinely falls
outside the role, record it as inapplicable and renormalize the remaining
weights. Missing evidence for an applicable criterion leaves the review
unscored.

| Grade | Worst visible outcome for the criterion | Asset score ceiling |
| ---: | --- | ---: |
| 5 | The relevant features or effects are resolved and fall within the variation of comparable photographs throughout the tested uses. | 100 |
| 4 | The contribution remains photographically plausible in every tested use. Direct comparison reveals a small mismatch in detail or response that could occur in a photograph of this subject. | 100 |
| 3 | A definite synthetic cue is visible at native scale in a valid use. Examples include fused serrations, a repeated grid of pores, a doubled hair, or texture that smears through a sharp focus plane. | 74 |
| 2 | A synthetic cue is unmistakable at fit-to-view, or the closest sharp view shows a defining feature missing or materially wrong. Examples include opaque insect wings in a backlit role or relief that reverses direction under raking light. | 49 |
| 1 | A dominant defect makes a major part of the asset visually implausible in a valid use. Examples include a visibly hollow head with a front-only shell or a highly polished material retaining baked highlights through a light change. | 29 |
| 0 | The asset fails to deliver its essential visible contribution in a valid use. Examples include coverage collapsing over the intended subject or a lighting-only asset producing no intended lighting effect in a working fixture. | 19 |

## Verify the upper bands against photographs

Use this test to qualify a score of 90 or above. Run the blind comparisons
before the reviewers see source labels or labeled comparisons.

1. **Build held-out photo/render pairs.** Use independent photo captures and
   rendered setups matched to the closest intended scale and finish. Include
   the conditions most likely to reveal the asset. Predeclare separate groups
   for materially different close uses, such as front lighting and
   transmission. Test each group at native pixels. Match background,
   framing, and presentation so the asset drives the choice. Hide file
   names and metadata that identify the source.
2. **Randomize and collect judgments.** Fix the trial count and review plan
   before seeing choices. Randomize which side contains the photograph and
   assign each pair at random to one of at least three independent reviewers.
   Ask which image is the photograph and where they see the evidence. Record
   choices before revealing sources. Use one primary choice per independently
   sampled pair. Treat reused captures, additional crops, adjacent focus
   frames, and repeated judgments as diagnostic evidence from the same setup.
   Retain all trials and record choices by reviewer and setup.
3. **Check the comparison works.** Interleave at least ten control pairs per
   group with known synthetic tells at the tested scale. Use comparable
   lighting and framing. Require at least 80% correct on those controls to
   use the group. If background, processing, or other source cues give away
   the answer, repair the setup and repeat the affected group with fresh
   evidence.
4. **Bound discrimination near chance.** For each predeclared group, compute
   the central 90% exact binomial interval for the fraction choosing the real
   photograph. Use both bounds so consistent selection of either source can
   reveal a difference. To qualify for the 90s, the whole interval must
   fit inside `[0.35, 0.65]` in every group. Above 94, require
   `[0.40, 0.60]` in every group. For example, 20 correct out of 40 gives
   approximately `[0.361, 0.639]`. Forty correct out of 80 gives
   `[0.403, 0.597]`. Six out of 12 yields `[0.245, 0.755]` and leaves
   a wide range of plausible detection rates.
   [Clopper and Pearson's exact interval](https://doi.org/10.1093/biomet/26.4.404)

```python
from scipy.stats import binomtest

interval = binomtest(correct, trials).proportion_ci(0.90, method="exact")
```

These limits are rubric calibration targets for the declared review
conditions. Retain trial groups, the detection rates, and the intervals
with the score. Keep individual diagnostic cues in the report even when the
blind comparison qualifies.

## Calculate and interpret the score

Use the lowest applicable ceiling across the evidence and the witnessed
defects. Take the lowest ceiling from the applicable grades and any
independently corroborated worse cue as the defect ceiling.

| Strongest evidence available | Evidence ceiling |
| --- | ---: |
| One reviewer or a provisional review | 79 |
| Three independent diagnostic reviews with the held-out setups inspected | 89 |
| The diagnostic panel and a passing blind interval within `[0.35, 0.65]` for every group | 94 |
| The diagnostic panel and a passing blind interval within `[0.40, 0.60]` for every group | 100 |

A valid blind group whose interval falls wholly below 0.35 or above 0.65
imposes an evidence ceiling of **74**, even when reviewers cannot isolate the
visual cue. Use the provisional ceiling of 79 when the independent diagnostic
review or its held-out setups are incomplete and the essential evidence is
otherwise readable.

For a provisional review with fewer than three reviewers, report individual
scores using each reviewer's own grades and defect ceilings. With three
reviewers, take the median grade for each criterion. Apply the ceiling for
any worse visible cue that two reviewers independently corroborate. Use
the most severe outcome both substantiate at the stated viewing scale.
Resolve a disputed cue with a fresh independent check of the relevant
evidence. Keep the panel score provisional while a disputed finding could
materially change the score.

```text
diagnostic_total = 100 * sum(weight * grade / 5) / sum(applicable_weights)
score = min(floor(diagnostic_total + 0.5), defect_ceiling, evidence_ceiling)
```

An otherwise excellent brass part with clearly fused machining marks in its
required sharp crop earns a 3 for detail. Five grades of 5 and that grade of
3 yield a diagnostic total of 88. The native defect limits the asset score
to **74**, even if the whole frame looks photographic. When a ceiling ties
revisions, compare the underlying grades, the severity of the limiting cue,
and how many valid setups expose it.

| Score | Interpretation |
| ---: | --- |
| 95–100 | Hard to distinguish from matched photographs at the closest scale, with tight bounds on discrimination across the tested uses. |
| 90–94 | Hard to distinguish in the tested close comparisons, with wider bounds on discrimination. |
| 75–89 | Photographically plausible on close inspection, with residual mismatches or limited validation. |
| 50–74 | Holds up in some views, with an identifiable synthetic cue on close inspection or other visible compromises. |
| 0–49 | An unmistakable synthetic cue at ordinary viewing size, a defining close feature that's wrong or missing, or a more severe breakdown. |

## Record the review

Keep a readable report and a machine-readable record keyed by asset ID,
revision, and role.

- **Asset and brief.** Record the rubric version, asset and generator
  revisions, role, physical or angular extent, closest framing and effective
  sampling, defining features, allowed uses, tested conditions, and holdouts.
- **Evidence.** Link the renders, fixtures, and photographic references.
  Record the capture, renderer, and display recipe, focal settings, lighting,
  placement, and scene seeds as decimal strings. Cite the named image and a
  half-open native pixel box `[left, top, right, bottom]` for each significant
  finding. Include the sharp view that exposes each limiting defect.
- **Judgment.** Retain individual grades, panel medians, applicability,
  unrounded diagnostic total, both ceilings and their evidence, and the
  score or unscored reason. Give each blind group's trial count, correct
  choices, interval, and control results. State evidence limitations.
- **Findings.** Name the strongest photographic cue, the defect that most
  limits the score, and the first visual change to test. Note the setups
  where it appears so another reviewer can reproduce it.

Keep renders and review reports under the repository's ignored `artifacts/`
directory. Compare revisions with the same brief and matched review set,
including low-scoring assets and unscored cases. Preserve version 1 scores
as historical records. Regrade the evidence under version 2 to compare
against new scores.
