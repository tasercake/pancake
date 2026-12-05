# Rawler 0.8.0

This directory contains the production library and camera data from the
crates.io release of Rawler 0.8.0. The upstream package includes separate
command-line tools, benchmarks, and test data.

The original crate archive has SHA-256
`51cb9d46a5b34946878eb236d1180adec0806eee260738ce299517b083a232e8`.

The CR3 decoder and Bayer and X-Trans demosaicers select `web_time::Instant`
on Wasm so their timing diagnostics use the browser clock. Native builds use
`std::time::Instant`. The decoding and development algorithms use the pinned
upstream implementation. Pancake made these changes on 2026-12-05.

Pancake elected GPLv3 for this copy on 2026-12-06 under section 3 of the
upstream LGPL-2.1. See the [Rawler notice](LICENSE) and the
[full GPLv3 text](../../../LICENSE).
