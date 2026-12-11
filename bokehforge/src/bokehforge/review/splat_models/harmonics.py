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


def unit(x):
    return x / np.linalg.norm(x, axis=-1, keepdims=True).clip(1e-9)


def estimate_radiance(points, dc, opacity, camera):
    """Fit a broad specular lobe around a locally estimated normal, preserving source-view RGB."""
    from scipy.spatial import cKDTree

    rgb = (dc * DC + 0.5).clip(0, 1)
    valid = opacity >= np.quantile(opacity, 0.25)
    if np.count_nonzero(valid) < 20:
        raise ValueError("Too few supported Gaussians to estimate a surface normal")
    tree = cKDTree(points[valid])
    opaque_points = points[valid]
    coeff = np.empty((len(points), 9, 3), "f")
    light = unit(np.array([-0.58, -0.44, 0.70]))
    for start in range(0, len(points), 8192):
        sl = slice(start, start + 8192)
        _, indices = tree.query(points[sl], k=20, workers=2)
        neighbors = opaque_points[indices]
        centered = neighbors - neighbors.mean(1, keepdims=True)
        eigval, eigvec = np.linalg.eigh(centered.transpose(0, 2, 1) @ centered)
        normals = eigvec[:, :, 0]
        surface = (1 - eigval[:, 0] / eigval[:, 1].clip(1e-12)).clip(0, 1)
        reflected = 2 * (normals @ light)[:, None] * normals - light
        lobe = basis(-reflected)[:, 1:9]
        # Unit-peak (1+cos(theta))^2/4 expanded in Legendre bands P1 and P2.
        lobe[:, :3] *= 2 * np.pi / 3
        lobe[:, 3:] *= 2 * np.pi / 15
        strength = (0.04 + 0.12 * surface)[:, None] * (0.9 + 0.1 * rgb[sl])
        angular = lobe[:, :, None] * strength[:, None]
        camera_color = (basis(unit(points[sl] - camera))[:, 1:9, None] * angular).sum(1)
        coeff[sl, 0] = dc[sl] - camera_color / DC
        coeff[sl, 1:] = angular
    return coeff
