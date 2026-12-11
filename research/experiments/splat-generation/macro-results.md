# Stackroom macro splat experiments

**Best measured minimum is 34/100.** The caption-conditioned octree generator is installed in Stackroom. The watch movement scored 34 and the steel nut scored 37.

The fixed prompts and seeds are in [macro-cases.json](macro-cases.json). Each measured batch uses one fresh generation per case. One independent reviewer sees only the grading rubric and the ordered PLY paths. The batch score is the minimum valid grade.

From the repository root, run the installed generator on the ten cases with a new output directory:

```sh
uv run --project bokehforge --frozen python research/experiments/splat-generation/macro_batch.py \
  --store /path/to/stackroom/splat-store artifacts/macro-batch
```

The pilot compared Stackroom's original six-view ZipSplat output, a surface carved from the generated silhouettes with visibility-weighted color, and a differentiable degree-two color fit on the learned geometry. On the beetle, the carved surface lost fine appendages and had large color patches. The degree-two fit reduced the six-view interior color objective from 0.00273 to 0.00254. Pilot outputs were excluded from the measured baseline.

| Generator | Minimum | Beetle | Watch | Raspberry | Marble | Feather | Morel | Nut | Shell | Rope | Amethyst |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Degree-two baseline | 16 | 16 | 24 | 34 | 27 | 36 | 22 | 27 | 35 | 16 | 59 |
| Split and refine | 15 | 18 | 15 | 30 | 21 | 38 | 31 | 18 | 35 | 20 | 48 |
| Photo registration | 11 | 19 | 18 | 32 | 24 | 39 | 11 | 12 | 44 | 22 | 53 |
| Image-to-octree | 18 | 54 | 21 | 37 | 50 | 44 | 29 | 18 | 45 | 43 | 54 |
| Ray-traced surface | 8 | 50 | 23 | 33 | 8 | 19 | 16 | 29 | 21 | 27 | 44 |
| FLUX image-to-octree | 18 | 49 | 62 | 48 | 38 | 19 | 42 | 68 | 63 | 18 | 49 |
| Decoder frame | 14 | 35 | 21 | 41 | 38 | 14 | 54 | 62 | 57 | 15 | 37 |
| Caption-conditioned octree | **34** | 46 | 34 | 53 | 55 | 39 | 48 | 37 | 68 | 42 | 71 |
| Lower octree guidance | 15 | 47 | 40 | 51 | 31 | 15 | 40 | 58 | 59 | 17 | 43 |
| High-resolution ray-traced surface | 6 | 40 | 35 | 32 | 6 | 12 | 58 | 17 | 35 | 22 | 29 |
| Two photographic studies and fine surface splats | 13 | 53 | 25 | 37 | 36 | 23 | 34 | 40 | 36 | 13 | 32 |
| Contrastive Z-Image conditioning | 20 | 67 | 44 | 38 | 25 | 33 | 74 | 65 | 36 | 20 | 41 |
| Intact octree and six-view material fit | 14 | 56 | 49 | 36 | 23 | 19 | 34 | 46 | 46 | 14 | 41 |
| Four-draw octree integration | 26 | 40 | 26 | 35 | 43 | 31 | 46 | 31 | 55 | 37 | 60 |
| Fractional coverage and traced surface curves | 28 | 49 | 28 | 42 | 51 | 42 | 46 | 39 | 56 | 51 | 63 |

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

The 1024-resolution TRELLIS.2 cascade used a FLUX.2 conditioning photograph, ray-traced material response in degree-three harmonics and registered photographic color. The morel scored 58. The glass marble lost its internal ribbon and scored 6. This trial was rejected.

The generator combined two internally generated photographic studies, registered their edited result to an octree and lifted silhouette ridges and visible photographic detail into new Gaussians. The beetle scored 53 and the nut 40. The rope scored 13 and the watch 25. The watch export retained 309,424 of 441,843 Gaussians, and its rendered body had gaps around the gears. This trial was rejected.

A local language model described the requested specimen and a visually confusable alternative. Z-Image generated a studio photograph from those positive and negative descriptions before the octree and degree-two appearance fit. The morel scored 74 and the hex nut 65. The rope scored 20, setting the minimum below the installed generator. The glass marble also fell to 25.

Six internally generated views of base color, metalness and roughness drove a degree-three appearance fit. Preserving disconnected geometry kept 457,198 of the watch’s 457,619 Gaussians and restored its rim. The watch scored 49. The feather scored 19 and the rope scored 14, rejecting the trial.

Four samples from the same learned shape latent produced about 1.05 million Gaussians per subject. Narrower footprints preserved their integrated optical thickness. The watch scored 26, the feather and nut scored 31 each, and every case scored below the installed generator. The trial was rejected.

The generator estimated the background of the synthetic studio photograph, fitted foreground color and opacity at partially covered pixels, and lifted continuous image ridges into tapered 3D curves. The rope rose from 42 to 51 and the feather from 39 to 42. The watch movement fell from 34 to 28, setting the minimum and rejecting the trial.
