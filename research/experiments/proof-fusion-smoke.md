# Regional proof fusion smoke check

Run [proof-fusion-smoke.py](proof-fusion-smoke.py) with the Pancake and Lapstack
executables. It generates a three-shot, 384 × 256 focus bracket for each of
four fixed seeds. The foreground has thin strands and a glossy face against a
smooth and faintly textured background. Each frame focuses a different
distance. The script composites the sharp planes to form a consistent
reference and measures mean absolute RGB error in 8-bit sRGB-equivalent
codes inside the four predefined feature masks.

Use Parfait with its default focus window. Run Lapstack's default pyramid
and weighted average with alignment and brightness equalization disabled.
All three receive the same 16-bit TIFFs. The Lapstack build used in this
check is `33aa58b9f3d8d4280873cfc8d44288c106d926c3`.

```sh
python research/experiments/proof-fusion-smoke.py \
  --pancake pancake/target/debug/pancake-cli --lapstack /path/to/lapstack \
  --output artifacts/proof-fusion-smoke
```

| Region | Parfait | Lapstack pyramid | Lapstack weighted average |
| --- | --- | --- | --- |
| Hard edge | 0.996–1.263 | 1.405–1.559 | 1.112–1.325 |
| Thin strands | 0.001 | 0.006–0.042 | 0.042–0.044 |
| Specular highlights | 0.001 | 0.427–0.466 | 0.402–0.421 |
| Smooth background | 0.001 | 0.015–0.094 | 0.001–0.011 |

The ranges span all four seeds. Keep Parfait as the regional proof method.
Evaluate complementary fusion on matched real brackets before adding a
method. These four seeded variations share one scene recipe, with fixed
geometry, synthetic defocus, and stable exposure. A real bracket comparison
should include occlusions, mixed materials, varying light, and difficult
registration, measured against the full delivery and retouch workflow.
