# BokehForge Synth asset-grading rubric

Rubric version `synth-asset-realism-v1`.

Score one asset from **0–100** on how convincingly its visible contribution
could appear in a real photograph and how well that contribution holds up
across the ways Synth can use it. An asset can be a surface map, a splat or
mesh, a volume, a sky, or a bundle that the generator places as one unit.
Every point comes from visible evidence. Use the results during development to
improve the rules that build scenes. For a completed scene, use the
[scene-grading rubric](synth-scene-grading.md).

## Define the intended use

Record the asset's visual role and the generator's allowed uses before
reviewing the renders. Specify what it contributes, such as an object's shape,
the relief on a surface, the visible sky, the illumination from that sky, or
several of these together. Record the relevant physical scale or angular size,
closest and farthest intended views, allowed camera angles, placement and
orientation, lighting, and any supported repetition or layering. A sky used
for illumination is judged through the light and reflections it produces. A
visible sky also has to hold up as a backdrop.

Use the generator's actual distribution of conditions. An object used on a
surface may have a supported contact face. A floating or freely orbitable
object can expose its underside. A texture laid across a wall may repeat many
times in one shot. Test these uses when the rules allow them. Record the tested
conditions with the score so it describes the evidence available for an
unbounded scene generator.

## Prepare the visual evidence

1. **Show the asset at its intended scale.** Use the pipeline's render and
   material settings, with a clear view of the contribution being graded.
   Inspect the whole view at a common display size and meaningful crops at
   one screen pixel per rendered pixel. Include an in-focus diagnostic when
   blur could hide a seam, broken edge, or missing detail. Include a wider
   view when the asset also needs to read at a distance.
2. **Show the asset in a representative scene.** Keep the other scene inputs
   fixed when comparing variants. For a map, layer, or lighting input, also
   render the same test surface or scene with a neutral or known-good input
   in that slot. This makes it possible to attribute changes in appearance
   to the asset. Keep the camera, exposure, display transform, and finishing
   recipe fixed within each matched setup.
3. **Exercise valid combinations.** Include ordinary uses and plausible
   extremes, such as a close oblique view under raking light or several
   instances together in a wide view. Use a recorded set of seeds, placements,
   or viewpoints that includes combinations held out from development when
   available. Keep those choices fixed across revisions. Check the allowed
   conditions most likely to expose a visible failure, including the back
   and underside when they can appear in the scene.
4. **Compare with photographic references.** Match physical scale, viewing
   distance, material or subject, and lighting where possible. Compare a map
   through its rendered effect against a photographed surface under comparable
   conditions. A readable render that exposes a failure can earn zero. Mark
   the review **unscored** and explain the reason when essential evidence for
   the declared role is missing or unreadable.

### Example review setups

| Asset and role | Views or effects to inspect |
| --- | --- |
| Mesh, splat, or other 3D object | Look at the outline, proportions, and fine features from the front, sides, back, and any exposed underside. Use an actual support or neighboring object for scale. Inspect contact, overlap, and the shadow the asset contributes where those effects matter. |
| Color texture or decal | Apply it to a representative surface at the intended world size. Check it straight on and at a shallow angle, through the intended distance range, and across joins or repeated placements where applicable. Look for scale errors, visible repetition, and lighting painted into the image that conflicts with scene lighting. |
| Bump, normal, or displacement map | Compare the mapped surface with the same surface using a neutral map. Sweep light across it and inspect close and oblique views. Look for credible relief size, direction, and transitions. Inspect silhouette changes when the map is used to displace the surface. |
| Roughness, opacity, emission, or other material input | Keep the other material inputs fixed. Use lighting, reflections, or a backdrop that makes the intended effect visible. Check that the effect has believable intensity, scale, and variation under the conditions the material can encounter. |
| Sky panorama or HDRI | For a visible sky, inspect the horizon, cloud scale, seams, and angles the camera can see. For a lighting role, use matte and glossy objects and a surface that receives shadows. Compare the apparent light sources with the direction, color, softness, and strength of their effects through supported rotations and exposures. |
| Volume, foliage card, or other layered element | Inspect the contribution in front of and behind scene elements, from allowed directions and distances. Check edges, density, overlap, and any light transmission the element is meant to provide. |

For other asset types, choose a fixture that exposes their actual contribution
and apply the same criteria.

## Grade the six criteria

| Criterion | Points | Full-credit evidence |
| --- | ---: | --- |
| Form and scale (`form_scale`) | 20 | The asset's shape, proportions, spacing, and apparent physical scale are credible for its role. Relief on a map, clouds on a sky, and anatomy on a model each read at the expected scale. |
| Detail at viewing scale (`detail`) | 20 | Features have plausible size, variation, and crispness at the views the pipeline produces. Fine structure holds up at close range, and the contribution reads naturally at a distance. Smooth materials can earn full credit. |
| Material and light response (`response`) | 20 | Color, highlights, shadows, translucency, and emitted light behave credibly for the effects this asset supplies. A lighting asset produces illumination and reflections consistent with the apparent sources. |
| Consistency across views (`consistency`) | 15 | Features stay attached to the same surfaces as the camera moves. Changes in visibility, shading, and reflections make sense. Newly exposed regions hold up, and edges and joins remain coherent. |
| Fit in a scene (`integration`) | 15 | Where the asset meets other elements, its scale cues, contact, boundaries, overlap, and light interactions belong in the same photograph. The contribution blends into the representative scene at the intended placement. |
| Procedural reuse (`reuse`) | 10 | The contribution stays credible across sampled placements, orientations, and combinations under the generator's normal settings. Repeated uses look natural at the density and spacing those rules produce. |

Apply the same integer scale to each criterion. Use the evidence relevant to
the asset's role. For a bump map, form is the apparent relief it contributes
when rendered on a surface. Grade across the tested use range and include the
view that shows each criterion's clearest failure.

| Grade | Evidence |
| ---: | --- |
| 4 | Convincing in the tested uses at fit-to-view and on close inspection. |
| 3 | Convincing at fit-to-view, with a small discrepancy on close inspection. |
| 2 | A clear visible discrepancy on inspection or a recurring small tell across uses. |
| 1 | A dominant synthetic cue visible at fit-to-view in a valid use. |
| 0 | The asset's contribution fails the criterion outright in its intended role. |

Assign each defect to its primary criterion. Deduct in a second criterion
when it has a distinct visible consequence there. For example, a beetle
that collapses when viewed from underneath loses credit for consistency if
that angle is allowed. A conspicuous repeat every few tiles loses credit for
procedural reuse if that many tiles can appear in one view. Describe what is
visible and mark suspected causes as hypotheses.

## Calculate the score

For one reviewer, use their six grades. For a three-reviewer panel, have the
reviewers grade independently and take the median grade for each criterion.
Multiply each grade by its criterion's points divided by 4, sum the six values,
and round once to the nearest integer with halves rounded up.

```text
weighted_total = sum(points[criterion] * grade[criterion] / 4)
score = floor(weighted_total + 0.5)
```

A 3 for detail, a 2 for consistency, and a 4 for each remaining criterion
give 87.5 points and a score of **88**.

When two independent reviewers identify the same unmistakable synthetic cue
at fit-to-view in a valid use, cap the rounded score at **74**. Record the
uncapped total, the affected use, and the render that shows the issue. With
one reviewer, flag a potential cap and report the rounded weighted score.

| Score | Interpretation |
| ---: | --- |
| 90–100 | Convincing beside comparable photographic evidence across the tested uses. |
| 75–89 | Credible at first glance, with visible tells on inspection or in particular tested uses. |
| 50–74 | Visibly synthetic in part of the intended use range. |
| 0–49 | The contribution has dominant failures in its intended role. |

## Record the review

Record one score per asset for the declared role and use range. Keep the
score alongside the conditions that passed and the conditions that visibly
failed. In a batch, provide a readable report and a machine-readable record
keyed by asset ID and revision.

- **Asset and use.** Record the asset ID, revision, type, visual role, physical
  or angular scale, declared use range, and rubric version.
- **Evidence.** Record the renderer and display recipe, fixture and comparison
  input, camera and light settings, placement, and scene seeds as decimal
  strings. Link the renders and photographic references. Identify crops as
  half-open `[left, top, right, bottom]` boxes in native pixels from the
  top-left corner of the named image.
- **Grades.** Record the six grades, weighted total, final score, cap or cap
  candidate, and any evidence limitation that could change the grade. Retain
  individual grades for a panel. Give the reason for any unscored review.
- **Findings.** Name the strongest realistic cue and the highest-impact
  visible failure. Record its location, severity, and the setup in which it
  occurs. For reuse, record the combination that exposed it so another
  reviewer can reproduce the view.

Keep renders and review reports in the repository's ignored `artifacts/`
directory. Compare revisions under the same fixtures, references, and sampled
conditions. Group batch results by visual role and intended scale, including
low-scoring assets and unscored cases. Calibrate the proposed weights and score
bands against blind reviews with comparable photographs and known synthetic
examples.
