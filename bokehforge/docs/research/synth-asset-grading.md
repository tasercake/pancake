# BokehForge Synth asset-grading rubric

Rubric version `synth-asset-realism-v5`.

Score whether an asset's visible contribution can pass for a photograph,
especially at the closest scale Synth will render. A high score requires
evidence that holds up under close inspection and blinded comparisons with
held-out photographic references. Grade the rendered contribution, including
any geometry, materials, or layers the generator places as one unit. Use the
[scene-grading rubric](synth-scene-grading.md) for the whole scene. Use asset
reviews during development to improve generation rules.

## Review splats from paths

Use one independent reviewer for the ordered Gaussian PLY paths. Start with
the path-only protocol, grade table, and score formula here. Other sections
describe supplemental evidence and panel validation.

1. **Open all evidence packets in one call.** From this rubric's checkout,
   run the command below with the input paths. The helper reads saved
   sidecars, includes the backing mesh where present, and renders using
   Stackroom's hardware WebGPU still renderer. The last line lists the
   ordered packets and any saved use and scale information as JSON. Each
   packet includes the required orbit or complete saved camera sequence,
   two native-pixel crops, a larger contextual view, and a pinned labeled
   diagnostic photograph when the subject matches. Inspect the packets at
   original resolution. Repeat runs reuse rendered packets when the PLY,
   saved use and views, and renderer revision match.

   ```sh
   uv run --project bokehforge --frozen python \
     research/experiments/splat-generation/review.py --grade-packets -- \
     /path/to/first.ply /path/to/second.ply
   ```

   A Codex reviewer can render and open the packets in one `functions.exec`
   call. Set `checkout` to the checkout containing this rubric and fill
   `paths` from the input list.

   ```javascript
   const checkout = "/path/to/checkout";
   const paths = ["/path/to/first.ply", "/path/to/second.ply"];
   const quote = s => "'" + s.replaceAll("'", "'\\" + "''") + "'";
   const run = await tools.exec_command({
     cmd: "uv run --project bokehforge --frozen python research/experiments/splat-generation/review.py --grade-packets -- " +
       paths.map(quote).join(" "),
     workdir: checkout, yield_time_ms: 30000, max_output_tokens: 4000,
   });
   if (run.exit_code !== 0) { text(run); exit(); }
   const index = JSON.parse(run.output.trim().split("\n").at(-1));
   text(index);
   for (const [code, picture] of await Promise.all(index.packets.filter(p => p.packet)
     .map(async p => [p.code, await tools.view_image({path:p.packet, detail:"original"})]))) {
     text(code);
     image(picture.image_url, "original");
   }
   ```

2. **Make the first grading pass from the packets.** Use the declared scene
   description, scale and camera scope in the packet index. The default
   for a standalone splat is one baked-appearance
   object in all-in-focus stills at apparent macro scale. Use recorded
   physical scale where available. Judge coverage and silhouette across
   the overview and form, detail, material, and contact in native crops.
   Exercise additional lighting, focal planes, or reuse when the declared
   use calls for those conditions. Use a comparable labeled photo at the
   required scale. A conditioning image is source evidence. When the included
   photograph is suitable, use it directly.
3. **Open extra evidence when it could affect the score.** Use the grade
   bounds below. If they differ or a required feature is unclear, open
   the decisive native frame under the candidate's `views/` directory or
   get the missing matching photo. A visible failure in a valid rendered
   setup earns the corresponding grade. Use `-1` for essential evidence that
   remains missing.
4. **Return only the scores.** Use the generated manifest and images as the
   routine evidence record. Return one bare integer per input PLY path, in
   input order, one per line.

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

## Score the grades

Use an evidence ceiling of **79** for a provisional review. The defect
ceiling is the lowest ceiling warranted by the applicable grades and
witnessed defects. Apply the [evidence ceilings](#calculate-and-interpret-the-score)
for a full panel.

```text
diagnostic_total = 100 * sum(weight * grade / 5) / sum(applicable_weights)
score = min(floor(diagnostic_total + 0.5), defect_ceiling, evidence_ceiling)
```

For a provisional review, record an exact grade or a supported integer
range for each applicable criterion. Calculate the score once using the
lower endpoints and once using the upper endpoints, including the defect
ceiling implied by the grades in each calculation. Apply witnessed ceilings
in both. An unresolved grade can span 0 to 5. When the same integer follows
from both endpoints and the essential evidence is readable, return that
score. Otherwise, inspect the view or feature that can narrow the bounds.
Use exact grades where both full diagnostic reviews must be reconciled.

## Define the photographic brief

Freeze the brief and review plan before seeing candidate renders. Use the
same plan across revisions.

| Decision | What to fix |
| --- | --- |
| Role and use envelope | State what the asset contributes and where Synth can place it. Record supported orientations, viewing angles, lighting, nearest and farthest framing, contact with other elements, and how often it can repeat, overlap, or vary. Derive these from the generator's actual use. |
| Closest intended view | Record the field width or angular span, sensor or lens settings where relevant, native output dimensions, and effective sampling on the feature, such as micrometres per pixel. Fix which regions must be sharp. |
| Defining features | Name the visible structures or light effects that establish the subject or material at that scale. Examples include feather barbules, the root and taper of a hair, machining marks across a bevel, or the shape and softness of a reflection. Record the smallest features comparable photographs actually resolve. |
| Comparison and coverage | Choose the diagnostic references, normal setups, hardest valid setups, and reserved render combinations. Fix the close crops and any deliberate variations. For blind review, fix the collection version and reference matching rule. A different use envelope calls for a separate score. |

A supported object may keep its contact face hidden. An orbitable object must
hold up wherever its underside or back can enter a valid shot. A sky that
supplies illumination must hold up in the shadows and reflections it creates.
A sky that also serves as a backdrop must hold up at the visible angular scale.

## Freeze the held-out reference collection

If a held-out reference collection already exists, reuse it and skip the
collection steps below. Otherwise, curate one collection of about **100
distinct macro reference images** before the first blind review. Plan coverage
from the intended uses before inspecting candidate renders.

1. **Start with the owner's gallery.** Accept these images as camera captures
   and check only their usable detail and coverage at native pixels.
   Fill gaps with other sources chosen for the intended subject and material
   range, closest scales, and revealing focus and lighting conditions.
   [Bugs & Beans](https://photos.penukonda.me)
2. **Screen additional images once.** Show the curating assistant the full
   frame and a native-pixel crop with source information hidden. Admit an
   image if the assistant would accept it as a photograph at that scale and
   can identify no reliable synthetic tell. Unknown or synthetic provenance
   is eligible. Check that the image resolves the feature the benchmark will
   exercise, and keep the admission decision with the curator's records.
3. **Deduplicate and freeze membership.** Select one primary image per
   capture or generation setup. Group near-duplicates, alternate edits,
   crops, and frames from the same stack under one setup ID. Pin source
   locators, full-resolution image hashes, and crop and display recipes in a
   versioned manifest. Tag the subject, material, feature, effective scale,
   view, focus, and light. Record the number of independent matches for each
   critical use. Save the exact source bytes and manifest in the shared
   BokehForge data directory and derive review crops from the pinned recipes.

Reserve the frozen collection for evaluation and use separate development
references for asset creation, training, and tuning. An image or close
derivative used to build a candidate is source evidence for that candidate
and loses blind eligibility. For the same brief, reuse the eligible matches
across revisions and randomize their presentation in a fresh review context.
Share aggregate blind results and cite diagnostic renders for actionable
defects. Keep the collection identities, images, and per-trial votes in the
evaluation records. Give any collection corrections a new version and
compare scores on a common version.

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
3. **Use references that resolve the required detail.** Match subject or
   material, condition, view, scale, focus, light, and effective resolution as
   closely as the role requires. Use multiple specimens or captures where
   natural variation could explain a difference. Identify the comparable
   feature and record mismatches that limit the comparison. Label images used
   for asset creation or tuning as source evidence.
4. **Change the conditions that could expose the asset.** Use normal
   placements and the hardest expected conditions that the generator allows.
   Include a representative scene with scale and support cues. Change angle,
   light, focus, or orientation while fixing the other inputs for that test.
   Test repetition and overlap at the allowed density. Reserve both ordinary
   and demanding combinations from development for independent review wherever
   the use permits them. For an effect such as relief or illumination, render
   the same fixture with a neutral or known-good input to isolate the asset's
   contribution.

An essential diagnostic view, effect, or reference must be readable at the
scale that matters to the role. Mark missing essential diagnostic evidence
**unscored** and name what is needed. A readable test that exposes failed
coverage, an absent feature, or an impossible effect earns the corresponding
low grade.

| Asset role | Close evidence to exercise |
| --- | --- |
| Mesh, splat, or other 3D object | Resolve silhouettes, cavities, and small attachments from exposed sides. Move the key light. Check contact, reflected detail, and the same feature through focus and a nearby viewpoint. |
| Texture, decal, or relief map | Check whether pigment, height, and highlights agree at world scale. Inspect a raking view, a seam, and the allowed repeat density. Sweep light direction to check the sign and shape of relief. |
| Roughness, opacity, emission, or other material input | Place a clear highlight, dark reference, or backlight where it exposes the effect. Check intensity, structure, edges, and how the effect moves when the view or light moves. |
| Sky or lighting environment | Inspect available horizon, seams, and cloud detail. Compare rendered reflections and shadow direction, color, and softness on matte and glossy witnesses under permitted rotations. |
| Volume, foliage card, or layered subject | Check the silhouette and interior through foreground and background occlusion. Check layer order, apparent density, and backlit transmission in the closest permitted view. |

## Review candidates in batches

Use this rubric to review candidates in batches. A candidate is one asset
revision in its declared role. Fix the candidate list before review and use
the same fixtures for comparable candidates. For splats, send the ordered
paths and rubric to each independent diagnostic reviewer. Each reviewer
derives the brief, obtains the evidence, and grades the assigned candidates.
Withhold generation hypotheses, past scores, and other judgments.

1. **Nominate candidates for blind validation.** Choose finalists from
   earlier provisional reviews or development evidence and declare them in
   the batch plan. Run their blind trials first with two fresh subagents in
   independent contexts. Lock both sets of votes before starting labeled
   diagnostic review with those reviewers. A promising candidate discovered
   during grading can enter a later batch with fresh reviewers.
2. **Have one fresh independent subagent grade the full batch.** Use the
   paths-only workflow for splats. Keep the rendered evidence and return
   one numeric result per candidate.
3. **Use a second independent subagent for targeted confirmation.** Share
   this reviewer across the batch. Assign a full diagnostic review to
   finalists needing a score above 79 or a review of a score-changing cue.
   Give the second splat reviewer the same paths and rubric. Collect both
   initial findings independently. Limit the batch to two subagents total,
   including any blind trials.

## Verify the upper bands against the frozen collection

Use this test to qualify a score of 90 or above. Run the blind comparisons
before the reviewers see source labels or labeled comparisons.

1. **Match reference/render pairs.** Draw from the frozen collection by
   the declared matching rule. Use independent rendered setups at the
   closest intended scale and finish. Predeclare separate groups for
   materially different close uses, such as front lighting and
   transmission. Test each group at native pixels. Match background,
   framing, and presentation so the asset drives the choice. Use coded
   filenames, strip identifying metadata, and keep the key with the
   coordinator.
2. **Randomize and collect judgments.** Fix counts before seeing choices.
   Randomize sides and trial order and divide pairs evenly between the two
   reviewers in each group. Ask which image looks more like a photograph
   and what visual cue, if any, drove the choice. Require an A/B vote and
   lock choices before scoring them against the key. Count one primary vote
   per distinct reference and render setup for each candidate and condition.
   Assign trials so each reviewer sees each reference setup at most once
   in the batch, including controls. Keep trial counts and outcomes per
   candidate and condition.
3. **Check the comparison works.** Interleave at least ten control pairs per
   group across the two reviewers, using matched renders with known synthetic
   tells at the tested scale. Require each reviewer to identify the reference
   correctly on at least 80% of their controls for the group. If presentation
   cues reveal the answer, repair the affected group and run it with fresh
   reviewers in a later batch.
4. **Bound discrimination near chance.** For each predeclared group, compute
   the central 90% exact binomial interval for the fraction choosing the
   held-out reference. A choice counts as correct when it matches the
   reference side in the key. Use both bounds so a strong preference for
   either side can reveal a difference. To qualify for the 90s, the whole
   interval must fit inside `[0.35, 0.65]` in every group. Above 94, require
   `[0.40, 0.60]` in every group. For example, 20 reference choices out of 40
   gives approximately `[0.361, 0.639]`. Forty out of 80 gives
   `[0.403, 0.597]`. Six out of 12 yields `[0.245, 0.755]` and leaves
   a wide range of plausible discrimination rates. Compute per-reviewer
   intervals as well to catch systematic preferences masked by pooling.
   [Clopper and Pearson's exact interval](https://doi.org/10.1093/biomet/26.4.404)

```python
from scipy.stats import binomtest

interval = binomtest(reference_choices, trials).proportion_ci(0.90, method="exact")
```

These limits calibrate performance against the frozen collection under the
declared conditions and reviewers. If a group lacks enough independent
matches to qualify, record the coverage gap and apply the available evidence
ceiling. Use extra crops and repeat votes as diagnostic evidence. Retain
the trial groups and intervals with the score. Keep individual diagnostic
cues in the report even when the blind comparison qualifies.

## Calculate and interpret the score

Use the lowest applicable ceiling across the evidence and the witnessed
defects. Take the lowest ceiling from the applicable grades and any
independently corroborated worse cue as the defect ceiling.

| Strongest evidence available | Evidence ceiling |
| --- | ---: |
| One reviewer or a provisional review | 79 |
| Two independent diagnostic reviews of the full evidence, including reserved setups | 89 |
| Both diagnostic reviews and a passing blind interval within `[0.35, 0.65]` for every group | 94 |
| Both diagnostic reviews and a passing blind interval within `[0.40, 0.60]` for every group | 100 |

A valid blind group whose pooled or per-reviewer interval falls wholly below
0.35 or above 0.65 imposes an evidence ceiling of **74**, even when reviewers
cannot isolate the visual cue. Use the provisional ceiling of 79 when the
second diagnostic review or the reserved setups are incomplete and the
essential evidence is readable.

Use the first reviewer's grades for a provisional score. After two full
independent reviews, use the worst outcome both substantiate for each
criterion at the stated viewing scale. Use any worse cue both corroborate
to set the defect ceiling, even if the second review covered that cue only.
Revisit disputed findings using the cited native crops. Keep the score
provisional while a disagreement could materially change it, and retain
both judgments.

Use the [score formula and grade bounds](#score-the-grades).

An otherwise excellent brass part with clearly fused machining marks in its
required sharp crop earns a 3 for detail. Five grades of 5 and that grade of
3 yield a diagnostic total of 88. The native defect limits the asset score
to **74**, even if the whole frame looks photographic. When a ceiling ties
revisions, compare the underlying grades, the severity of the limiting cue,
and how many valid setups expose it.

| Score | Interpretation |
| ---: | --- |
| 95–100 | Hard to distinguish from matched references at the closest scale, with tight bounds on discrimination across the tested uses. |
| 90–94 | Hard to distinguish from matched references in the tested close comparisons, with wider bounds on discrimination. |
| 75–89 | Photographically plausible on close inspection, with residual mismatches or limited validation. |
| 50–74 | Holds up in some views, with an identifiable synthetic cue on close inspection or other visible compromises. |
| 0–49 | An unmistakable synthetic cue at ordinary viewing size, a defining close feature that's wrong or missing, or a more severe breakdown. |

## Record the review

For routine paths-only reviews, the renderer's manifest and images are
the evidence record. The numeric reply is the deliverable.

For full diagnostic panels and blind validation, keep an internal record
keyed by asset ID, revision, and role. Reuse the manifest for the ordered
inputs, camera poses, and crop coordinates.

- **Asset and brief.** Record the rubric version, batch ID, asset and
  generator revisions, role, physical or angular extent, closest framing
  and effective sampling, defining features, tested uses and reserved setups.
- **Evidence.** Link the renders, fixtures, and photographic references.
  Record the capture, renderer, and display recipe, focal settings, lighting,
  placement, and scene seeds as decimal strings. Cite the named image and a
  half-open native pixel box `[left, top, right, bottom]` for each significant
  finding. Include the sharp view that exposes each limiting defect.
- **Judgment.** Retain applicable grades or grade ranges, the diagnostic
  total or bounds, both ceilings and their evidence, and the score or
  unscored reason. For panel reviews, retain the corroborated grades. Record
  reviewer identities or model versions. For blind trials, retain the
  collection version, matching plan, and randomization seed.
  Keep assigned reference and render setup IDs, votes, intervals, and
  control results by candidate, condition, and reviewer in the evaluation
  record. State evidence limitations.
- **Findings.** Cite the decisive view or crop and a short description of
  the visible cue. The image and its native-pixel box identify the finding
  for a later review.

The reviewer's final reply consists of one bare integer per input, on
separate lines in input order. Use 0–100 for scores and `-1` for unscored
assets. The internal record carries the evidence and reasons.

Keep renders and review records under the repository's ignored `artifacts/`
directory. Compare revisions with the same brief and matched review set,
including low-scoring assets and unscored cases. Preserve earlier rubric
scores as historical records. Regrade under version 5 with the same review
plan and reference collection to compare with new scores.
