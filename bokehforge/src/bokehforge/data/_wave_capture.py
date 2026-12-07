"""Direct brightfield image formation for authored thin mounted specimens.

The specimen is an explicit thin volume in a uniform mounting medium. The
scalar thin-element approximation integrates its axial optical path before
propagating the illumination through the finite objective pupil.
"""

from math import ceil, pi, sqrt
from pathlib import Path
from random import Random
from time import perf_counter

import imagecodecs
import numpy as np
from scipy.fft import fft2, ifft2, next_fast_len
from scipy.signal import resample

from .download import save_json

WAVELENGTHS_M = (620e-9, 540e-9, 460e-9)
MOUNT_INDEX = 1.333
OBJECTIVE_NA = .25
CONDENSER_NA = .135
CONDENSER_RINGS = (1, 6, 12, 18)
OBJECT_FIELD_M = .000275
OBJECTIVE_DISTANCE_M = .0105


def specimen(seed, width, height):
    """Construct silica valve or exine section geometry in objective space."""
    rng = Random(f"BokehForge thin specimen {seed}")
    valve = rng.randrange(2) == 0
    pennate = valve and bool(rng.randrange(2))
    # Resolve the specimen and the coherent and intensity bandwidths at
    # a fixed object-space grid independent of detector megapixels.
    grid_width = next_fast_len(ceil(8 * OBJECTIVE_NA * OBJECT_FIELD_M / min(WAVELENGTHS_M)))
    grid_height = next_fast_len(max(1, round(grid_width * height / width)))
    pitch_x = OBJECT_FIELD_M / grid_width
    pitch_y = OBJECT_FIELD_M * height / (width * grid_height)
    x = (np.arange(grid_width, dtype=np.float32) + .5 - grid_width / 2) * pitch_x
    y = (np.arange(grid_height, dtype=np.float32) + .5 - grid_height / 2) * pitch_y
    shape = (len(y), len(x))
    thickness = np.zeros(shape, dtype=np.float32)
    centers = []
    x_step, y_step = OBJECT_FIELD_M / 3.35, .46 * pitch_y * len(y)
    size = min(32e-6, .36 * min(x_step, y_step))
    for j in range(2):
        for i in range(3):
            # Bounded offsets and support radii leave clear mount between
            # the independently oriented specimens.
            cx = (i - 1 + rng.uniform(-.13, .13)) * x_step
            cy = (j - .5 + rng.uniform(-.13, .13)) * y_step
            rx = size * rng.uniform(.69, .94)
            ry = rx * rng.uniform(.30, .45) if pennate else rx * rng.uniform(.72, .98)
            angle = rng.uniform(0, 2*pi)
            cosine, sine = np.cos(angle), np.sin(angle)
            px, py = x[None, :] - cx, y[:, None] - cy
            u, v = (px*cosine + py*sine)/rx, (-px*sine + py*cosine)/ry
            radius = np.sqrt(u*u + v*v)
            theta = np.arctan2(v,u)
            rim = 1 + .025 * np.cos(4*theta + rng.uniform(0,2*pi))
            r = radius/rim
            wall = rng.uniform(.38e-6,.66e-6) * (1 + .19*np.cos(pi*r) + .25*np.exp(-((r-.94)/.042)**2))
            if pennate:
                # Bilateral striae and an uninterrupted central raphe.
                rows = rng.randrange(10, 17)
                lines = np.remainder(u * rows + .32 * np.abs(v) + .5, 1) - .5
                transverse = np.remainder(v * 8 + .5, 1) - .5
                pores = (np.abs(v) > .13) & ((lines/.31)**2 + (transverse/.27)**2 < 1)
                aperture = (r < 1) & ((r > .91) | ~pores)
                thickness += np.where(aperture, wall * (1 + .11*np.cos(2*pi*rows*u)), 0)
            elif valve:
                # Rows of through-pores between solid radial silica ribs.
                rows = rng.randrange(31,46)
                spokes = np.abs(np.remainder(theta * rows / (2*pi) + .5,1) - .5)
                bands = np.abs(np.remainder(r * rng.randrange(9,14) + .5,1) - .5)
                pores = (spokes/.29)**2 + (bands/.26)**2 < 1
                aperture = (r < 1) & ((r < .19) | (r > .94) | ~pores)
                thickness += np.where(aperture, wall * (1 + .14*np.cos(rows*theta)), 0)
            else:
                # Pollen exine section with sculpted reticulation and apertures.
                relief = np.cos(u*34)*np.cos(v*32) + .31*np.cos((u+v)*48)
                aperture = (r < .95) & (r > .62) & (np.cos(3*theta) > .966)
                thickness += np.where((r < 1) & ~aperture, wall + .18e-6*relief, 0)
            centers.append({"location_m": [cx, cy], "diameters_m": [2*rx,2*ry], "angle_rad": angle})
    name = "pennate diatom valves" if pennate else "centric diatom valves" if valve else "pollen exine sections"
    return thickness, pitch_x, pitch_y, name, centers


def pupils(fx, fy, wavelength):
    """Integrate a uniform condenser disk using equal-area angular cells."""
    total = sum(CONDENSER_RINGS)
    included = 0
    for ring, count in enumerate(CONDENSER_RINGS):
        radius = CONDENSER_NA * sqrt((included + count/2) / total) if ring else 0
        phase = pi * (ring % 2) / count
        for j in range(count):
            angle = 2*pi*j/count + phase
            transverse = (wavelength*fx + radius*np.cos(angle))**2 + (wavelength*fy + radius*np.sin(angle))**2
            pupil = transverse <= OBJECTIVE_NA**2
            axial = (2*pi/wavelength) * (np.sqrt(np.maximum(0,MOUNT_INDEX**2-transverse)) - MOUNT_INDEX)
            yield pupil, axial.astype(np.float32), 1/total
        included += count


def intensity(spectrum, transfers, offset):
    power = np.zeros(spectrum.shape,dtype=np.float32)
    for pupil, axial, weight in transfers:
        field = ifft2(spectrum * pupil * np.exp(np.complex64(1j*offset) * axial))
        power += np.float32(weight)*(field.real**2 + field.imag**2)
    return power


def detector(array, fx, fy, pitch_x, pitch_y, height, width):
    """Integrate rectangular pixels and sample them at their centres."""
    pixel_m = OBJECT_FIELD_M / width
    x = np.sinc(pixel_m*fx)*np.exp(1j*pi*(pixel_m-pitch_x)*fx)
    y = np.sinc(pixel_m*fy)*np.exp(1j*pi*(pixel_m-pitch_y)*fy)
    integrated = ifft2(fft2(array)*x*y).real
    return resample(resample(integrated, height, axis=0), width, axis=1)


def _write_rgb(path, spectra, transfers, fx, fy, pitch_x, pitch_y, offset, height, width, dtype):
    if path.exists():
        return
    rgb = np.empty((height,width,3),dtype=dtype)
    for channel,(band,pupil) in enumerate(zip(spectra,transfers,strict=True)):
        pixel_power = intensity(band,pupil,offset)
        rgb[:,:,channel] = np.maximum(0, detector(pixel_power,fx,fy,pitch_x,pitch_y,height,width))
    pending = path.with_name(".wave.exr")
    pending.write_bytes(imagecodecs.exr_encode(rgb))
    pending.replace(path)


def render_wave(request, scene_id, spec, stage, out):
    started = perf_counter()
    width, height = request["width"], request["height"]
    body, pitch_x, pitch_y, name, centers = specimen(spec["seed"],width,height)
    valve = name.endswith("valves")
    # The exposure step follows the object-space diffraction scale. A caller
    # can request a deliberately sparse sampling of these same endpoints.
    step = MOUNT_INDEX*min(WAVELENGTHS_M)/(2*OBJECTIVE_NA**2)
    required = 9
    count = required if request["max_frames"] is None else min(required,request["max_frames"])
    offsets = np.linspace(-4*step,4*step,count)
    print(f"Rendering scene {scene_id} · {name} · {count} frames · scalar wave CPU", file=out, flush=True)
    # The volume is thinner than the central brightfield axial response.
    # Its sharp target is a direct nominal-focus image of the same mount.
    n = (1.458,1.460,1.464) if valve else (1.53,1.535,1.54)
    attenuation = (1500,1800,2100) if valve else (80_000,128_000,191_000)
    spectra = [fft2(np.exp(body*np.complex64(2j*pi*(index-MOUNT_INDEX)/wavelength-absorption/2)))
               for index,wavelength,absorption in zip(n,WAVELENGTHS_M,attenuation,strict=True)]
    fx = np.fft.fftfreq(body.shape[1], pitch_x).astype(np.float32)[None,:]
    fy = np.fft.fftfreq(body.shape[0], pitch_y).astype(np.float32)[:,None]
    transfers = [tuple(pupils(fx,fy,wavelength)) for wavelength in WAVELENGTHS_M]
    root = stage / "frames"
    directory = root / scene_id
    directory.mkdir(parents=True,exist_ok=True)
    base = {"scene_id": scene_id, "source_family": spec["source_family"]}
    reference, depth_file = directory/"reference.exr", directory/"depth.npy"
    _write_rgb(reference,spectra,transfers,fx,fy,pitch_x,pitch_y,0,height,width,np.float32)
    if not depth_file.exists():
        # First-hit geometry is sampled at detector centres, independent
        # of the wave-rendered intensity.
        row = ((np.arange(height)+.5)*body.shape[0]/height).astype(int)
        column = ((np.arange(width)+.5)*body.shape[1]/width).astype(int)
        axial = body[np.ix_(row,column)]
        temporary = directory/".depth.npy"
        np.save(temporary, np.where(axial > 0, OBJECTIVE_DISTANCE_M - axial/2, np.inf).astype(np.float32),
                allow_pickle=False)
        temporary.replace(depth_file)
    records = [{**base, "path": p.relative_to(root).as_posix(), "role": role}
               for p,role in ((reference,"reference"),(depth_file,"depth"))]
    for i, offset in enumerate(offsets):
        path = directory/f"frame_{i:05d}.exr"
        # Light travels towards the objective. Increasing camera-space focus
        # distance moves the conjugate plane upstream of the specimen.
        _write_rgb(path,spectra,transfers,fx,fy,pitch_x,pitch_y,-float(offset),height,width,np.float16)
        records.append({**base, "path": path.relative_to(root).as_posix(), "role": "frame",
                        "focus_distance_m": OBJECTIVE_DISTANCE_M, "focus_plane_m": OBJECTIVE_DISTANCE_M+float(offset),
                        "rail_offset_m": float(offset)})
    metadata = {**spec, "subject": name, "renderer": "scalar thin-element angular spectrum CPU",
                "capture_mode": "transmitted brightfield objective stage", "magnification": 10,
                "objective_na": OBJECTIVE_NA, "condenser_na": CONDENSER_NA, "sensor_width_mm": OBJECT_FIELD_M * 10000,
                "object_field_width_m": OBJECT_FIELD_M, "wavelengths_m": list(WAVELENGTHS_M),
                "condenser_samples": sum(CONDENSER_RINGS), "working_distance_m": OBJECTIVE_DISTANCE_M,
                "reference_model": "independent nominal-focus image of the thin mount",
                "depth_pass": "analytic axial first-hit Z of the specimen in metres",
                "reference_dof": True, "specimens": centers, "frame_count": count,
                "complete_sweep_frames": required, "sparse_sweep": count < required,
                "width_px": width, "height_px": height,
                "focus_planes_m": (OBJECTIVE_DISTANCE_M + offsets).tolist(),
                "focus_range_m": [OBJECTIVE_DISTANCE_M+float(offsets[0]), OBJECTIVE_DISTANCE_M+float(offsets[-1])],
                "render_seconds": round(perf_counter()-started,3)}
    save_json(stage / "rendered.json", {"files": records, "scenes": {scene_id: metadata}})
