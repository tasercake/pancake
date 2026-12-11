"""Stream standard channel-major spherical harmonic PLYs from both CUDA and Stackroom."""

import numpy as np


def write_gaussians(path, points, dc, directional, opacity_logits, log_scales, rotations, *, comment):
    """Write metric or model-space parameters without changing their frame or opacity."""
    count, terms, channels = directional.shape
    if channels != 3 or count != len(points):
        raise ValueError("Directional color must contain one RGB coefficient array per Gaussian")
    names = (
        "x", "y", "z", *(f"f_dc_{i}" for i in range(3)),
        *(f"f_rest_{i}" for i in range(3 * terms)), "opacity",
        *(f"scale_{i}" for i in range(3)), *(f"rot_{i}" for i in range(4)),
    )
    header = ["ply", "format binary_little_endian 1.0", f"comment {comment}", f"element vertex {count}",
              *(f"property float {name}" for name in names), "end_header", ""]
    with path.open("wb") as stream:
        stream.write("\n".join(header).encode("ascii"))
        for start in range(0, count, 65536):
            batch = slice(start, start + 65536)
            rest = directional[batch].transpose(0, 2, 1).reshape(-1, 3 * terms)
            block = np.column_stack((points[batch], dc[batch], rest, opacity_logits[batch],
                                     log_scales[batch], rotations[batch]))
            block.astype("<f4").tofile(stream)
