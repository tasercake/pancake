# Synth portfolio comparison

The fixed suite compares 24 seeded nature scenes with the macro photography in the [Bugs & Beans portfolio](https://photos.penukonda.me/). It covers six seeds each for mounted arthropods, extreme macro, field plants, and fungi. The pairs show similar features and species groups. The fungal pairs share two photographs, and the suite uses 20 distinct photos in total. Keep the seeds, controls, capture settings, and rubric fixed across revisions.

## Render and prepare the review

Initialize both BokehForge workspaces with `uv sync --frozen`. Use a checkout of the baseline revision in `suite.json` and the checkout you want to measure. Run from the latter's `bokehforge/` directory. Use the same Blender build and compute device for both runs.

```sh
uv run --frozen python ../research/experiments/synth-portfolio/benchmark.py \
  --root ../artifacts/portfolio-benchmark render before --project /path/to/baseline/bokehforge
uv run --frozen python ../research/experiments/synth-portfolio/benchmark.py \
  --root ../artifacts/portfolio-benchmark render after
uv run --frozen python ../research/experiments/synth-portfolio/benchmark.py \
  --root ../artifacts/portfolio-benchmark prepare
```

The benchmark uses the normal Synth generator with three focal exposures, the direct all-in-focus reference, and the depth pass. It checks the render settings and reference hashes recorded in the receipts. It measures the reference's appearance at 1200 pixels wide. Focal exposures can be inspected separately for blur and focus traversal. Synthetic EXRs use the same SDR sRGB conversion as Stackroom. Downloaded SDR portfolio JPEGs retain their original bytes and receive an sRGB conversion for review. The render and review artifacts stay under the ignored `artifacts/` directory.

## Independent review

The `blind/` directory contains shuffled RGB images with neutral identifiers. Keep `image-key.json` out of the reviewer packet. Review each image independently at normal viewing size and again at pixel scale with the [rubric](rubric.txt), then fill `blind/rating-template.json`. Use separate copies for separate reviewers. The rubric rates visible anatomy, surfaces, framing, and lighting, and records whether the primary feature can be read. The panel is intentionally small and can be repeated to detect regressions during development.

The automated reviewer applies that rubric to the same images using a fixed [Qwen3-VL-4B-Instruct checkpoint](https://huggingface.co/Qwen/Qwen3-VL-4B-Instruct/tree/ebb281ec70b05090aa6165b016eac8ec08e71b17). Download the weights once and run scoring locally. Model ratings are independent of the generator and can differ from a human panel's ratings.

```sh
uv run --frozen python -c 'from huggingface_hub import snapshot_download; snapshot_download("Qwen/Qwen3-VL-4B-Instruct", revision="ebb281ec70b05090aa6165b016eac8ec08e71b17")'
uv run --frozen python ../research/experiments/synth-portfolio/judge.py \
  ../artifacts/portfolio-benchmark/blind/images ../artifacts/portfolio-benchmark/model-scores.json
uv run --frozen python ../research/experiments/synth-portfolio/report.py \
  ../artifacts/portfolio-benchmark ../artifacts/portfolio-benchmark/model-scores.json
```

Pass `--device cpu` to the reviewer for a CPU run, or pass a completed human review to the report. The report verifies that the full deck was scored and checks image and renderer identities. It writes the per-seed scores, family means, and comparison sheets. The `within_score_margin` field checks whether every criterion mean falls within 0.5 points of the portfolio mean and every primary feature was readable. Use model scores to triage cases for native-resolution human review. The model has assigned the maximum score to clearly synthetic wing renders and their portfolio counterparts. Production generates and publishes a scene for every seed independently of the review.
