"""Headless Blender/Cycles entry point for asset-based focus sweeps."""

import json
from pathlib import Path
import sys
from time import perf_counter
from random import Random

import bpy
import numpy as np

# Blender runs this file as a script in its own Python environment.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from _focus_sweep import MAX_SWEEP_FRAMES, MIN_SWEEP_FRAMES, fit_focus_sweep
from _photo_scene import Assets, compose


PREFERRED_MAX_FSTOP = 32
MIN_SENSOR_WIDTH_MM = 3.6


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


def pixels(path):
    image = bpy.data.images.load(str(path))
    try:
        width, height = image.size
        rgba = np.empty(width * height * 4, np.float32)
        image.pixels.foreach_get(rgba)
        return rgba.reshape(height, width, 4)
    finally:
        bpy.data.images.remove(image)


def meter_exposure(scene, path, rng):
    """Meter exposure and get a coarse depth range before the native capture."""
    scene.render.resolution_percentage = max(1, min(100, round(25600 / scene.render.resolution_x)))
    scene.cycles.samples = 10
    depth = render_depth(scene, path)
    rgb = pixels(path)[:, :, :3]
    height, width, _ = rgb.shape
    path.unlink()
    scene.render.resolution_percentage = 100
    center = rgb[height // 6:height * 5 // 6, width // 7:width * 6 // 7]
    luminance = center @ np.array((0.2126, 0.7152, 0.0722), np.float32)
    middle = np.median(luminance)
    highlight = np.quantile(center.max(axis=2), .97)
    metered = min(rng.uniform(.16, .24) / max(.01, middle), 1.08 / max(.01, highlight))
    edge_highlights = np.quantile(rgb.max(axis=2), .97)
    # Limit large peripheral reflections while keeping the subject readable.
    gain = float(np.clip(min(metered, max(.72 * metered, 1.08 / max(.01, edge_highlights))), .015, 8))
    scene.world.node_tree.nodes.get("Background").inputs["Strength"].default_value *= gain
    for obj in scene.objects:
        if obj.type == "LIGHT":
            obj.data.energy *= gain
    return gain, depth


def render_depth(scene, path):
    """Render the beauty image and return its first-hit camera-space depth."""
    view_layer = bpy.context.view_layer
    view_layer.use_pass_z = True
    view_layer.pass_alpha_threshold = 0.01
    folder = path.parent / ".passes"
    folder.mkdir()
    modern = bpy.app.version >= (5, 0, 0)
    if modern:
        tree = bpy.data.node_groups.new("Reference passes", "CompositorNodeTree")
        scene.compositing_node_group = tree
        tree.interface.new_socket(name="Image", in_out="OUTPUT", socket_type="NodeSocketColor")
        composite = tree.nodes.new("NodeGroupOutput")
    else:
        scene.use_nodes = True
        tree = scene.node_tree
        tree.nodes.clear()
        composite = tree.nodes.new("CompositorNodeComposite")
    layers = tree.nodes.new("CompositorNodeRLayers")
    tree.links.new(layers.outputs["Image"], composite.inputs["Image"])
    depth_out = tree.nodes.new("CompositorNodeOutputFile")
    if modern:
        depth_out.directory = str(folder)
        depth_out.file_name = "camera-"
        depth_out.format.media_type = "IMAGE"
        depth_out.file_output_items.clear()
        depth_out.file_output_items.new("FLOAT", "depth")
    else:
        depth_out.base_path = str(folder)
    depth_out.format.file_format = "OPEN_EXR"
    depth_out.format.color_mode = "RGB"
    depth_out.format.color_depth = "32"
    depth_out.format.exr_codec = "ZIP"
    tree.links.new(layers.outputs["Depth"], depth_out.inputs[0])

    scene.render.filepath = str(path)
    try:
        bpy.ops.render.render(write_still=True)
    finally:
        view_layer.use_pass_z = False
        if modern:
            scene.compositing_node_group = None
            bpy.data.node_groups.remove(tree)
        else:
            scene.use_nodes = False

    (depth_file,) = folder.glob("*.exr")
    depth = pixels(depth_file)[::-1, :, 0].copy()
    depth_file.unlink()
    folder.rmdir()
    # Blender exposes image pixels bottom-up. Align the sidecar with the RGB
    # frame arrays and store missed rays as infinity for downstream analysis.
    depth[~np.isfinite(depth) | (depth <= 0) | (depth > scene.camera.data.clip_end)] = np.inf
    return depth


def sharp_reference(scene, directory, samples):
    """Write the pinhole beauty and one full-precision camera-space Z pass."""
    scene.camera.data.dof.use_dof = False
    scene.cycles.samples = max(samples, 128 if scene.render.resolution_x >= 1920 else 64)
    threshold = scene.cycles.adaptive_threshold
    scene.cycles.adaptive_threshold = 0.006
    reference = directory / "reference.exr"
    depth = render_depth(scene, reference)
    scene.cycles.adaptive_threshold = threshold
    if depth.shape != (scene.render.resolution_y, scene.render.resolution_x):
        raise ValueError("Reference and Z pass resolutions do not match")
    published_depth = directory / "depth.npy"
    np.save(published_depth, depth, allow_pickle=False)
    return reference, published_depth, depth


def render(scene, scene_id, spec, style, assets, request, device, output):
    started = perf_counter()
    rng = Random(f"BokehForge photographic scene {spec['seed']} {spec['scenario']}")
    width, height = request["width"], request["height"]
    count = spec["sweep_size"]
    if not MIN_SWEEP_FRAMES <= count <= min(MAX_SWEEP_FRAMES, request["max_frames"]):
        raise ValueError("The sampled focus sweep falls outside the requested frame limits")
    camera, _, preferred_aperture, capture = compose(scene, assets, style, rng, width, height)
    camera_data = camera.data
    camera_data.dof.aperture_fstop = preferred_aperture
    scene.render.use_persistent_data = True
    scene.cycles.seed = rng.randrange(1 << 20)
    directory = output / scene_id
    directory.mkdir(parents=True)

    base = {"scene_id": scene_id, "source_family": spec["source_family"]}
    render_started = perf_counter()
    camera_data.dof.use_dof = False
    exposure, meter_depth = meter_exposure(scene, directory / ".meter.exr", rng)
    optics = {
        "clip_end": camera_data.clip_end, "width": width, "focal_mm": camera_data.lens,
        "sensor_mm": camera_data.sensor_width, "aperture": preferred_aperture,
        "aperture_ratio": camera_data.dof.aperture_ratio, "frame_count": count,
    }
    if np.isfinite(meter_depth).any():
        _, estimated_aperture = fit_focus_sweep(meter_depth, **optics)
        # A smaller format with an equivalent lens keeps the same framing
        # and gives short stacks more depth of field at ordinary f-stops.
        scale = min(1, max(PREFERRED_MAX_FSTOP / estimated_aperture,
                           MIN_SENSOR_WIDTH_MM / camera_data.sensor_width, 1 / camera_data.lens))
        if scale < 1:
            camera_data.lens *= scale
            camera_data.sensor_width *= scale
            optics.update(focal_mm=camera_data.lens, sensor_mm=camera_data.sensor_width)
    reference, depth_file, depth = sharp_reference(scene, directory, request["samples"])
    sweep, aperture = fit_focus_sweep(depth, **optics)
    camera_data.dof.aperture_fstop = aperture
    aperture = float(camera_data.dof.aperture_fstop)
    print(f"Rendering scene {scene_id} · {capture['subject']} · {count} frames · {device}", flush=True)
    records = [{**base, "path": path.relative_to(output).as_posix(), "role": role}
               for path, role in ((reference, "reference"), (depth_file, "depth"))]
    scene.cycles.samples = request["samples"]
    camera_data.dof.use_dof = True
    for index, plane in enumerate(sweep.planes_m):
        camera_data.dof.focus_distance = plane
        file = directory / f"frame_{index:05d}.exr"
        scene.render.filepath = str(file)
        bpy.ops.render.render(write_still=True)
        entry = {**base, "path": file.relative_to(output).as_posix(), "role": "frame",
                 "aperture_f_number": aperture, "focus_distance_m": float(camera_data.dof.focus_distance)}
        records.append(entry)

    done = perf_counter()
    capture.update(
        spec, capture_mode="fixed camera",
        focus_range_m=[sweep.planes_m[0], sweep.planes_m[-1]], visible_depth_range_m=list(sweep.geometry_range_m),
        infinite_background=sweep.infinite_background, blur_limit_px=1.0, frame_count=count,
        depth_pass="camera-space Z in metres", reference_dof=False, aperture_f_number=aperture,
        aperture_ratio=camera_data.dof.aperture_ratio, width_px=width, height_px=height,
        sensor_width_mm=camera_data.sensor_width, focal_length_mm=camera_data.lens,
        renderer=device, exposure_gain=exposure,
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
    scene.render.use_motion_blur = False
    scene.render.resolution_x = request["width"]
    scene.render.resolution_y = request["height"]
    scene.render.resolution_percentage = 100
    settings = scene.render.image_settings
    settings.file_format, settings.color_mode, settings.color_depth = "OPEN_EXR", "RGB", "16"
    settings.exr_codec = "ZIP"
    assets = Assets(request["assets"])
    files, scenes = [], {}
    for scene_id, spec in request["scenes"].items():
        records, scenes[scene_id] = render(
            scene, scene_id, spec, request["styles"][scene_id], assets, request, device, output,
        )
        files.extend(records)
        scene.render.use_persistent_data = False
        bpy.data.batch_remove(ids=tuple(scene.objects) + (scene.world,))
    (request_path.parent / "rendered.json").write_text(json.dumps({"files": files, "scenes": scenes}))


if __name__ == "__main__":
    main(Path(sys.argv[sys.argv.index("--") + 1]))
