# Stackroom macro splat experiments

The fixed prompts and seeds are in [macro-cases.json](macro-cases.json). Each measured batch uses one fresh generation per case. One independent reviewer sees only the grading rubric and the ordered PLY paths. The batch score is the minimum valid grade.

From the repository root, run the installed generator on the ten cases with a new output directory:

```sh
uv run --project bokehforge --frozen python research/experiments/splat-generation/macro_batch.py \
  --store /path/to/stackroom/splat-store artifacts/macro-batch
```

The pilot compared Stackroom's original six-view ZipSplat output, a surface carved from the generated silhouettes with visibility-weighted color, and a differentiable degree-two color fit on the learned geometry. On the beetle, the carved surface lost fine appendages and had large color patches. The degree-two fit reduced the six-view interior color objective from 0.00273 to 0.00254. Pilot outputs were excluded from the measured baseline.

| Fixed case | Degree-two baseline | Split and refine | Photo registration | Image-to-octree |
| --- | ---: | ---: | ---: | ---: |
| Jewel beetle | 16 | 18 | 19 | 54 |
| Watch movement | 24 | 15 | 18 | 21 |
| Raspberry | 34 | 30 | 32 | 37 |
| Glass marble | 27 | 21 | 24 | 50 |
| Down feather | 36 | 38 | 39 | 44 |
| Morel mushroom | 22 | 31 | 11 | 29 |
| Steel nut | 27 | 18 | 12 | 18 |
| Snail shell | 35 | 35 | 44 | 45 |
| Frayed rope | 16 | 20 | 22 | 43 |
| Amethyst | 59 | 48 | 53 | 54 |
| **Minimum** | **16** | 15 | 11 | 18 |

The beetle lost leg structure and its cuticle smeared at macro scale. The rope's conditioning image already depicted a compact knot-like form. The beetle and rope define the baseline score under [the asset rubric](../../../bokehforge/docs/research/synth-asset-grading.md).

The split-and-refine trial subdivided broad Gaussians along their two largest axes, used Real-ESRGAN to resolve the generated views at 640 pixels, and optimized positions, scales, opacity and degree-two color against those views. The watch became the worst case. This trial was rejected.

The photo-registration trial changed the studio prompt to request an oblique lengthwise view. It registered the full generated studio image against the splats and used forward/backward flow agreement to weight extra high-resolution color and geometry updates. All ten assets used the registered image. The morel fell to 11 and the nut to 12. The trial was rejected.

The image-to-octree trial used TripoSplat to predict 262,144 Gaussians directly from a generated SANA image. It estimated surface normals from nearby opaque samples, projected a broad reflection lobe into SH2 and fitted diffuse color to the registered input photograph. The nut defined the new minimum of 18. The generator was installed in Stackroom.
