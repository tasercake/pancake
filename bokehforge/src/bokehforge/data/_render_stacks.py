"""Headless Blender/Cycles entry point for asset-based focus sweeps."""

import json
from math import ceil
from pathlib import Path
import sys
from time import perf_counter
from random import Random

import bpy
from mathutils import Vector
import numpy as np

# Blender runs this file as a script in its own Python environment.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from _photo_scene import Assets, compose


def configure_device(scene, choice):
    if choice == "cpu":
        scene.cycles.device = "CPU"
        return "CPU"
    prefs = bpy.context.preferences.addons["cycles"].preferences
    for backend in ("OPTIX", "CUDA", "METAL", "HIP", "ONEAPI"):
        try:
            devices = prefs.get_devices_for_type(backend)
            if not any(device.type == backend for device in devices):
                continue
            prefs.compute_device_type = backend
            for device in devices:
                device.use = device.type == backend
            scene.cycles.device = "GPU"
            return backend
        except (RuntimeError, TypeError, ValueError):
            continue
    if choice == "gpu":
        raise RuntimeError("Cycles could not find a supported GPU")
    scene.cycles.device = "CPU"
    return "CPU"


def focus_planes(near, far, width, focal, profile, aperture, min_frames, max_frames):
    # Thin-lens blur diameter in output pixels per reciprocal metre.
    scale = focal**2 * width / (1000 * profile.sensor_mm)
    depth_span = (far - near) / ((near + far) / 2)**2 if profile.rail else 1 / near - 1 / far
    # Keep focus coverage when a tighter aperture is available on the profile.
    # The largest remaining gap is returned as a diameter in delivery pixels.
    need = scale * depth_span / (5 * (max_frames - 1))
    aperture = next((stop for stop in profile.apertures if stop >= max(aperture, need)), profile.apertures[-1])
    intervals = max(min_frames - 1, min(max_frames - 1, ceil(scale * depth_span / (5 * aperture))))
    if profile.rail:
        distances = [near + (far - near) * i / intervals for i in range(intervals + 1)]
    else:
        distances = [1 / (1 / near + (1 / far - 1 / near) * i / intervals) for i in range(intervals + 1)]
    return distances, aperture, scale * depth_span / (2 * aperture * intervals)


def meter_exposure(scene, path, rng):
    """Meter a sharp proxy and apply the same exposure to the entire stack."""
    scene.render.resolution_percentage = max(12, min(100, round(25600 / scene.render.resolution_x)))
    scene.cycles.samples = 10
    scene.render.filepath = str(path)
    bpy.ops.render.render(write_still=True)
    proxy = bpy.data.images.load(str(path))
    width, height = proxy.size
    rgba = np.empty(width * height * 4, np.float32)
    proxy.pixels.foreach_get(rgba)
    bpy.data.images.remove(proxy)
    path.unlink()
    scene.render.resolution_percentage = 100
    center = rgba.reshape(height, width, 4)[height // 6:height * 5 // 6, width // 7:width * 6 // 7, :3]
    luminance = center @ np.array((0.2126, 0.7152, 0.0722), np.float32)
    middle, highlight = np.quantile(luminance, (0.50, 0.96))
    gain = float(np.clip(min(rng.uniform(0.14, 0.26) / max(0.01, middle), 1.3 / max(0.01, highlight)), 0.015, 8))
    scene.world.node_tree.nodes.get("Background").inputs["Strength"].default_value *= gain
    for obj in scene.objects:
        if obj.type == "LIGHT":
            obj.data.energy *= gain
    return gain


def render(scene, scene_id, spec, style, assets, request, device, output):
    started = perf_counter()
    rng = Random(f"BokehForge photographic scene {spec['seed']} {spec['scenario']}")
    width, height = request["width"], round(request["width"] * 2 / 3)
    camera, profile, aperture, near, far, capture = compose(scene, assets, style, rng, width, height)
    max_frames = request["max_frames"]
    min_frames = min(max_frames, rng.randint(5, 8) if profile.rail else rng.randint(3, 6))
    planes, aperture, midpoint_blur = focus_planes(
        near, far, width, capture["focal_length_mm"], profile, aperture, min_frames, max_frames,
    )
    camera_data = camera.data
    camera_data.dof.aperture_fstop = aperture
    reference_location = camera.location.copy()
    # The optical axis runs through the camera target, irrespective of field of view.
    direction = (Vector(capture["camera_target_m"]) - reference_location).normalized()
    working_distance = planes[len(planes) // 2]
    scene.render.use_persistent_data = True
    scene.cycles.seed = rng.randrange(1 << 20)
    directory = output / scene_id
    directory.mkdir(parents=True)

    print(f"Rendering scene {scene_id} · {capture['subject']} · {len(planes)} frames · {device}", flush=True)
    records = []
    base = {"scene_id": scene_id, "source_family": spec["source_family"]}
    render_started = perf_counter()
    camera_data.dof.use_dof = False
    exposure = meter_exposure(scene, directory / ".meter.exr", rng)
    scene.cycles.samples = request["samples"]
    camera_data.dof.use_dof = True
    for index, plane in enumerate(planes):
        offset = plane - working_distance if profile.rail else 0
        camera.location = reference_location + direction * offset
        camera_data.dof.focus_distance = working_distance if profile.rail else plane
        file = directory / f"frame_{index:05d}.exr"
        scene.render.filepath = str(file)
        bpy.ops.render.render(write_still=True)
        entry = {**base, "path": file.relative_to(output).as_posix(), "role": "frame",
                 "aperture_f_number": aperture, "focus_distance_m": float(camera_data.dof.focus_distance)}
        if profile.rail:
            entry["rail_offset_m"] = offset
        records.append(entry)

    camera.location = reference_location
    camera_data.dof.use_dof = False
    scene.cycles.samples = max(request["samples"], 56)
    reference = directory / "reference.exr"
    scene.render.filepath = str(reference)
    bpy.ops.render.render(write_still=True)
    records.append({**base, "path": reference.relative_to(output).as_posix(), "role": "reference"})
    done = perf_counter()
    capture.update(
        spec, capture_mode="axial rail" if profile.rail else "fixed camera", focus_range_m=[near, far],
        aperture_f_number=aperture, max_midpoint_blur_px=midpoint_blur, renderer=device,
        exposure_gain=exposure,
        setup_seconds=round(render_started - started, 3), render_seconds=round(done - render_started, 3),
    )
    print(f"Rendered {capture['subject']} in {done - started:.2f}s", flush=True)
    return records, capture


def main(request_path):
    request = json.loads(request_path.read_text())
    output = request_path.parent / "frames"
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    device = configure_device(scene, request["device"])
    scene.cycles.use_adaptive_sampling = True
    scene.cycles.adaptive_threshold = 0.018
    scene.cycles.use_denoising = True
    scene.cycles.denoiser = "OPTIX" if device == "OPTIX" else "OPENIMAGEDENOISE"
    scene.cycles.denoising_use_gpu = device != "CPU"
    scene.cycles.max_bounces = 8
    scene.cycles.diffuse_bounces = 3
    scene.cycles.glossy_bounces = 4
    scene.cycles.transmission_bounces = 5
    scene.cycles.transparent_max_bounces = 12
    scene.render.resolution_x = request["width"]
    scene.render.resolution_y = round(request["width"] * 2 / 3)
    scene.render.resolution_percentage = 100
    settings = scene.render.image_settings
    settings.file_format, settings.color_mode, settings.color_depth = "OPEN_EXR", "RGB", "16"
    settings.exr_codec = "ZIP"
    assets = Assets(request["assets"])
    files, scenes = [], {}
    for scene_id, spec in request["scenes"].items():
        records, scenes[scene_id] = render(
            scene, scene_id, spec, request["styles"][spec["scenario"]], assets, request, device, output,
        )
        files.extend(records)
        scene.render.use_persistent_data = False
        bpy.data.batch_remove(ids=tuple(scene.objects) + (scene.world,))
    (request_path.parent / "rendered.json").write_text(json.dumps({"files": files, "scenes": scenes}))


if __name__ == "__main__":
    main(Path(sys.argv[sys.argv.index("--") + 1]))
