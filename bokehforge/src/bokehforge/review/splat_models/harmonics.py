"""Reference 3DGS real spherical harmonics through degree three."""

import numpy as np


DC = .28209479177387814


def sampling_directions(count):
    n = np.arange(count) + .5
    z = 1 - 2 * n / count
    r = np.sqrt(1 - z * z)
    theta = np.pi * (3 - np.sqrt(5)) * n
    return np.column_stack((r * np.cos(theta), r * np.sin(theta), z))


def basis(directions):
    # The order and signs used by reference 3D Gaussian Splatting PLYs.
    x, y, z = directions.T
    xx, yy, zz = x * x, y * y, z * z
    c1 = .4886025119029199
    return np.column_stack((np.full_like(x, DC), -c1*y, c1*z, -c1*x,
                            1.0925484305920792*x*y, -1.0925484305920792*y*z,
                            .31539156525252005*(2*zz-xx-yy), -1.0925484305920792*x*z,
                            .5462742152960396*(xx-yy), -.5900435899266435*y*(3*xx-yy),
                            2.890611442640554*x*y*z, -.4570457994644658*y*(4*zz-xx-yy),
                            .3731763325901154*z*(2*zz-3*xx-3*yy), -.4570457994644658*x*(4*zz-xx-yy),
                            1.445305721320277*z*(xx-yy), -.5900435899266435*x*(xx-3*yy)))


def directional_rotation(rotation, degree):
    """Map SH coefficients to the frame in which directions are rotated by rotation."""
    directions = sampling_directions(64)
    terms = slice(1, (degree + 1)**2)
    canonical = basis(directions)[:, terms]
    original = basis(directions @ rotation)[:, terms]
    return np.linalg.lstsq(canonical, original, rcond=None)[0]
