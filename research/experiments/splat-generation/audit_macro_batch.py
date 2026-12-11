"""Verify the standalone Gaussian PLYs and generation receipts of a fixed macro batch."""

import argparse
import json
from pathlib import Path

import numpy as np

from bokehforge.review.splat_models.calibration import raw_rows
from bokehforge.review.splat_models.runtime import sha256


def audit_asset(ply, case):
    receipt = json.loads(ply.with_name("generation.json").read_text())
    rows, degree = raw_rows(ply)
    if not 0 < len(rows) <= 5_000_000 or degree < 2:
        raise ValueError(f"{ply} has {len(rows)} Gaussians at SH degree {degree}")
    digest = sha256(ply)
    expected = {"prompt": case["prompt"], "seed": case["seed"], "gaussians": len(rows),
                "sh_degree": degree, "ply_sha256": digest}
    for name, value in expected.items():
        if receipt.get(name) != value:
            raise ValueError(f"{ply} differs from the generation receipt in {name}")
    band_size = (degree + 1) ** 2 - 1
    required = {"x", "y", "z", "opacity", *(f"scale_{i}" for i in range(3)), *(f"rot_{i}" for i in range(4)),
                *(f"f_dc_{i}" for i in range(3)), *(f"f_rest_{i}" for i in range(3 * band_size))}
    if missing := required.difference(rows.dtype.names):
        raise ValueError(f"{ply} lacks Gaussian properties {sorted(missing)}")
    second_band = [f"f_rest_{channel * band_size + term}" for channel in range(3) for term in range(3, 8)]
    directional = False
    for start in range(0, len(rows), 65536):
        block = rows[start : start + 65536]
        if any(not np.isfinite(block[name]).all() for name in required):
            raise ValueError(f"{ply} contains a nonfinite Gaussian parameter")
        has_rotation = np.logical_or.reduce([block[f"rot_{i}"] != 0 for i in range(4)])
        if not has_rotation.all():
            raise ValueError(f"{ply} contains a zero quaternion")
        directional |= any(np.any(block[name]) for name in second_band)
    if not directional:
        raise ValueError(f"{ply} has no degree-two color contribution")
    return {"ply": str(ply), "gaussians": len(rows), "degree": degree, "sha256": digest}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="Numbered output of macro_batch.py")
    options = parser.parse_args()
    cases = json.loads(Path(__file__).with_name("macro-cases.json").read_text())
    assets = [audit_asset(options.directory / f"{i:02}" / "source.ply", case)
              for i, case in enumerate(cases, 1)]
    print(json.dumps(assets, indent=2))


if __name__ == "__main__":
    main()
