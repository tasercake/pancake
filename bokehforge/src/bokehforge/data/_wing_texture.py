"""Derive metric surface maps from the published butterfly cuticle volumes."""

from io import BytesIO
from zipfile import ZipFile

import imagecodecs
import numpy as np
from scipy.ndimage import gaussian_filter


VOXEL_M = 66.5e-9
DENSITY_THRESHOLD = .0014  # The cuticle peak threshold in the source notebook.
RELIEF_M = 4e-6
VOLUMES = {"pigmented_cuticle": ("JF", 6_000_128), "structural_cuticle": ("JM", 9_440_128)}


def _read(archive, name, size=None):
    info = archive.getinfo(f"data/{name}")
    if size is not None and info.file_size != size:
        raise ValueError(f"Wing microscopy member has changed: {name}")
    return BytesIO(archive.read(info))


def _surface(volume):
    # The reconstructed Z extent is relative to the basal lamina, which
    # removes the tilt of the specimen on the microscopy stage. The opaque
    # ridge relief and the clear windows between ribs get separate channels.
    density = gaussian_filter(volume, .8)
    solid = density > DENSITY_THRESHOLD
    low = solid.argmax(axis=2)
    high = volume.shape[2] - 1 - solid[:, :, ::-1].argmax(axis=2)
    thickness = np.where(solid.any(axis=2), high - low, 0) * VOXEL_M
    height = gaussian_filter(thickness, .7) / RELIEF_M
    windows = np.clip((.9e-6 - thickness) / .62e-6, 0, 1)
    # Orient the measured longitudinal ridges with the scale's long axis.
    height, windows = height.T, windows.T
    texture = np.stack((height, windows, np.zeros_like(height)), axis=-1)
    return np.pad(texture, ((0, height.shape[0]), (0, height.shape[1]), (0, 0)), mode="symmetric")


def _structural_color(archive):
    # Average the six lower-lamina readings over broad visible channels.
    # Specular angular response is still evaluated by Cycles at render time.
    bands = ((600, 700), (500, 590), (420, 490))
    readings = []
    for scale in (1, 2):
        for observation in (1, 2, 3):
            name = f"junonia_blue_mirrorSUTD_20x_LL_scale{scale:02d}_{observation:02d}.txt"
            spectrum = np.loadtxt(_read(archive, name))
            readings.append([np.interp(np.arange(lo, hi), spectrum[:, 0], spectrum[:, 1]).mean()
                             for lo, hi in bands])
    rgb = np.mean(readings, axis=0)
    return (rgb / rgb.max()).tolist()


def prepare_cuticle(source, destination):
    """Convert two pinned tomography crops to linear, repeatable texture maps."""
    result = {"cuticle_relief_m": RELIEF_M}
    with ZipFile(source) as archive:
        for role, (name, size) in VOLUMES.items():
            volume = np.load(_read(archive, name + "_crop_volume.npy", size), allow_pickle=False)
            surface = _surface(volume)
            path = destination / f"{role}.png"
            path.write_bytes(imagecodecs.png_encode(np.rint(np.clip(surface, 0, 1) * 65535).astype(np.uint16)))
            result[role] = str(path)
            result["cuticle_tile_m"] = [surface.shape[1] * VOXEL_M, surface.shape[0] * VOXEL_M]
        result["cuticle_structural_rgb"] = _structural_color(archive)
    return result
