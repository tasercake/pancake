# BokehForge Synth asset-grading rubric

Rubric version `synth-asset-realism-v6`.

Score whether an asset's visible contribution can pass for a photograph,
especially at the closest scale Synth will render. Grade the rendered
contribution, including any geometry, materials, or layers the generator places
as one unit. Use the [scene-grading rubric](synth-scene-grading.md) for the whole
scene. Use asset reviews during development to improve generation rules.

## Review splats from paths

Use one independent reviewer for the ordered local Gaussian PLY paths. The
reviewer receives the paths and this rubric.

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

2. **Inspect the rendered contribution.** Use the saved description, scale,
   and camera scope in the packet index. The default for a standalone splat is
   one baked-appearance object in all-in-focus stills at apparent macro scale.
   Use recorded physical scale where available. Judge coverage and silhouette
   across the overview and inspect defining features in the native crops.
   Compare with a labeled photograph at the required scale. Use the included
   photograph when it matches.
   [Exercise the declared use](#collect-the-diagnostic-evidence).
3. **Inspect additional evidence when it could change a grade.** If a required
   feature is unclear, open the decisive native frame in `views/`, render the
   needed setup, or get a more closely matched photograph. A readable failure
   in a valid setup earns the corresponding low grade. If essential evidence
   remains unavailable, the asset is unscored.
4. **Return only the scores.** Return one bare integer per input PLY path,
   one per line in input order. Use 0–100 for scores and `-1` for unscored
   assets.

## Grade the visible contribution

Grade each applicable criterion at its worst supported outcome in the required
setups. Assign each visible defect to its primary criterion. Deduct in a second
criterion only for a distinct visible consequence. Count visible defects
inherited from source data or introduced by rendering the asset. Use a matched
fixture or a known-good input to resolve uncertain attribution.

| Criterion | Weight | What to inspect |
| --- | ---: | --- |
| Form and scale (`form_scale`) | 15 | Silhouette, anatomy or assembly, thickness, spacing, physical proportions, and placement scale. |
| Resolved detail (`detail`) | 30 | At native pixels, compare identifiable structure, spatial variation, and edge quality. Check whether pores are discrete, hairs taper and attach, and tool marks follow the cut. Mottling, grain, and sharpening can hide missing structure. Smooth materials earn full credit when the observed surface is consistent with the photographs. |
| Material and light response (`response`) | 25 | Color, local roughness, moving highlights, shadowing, scattering, transparency, or emission as the role requires. Check whether the change under different lighting agrees with the surface or medium. |
| View and focus coherence (`consistency`) | 15 | Features stay attached, openings reveal coherent interiors, and boundaries behave across viewpoint and focus. Inspect popping, double silhouettes, halos, and changing layer order. |
| Contact and integration (`integration`) | 10 | Scale cues, contact, occlusion, cast shadows, and received or reflected light agree with the representative scene. |
| Variation and reuse (`reuse`) | 5 | Documented variation, repetition, and layering stay plausible under the actual placement rules, including in the closest revealing view. |

Use the declared role to determine applicability. Omit a criterion only when
it falls outside the role. Essential evidence must be readable for every
applicable criterion.

Use these point anchors and assign intermediate integer points when the visible
severity falls between them.

| Points | Worst visible outcome for the criterion |
| ---: | --- |
| 100 | The relevant features or effects fall within the variation of comparable photographs throughout the tested uses. |
| 88 | Direct comparison reveals a small discrepancy that remains plausible in a photograph of this subject. |
| 65 | A definite synthetic cue is visible at native scale in a valid use, such as fused serrations, a doubled hair, or texture that smears through a sharp focus plane. |
| 35 | A synthetic cue is unmistakable at fit-to-view, or the closest sharp view shows a defining feature missing or materially wrong, such as an opaque insect wing in a backlit role. |
| 10 | A dominant defect makes a major part of the asset implausible in a valid use, such as a visibly hollow head with a front-only shell. |
| 0 | The asset fails to deliver the criterion's essential visible contribution in a valid use, such as coverage collapsing over the intended subject. |

## Score the grades

Calculate the weighted mean over applicable criteria and give the weakest
criterion the greatest influence. Round once, with halves rounded up.

```text
weighted_mean = sum(weight * points) / sum(applicable_weights)
weakest = min(applicable_points)
score = floor(0.75 * weakest + 0.25 * weighted_mean + 0.5)
```

A brass part with fused machining marks in its required sharp crop earns 65
for detail. With 100 for the other five criteria, the weighted mean is 89.5 and
the score is **71**. An opaque wing that earns 35 for material response in a
required backlit view scores **47** with the other criteria at 100.

| Score | Interpretation |
| ---: | --- |
| 95–100 | Closely matches comparable photographs across the tested uses. |
| 75–94 | Photographically plausible at the intended scale, with discrepancies on close comparison. |
| 50–74 | Holds up in some views, with visible synthetic cues or other compromises. |
| 0–49 | An unmistakable cue at ordinary viewing size, a defining feature that's wrong or missing, or a more severe breakdown. |

## Collect the diagnostic evidence

Use the asset's declared role and supported framing, orientations, lighting,
contact, and reuse. Identify the closest view, the physical or angular scale,
and the features that must be sharp. A supported object may keep its contact
face hidden. An orbitable object must hold up wherever its underside or back
can enter a valid shot.

1. **Exercise the delivered representation.** For assets intended for Synth,
   use the Synth import path with the intended scale, placement, and optics.
   Include materials and backing geometry when they belong to the delivered
   asset and can be found from the PLY path. The
   [Synth PLY importer](../../src/bokehforge/data/_captured_assets.py) handles
   standalone splats. The
   [focus-sweep probe](../../../research/experiments/splat-generation/surface/synth_probe.py)
   can check compatible material bundles.
2. **Match scale and detail.** Compare the whole frame at a common size and
   inspect the closest crops at one display pixel per rendered pixel. Match
   the photograph to the subject or material, framing, focus, lighting, and
   effective resolution as closely as the role requires. Use an independent
   photograph that resolves the defining feature. Images used to create the
   candidate are source evidence.
3. **Exercise revealing conditions.** Use normal placements and the hardest
   conditions the declared use allows. Include a representative scene with
   scale and support cues where integration applies. For a focus-sweep role,
   start with near, on-feature, and far frames at the intended scale. Add a
   refocused or depth-of-field-disabled frame when blur hides a relevant
   feature. When reuse applies, test the allowed repetition and overlap.
   Use a neutral or known-good input if the asset's contribution to an effect
   such as relief or illumination is unclear.

| Asset role | Close evidence to exercise |
| --- | --- |
| Mesh, splat, or other 3D object | Resolve silhouettes, cavities, and small attachments from exposed sides. Check contact and reflected detail. Exercise focus, nearby viewpoints, and changes in lighting where the role calls for them. |
| Texture, decal, or relief map | Check whether pigment, height, and highlights agree at world scale. Inspect a raking view, a seam, and the allowed repeat density. Sweep light direction to check the sign and shape of relief. |
| Roughness, opacity, emission, or other material input | Place a clear highlight, dark reference, or backlight where it exposes the effect. Check intensity, structure, edges, and how the effect moves when the view or light moves. |
| Sky or lighting environment | Inspect available horizon, seams, and cloud detail. Compare rendered reflections and shadow direction, color, and softness on matte and glossy witnesses under permitted rotations. |
| Volume, foliage card, or layered subject | Check the silhouette and interior through foreground and background occlusion. Check layer order, apparent density, and backlit transmission in the closest permitted view. |
