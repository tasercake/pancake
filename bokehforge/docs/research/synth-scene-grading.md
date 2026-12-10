# BokehForge Synth scene-grading rubric

Rubric version `synth-realism-v1`.

Score how convincingly a generated scene could pass as an in-camera or
post-processed photograph on a scale of **0–100**. Apply this rubric during
generator research to identify visible defects and compare scene-generation
rules. Record file integrity, focus coverage, and repeatability as generator
diagnostics. Publish every completed stack in production.

Use the [asset-grading rubric](synth-asset-grading.md) to review the visible
contribution of a single asset across its intended uses in Synth.

## Prepare the review images

1. Read the generation receipt and dataset manifest for the scene ID, seed,
   scene type, subject, capture mode, and native dimensions. Use the subject
   and recorded aim to identify the intended feature. Fix the intended
   photographic view before scoring.
2. For a single exposure, use the lens-on frame nearest the intended feature's
   focus. Use the [generator's defocus model](../../src/bokehforge/data/_focus_sweep.py)
   to compare focus distances, accounting for axial rail offsets where present.
   If a sparse sweep skips an otherwise visible feature, render an auxiliary
   native-resolution exposure focused on that feature. Keep the scene, aperture,
   capture mode, and render settings consistent with the scene's focal frames.
   Record the exposure's source and focus distance.
   First-hit depth near the projected aim can locate the focus surface. Confirm
   its identity in the reference and record any obstruction of the intended
   feature. For a finished stack, use a pinned stacking and finishing recipe.
3. View the whole image at a common fit-to-view size and inspect one or more
   meaningful crops at 1:1. Use a fixed display transform and finishing recipe
   within a comparison cohort. A repeatable preview recipe is Blender AgX to
   sRGB with Look set to None, exposure set to 0 EV, gamma set to 1, and a
   1440-pixel long edge for fit-to-view. Record the actual recipe and software
   version. Use the [depth-of-field-disabled reference](../data.md#capture-and-reference)
   to inspect geometry, materials, and detail that blur may hide in the
   photographic view.
4. Compare with real photographs of similar subjects, magnification, framing,
   and intended finish. Inspect the images directly and base the grades on
   visible evidence. Mark a scene **unscored** and record the reason if required
   evidence is missing or unreadable. A readable view of a failed scene can
   earn zero.

### Photographic anchors

In *Jumping Spider Portrait*, green eye reflections and fine facial hairs stay
crisp while the legs soften. In *A Shy Beetle*, foreground leaves partly hide
the beetle and give the scene depth. *Patterned Wing Scales — Close-up* shows
irregular overlapping scales and localized blue glints in a tight focus stack.
*Metallic Wasp on Flower* retains convincing material detail in a vivid pink
and yellow scene. Use these anchors for comparable macro views and match the
photograph to the genre for other scene types. [Bugs & Beans portfolio](https://photos.penukonda.me/)

## Grade the six criteria

| Criterion | Points | Full-credit evidence |
| --- | ---: | --- |
| Materials and fine structure (`materials`) | 25 | Texture and microstructure hold up at the intended magnification. Hairs taper, scales overlap, and facets follow curvature. Gloss, roughness, wear, and translucency vary where the material calls for it. |
| Subject and surroundings (`subject`) | 20 | Anatomy, posture, scale, and object placement are credible. Subjects make plausible contact with supports. Objects, debris, and foliage look like parts of the same environment. |
| Focus and lens rendering (`optics`) | 20 | Detail is sharp where the photograph calls for it. Focus falls away credibly across near and far surfaces, including fine silhouettes and occlusion edges. A finished stack can resolve the intended subject while leaving the surroundings soft. |
| Lighting and reflections (`lighting`) | 20 | Catchlights, shadows, specular reflections, and illumination falloff agree with a plausible lighting setup. Flash, ambient light, and controlled studio light can each earn full credit. |
| Photographic finish (`finish`) | 10 | Tone, color, and sharpening preserve material character and fine detail. Strong color, deep blacks, and fine grain can fit the photograph. Fireflies, render noise, halos, and smeared detail cost points. |
| Viewpoint and crop (`viewpoint`) | 5 | The viewpoint feels photographable and the crop serves the intended feature. A tight detail, a partially hidden subject, and a wider habitat view can each earn full credit. |

Apply the same integer scale to each criterion.

| Grade | Evidence |
| ---: | --- |
| 4 | Convincing at fit-to-view and on close inspection. |
| 3 | Convincing at fit-to-view, with a small discrepancy on close inspection. |
| 2 | A clear discrepancy on close inspection. |
| 1 | A dominant synthetic cue visible at fit-to-view. |
| 0 | Failure of the criterion breaks the photographic illusion outright. |

Credit plausible photographic choices such as selective focus, partial
occlusion, saturated color, or deep shadow. Assign each visible defect to its
primary criterion. Deduct in a second criterion when the defect has a distinct
visible consequence there. Flag uncertain causes as hypotheses. For example,
report a repeated surface pattern and its location before proposing texture
tiling as the cause.

## Calculate the score

For one reviewer, use their six grades. For a three-reviewer panel, have the
reviewers grade independently and take the median grade for each criterion.
Multiply each grade by the criterion's points divided by 4, sum the six values,
and round once to the nearest integer with halves rounded up.

```text
weighted_total = sum(points[criterion] * grade[criterion] / 4)
score = floor(weighted_total + 0.5)
```

For example, grades of 3 for materials and optics and 4 for the other four
criteria give 88.75 points and a score of **89**.

When two independent reviewers identify the same unmistakable synthetic cue at
fit-to-view, cap the rounded score at **74**. A leg visibly passing through an
intact leaf is an example. Record the cue, its image location, and the
reviewers' evidence. With one reviewer, flag potential cap cases for
corroboration and report the rounded weighted score.

| Score | Interpretation |
| ---: | --- |
| 90–100 | Convincing beside comparable real photographs. |
| 75–89 | Photographic at first glance, with visible tells on inspection. |
| 50–74 | Visibly synthetic in parts of the image. |
| 0–49 | Reads as a render or has dominant visual failures. |

## Record the evidence

Write one review per scene. For batches, keep a readable report and a
machine-readable record keyed by scene ID. Include the following information.

- **Scene and settings.** Scene ID, seed as a decimal string, scene type,
  subject, rubric version, generator revision, native dimensions, and reviewer
  count. Keep seeds as strings so large seeds retain their precision.
- **Image evidence.** Paths to the fit view, the native image, and the reference
  used in diagnosis. Record the focus source, display recipe, and inspected
  crops as half-open `[left, top, right, bottom]` boxes in native pixels measured
  from the top-left corner. Name the image for each crop.
- **Scores.** Six criterion grades, the unrounded weighted total, final score,
  and any cap candidate or confirmed cap. For a panel, retain the individual
  grades as well as the median grades. Record review confidence and any
  evidence limitation that could materially change a grade.
- **Findings.** Identify any convincing photographic cues. For each defect,
  give its visible location, relevant criterion, observed effect, and severity.
  Mark suspected causes explicitly and identify the highest-impact correction
  supported by the evidence. Keep the notes specific enough for another
  reviewer to find the issue in the image.

Keep generated evidence and reports in the repository's ignored `artifacts/`
directory. Verify that every assigned scene has a review or a recorded reason
for being unscored.

## Compare generator revisions

Use a fixed cohort and viewing recipe. Record the renderer build, resolution,
sample settings, asset identities, and capture preset. Check that the same
seeds still produce comparable scene types and intended subjects across
revisions. Compare the score distribution and the six grades by scene type,
including low-scoring scenes and unscored cases.

The weights and bands are proposed calibration targets. To calibrate them,
mix unlabeled Synth images and held-out real photographs matched by subject
scale and intent. Have reviewers record whether each looks photographic before
revealing its source. Compare the photographic vote rate for Synth images in
the 90–100 band with the rate for the matched real photographs.
