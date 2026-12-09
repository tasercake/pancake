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

## Paired preference

For the 24-seed suite, prepare a separate artifacts root with completed `before` and `after` renders. The paired deck includes before versus after and each version versus its matched portfolio photograph. Use `review-A.html` and `review-B.html` for reviewers, alternating forms across people. The decks reverse the order of every image pair. Give reviewers the contents of `blind/` and keep `pair-key.json` with the benchmark outputs.

```sh
uv run --frozen python ../research/experiments/synth-portfolio/paired.py \
  ../artifacts/portfolio-pairs prepare-suite
uv run --frozen python ../research/experiments/synth-portfolio/judge_pairs.py \
  ../artifacts/portfolio-pairs/blind /path/to/model/snapshot ../artifacts/portfolio-pairs/model-review.json
uv run --frozen python ../research/experiments/synth-portfolio/paired.py \
  ../artifacts/portfolio-pairs report ../artifacts/portfolio-pairs/model-review.json
```

The model review stores the two answer logit margins for each pair. The reported preference uses their difference after reversing image order, with a fixed tie margin. Reports count ties as half a preference and give equal weight to each comparison block so a repeated photograph carries the same weight as one used once. For other panels, use `prepare path/to/pairs.json` with an array of `pairs`, each specifying an `id`, two `images` relative to the JSON file, a comparison `set`, a `block`, and the zero-based `target` image. Include identical-photo pairs and known-weak render versus photo pairs to check the reviewer.

## Photographic reconstruction panel

[`capture-suite.json`](capture-suite.json) pins the creative source and framing aspect for each fixed benchmark seed. The images paired against the renders come from the original portfolio suite. The `automatic` panel measures the current generator's source and framing decisions with the same seeds and portfolio references. The `holdout` panel uses fresh seeds with the same automatic selection and previously unused portfolio photographs. Reproduce a historical score using its original generator commit because catalog changes can affect a seed's source selection. It also includes a separate fungi group with the original fungal references. The source photographs used for reconstruction are independent of the portfolio.

```sh
uv run --frozen python ../research/experiments/synth-portfolio/capture_suite.py \
  ../artifacts/capture-dataset fixed render --device gpu
uv run --frozen python ../research/experiments/synth-portfolio/capture_suite.py \
  ../artifacts/capture-dataset fixed prepare --deck ../artifacts/capture-review
```

Use separate dataset and deck directories for each panel. Pass `--previous` the earlier benchmark directory with completed renders under `after/` for a before-and-after comparison. Pass `--controls` an existing paired review root to reuse its verified calibration pairs. Run the same pinned reviewer on the new `blind/` directory and use `paired.py ... report` to score each panel.
