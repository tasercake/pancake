# Stackroom macro splat experiments

The fixed prompts and seeds are in [macro-cases.json](macro-cases.json). Each measured batch uses one fresh generation per case. One independent reviewer sees only the grading rubric and the ordered PLY paths. The batch score is the minimum valid grade.

From the repository root, run the installed generator on the ten cases with a new output directory:

```sh
uv run --project bokehforge --frozen python research/experiments/splat-generation/macro_batch.py \
  --store /path/to/stackroom/splat-store artifacts/macro-batch
```

The pilot compared Stackroom's original six-view ZipSplat output, a surface carved from the generated silhouettes with visibility-weighted color, and a differentiable degree-two color fit on the learned geometry. On the beetle, the carved surface lost fine appendages and had large color patches. The degree-two fit reduced the six-view interior color objective from 0.00273 to 0.00254. Pilot outputs were excluded from the measured baseline.

| Fixed case | Degree-two baseline | Split and refine | Photo registration | Image-to-octree | Ray-traced surface | FLUX image-to-octree | Decoder frame | Caption-conditioned octree | Lower octree guidance |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Jewel beetle | 16 | 18 | 19 | 54 | 50 | 49 | 35 | 46 | 47 |
| Watch movement | 24 | 15 | 18 | 21 | 23 | 62 | 21 | 34 | 40 |
| Raspberry | 34 | 30 | 32 | 37 | 33 | 48 | 41 | 53 | 51 |
| Glass marble | 27 | 21 | 24 | 50 | 8 | 38 | 38 | 55 | 31 |
| Down feather | 36 | 38 | 39 | 44 | 19 | 19 | 14 | 39 | 15 |
| Morel mushroom | 22 | 31 | 11 | 29 | 16 | 42 | 54 | 48 | 40 |
| Steel nut | 27 | 18 | 12 | 18 | 29 | 68 | 62 | 37 | 58 |
| Snail shell | 35 | 35 | 44 | 45 | 21 | 63 | 57 | 68 | 59 |
| Frayed rope | 16 | 20 | 22 | 43 | 27 | 18 | 15 | 42 | 17 |
| Amethyst | 59 | 48 | 53 | 54 | 44 | 49 | 37 | 71 | 43 |
| **Minimum** | 16 | 15 | 11 | 18 | 8 | 18 | 14 | **34** | 15 |

The beetle lost leg structure and its cuticle smeared at macro scale. The rope's conditioning image already depicted a compact knot-like form. The beetle and rope define the baseline score under [the asset rubric](../../../bokehforge/docs/research/synth-asset-grading.md).

The split-and-refine trial subdivided broad Gaussians along their two largest axes, used Real-ESRGAN to resolve the generated views at 640 pixels, and optimized positions, scales, opacity and degree-two color against those views. The watch became the worst case. This trial was rejected.

The photo-registration trial changed the studio prompt to request an oblique lengthwise view. It registered the full generated studio image against the splats and used forward/backward flow agreement to weight extra high-resolution color and geometry updates. All ten assets used the registered image. The morel fell to 11 and the nut to 12. The trial was rejected.

The image-to-octree trial used TripoSplat to predict 262,144 Gaussians directly from a generated SANA image. It estimated surface normals from nearby opaque samples, projected a broad reflection lobe into SH2 and fitted diffuse color to the registered input photograph. The nut defined the new minimum of 18. The generator was installed in Stackroom.

The mesh trial inferred shape and material voxels with TRELLIS.2 at 512 resolution, sampled 393,216 surface Gaussians and projected ray-traced studio lighting into SH3. The steel nut improved to 29. The glass marble scored 8, bringing the minimum below the installed generator.

Replacing SANA Sprint with FLUX.2 klein kept the same octree decoder and photo fit. The nut improved from 18 to 68 and the watch from 21 to 62. The frayed rope scored 18 and the feather 19. The batch tied the installed minimum.

Applying the decoder’s prescribed coordinate rotation to the Gaussian positions, orientations and source camera improved the morel to 54. The feather scored 14 and the rope 15. The lower minimum rejected this change.

Adding a locally generated specimen description ahead of the SANA photograph raised the minimum to 34. The watch movement scored 34 and the steel nut scored 37. The generator uses the Qwen3 text encoder from the pinned FLUX.2 klein checkpoint for captioning, followed by the same image-to-octree reconstruction and directional appearance fit. Stackroom adopted this generator.

The first-click integration check started from an empty splat store with the pinned weights available in the local download cache. Stackroom installed the Python environment, reported CUDA compilation progress, and completed the queued thimble prompt. The standalone export contained 262,059 degree-two Gaussians. The BokehForge suite passed 369 tests with eight platform-specific skips.

Reducing image-to-octree guidance from 6 to 3 and using 24 sampling steps with the FLUX photograph gave the nut 58 and the watch 40. The feather scored 15 and the rope 17. The minimum of 15 rejected this trial.
