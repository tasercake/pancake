"""Headless Blender/Cycles entry point for asset-based focus sweeps."""

import json
from pathlib import Path
import sys
from time import perf_counter
from random import Random

import bpy
from mathutils import Vector
import numpy as np

# Blender runs this file as a script in its own Python environment.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from _focus_sweep import plan_focus_sweep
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


def meter_exposure(scene, path, rng):
    """Meter a sharp proxy and apply the same exposure to the entire stack."""
    scene.render.resolution_percentage = max(1, min(100, round(25600 / scene.render.resolution_x)))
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
    middle = np.median(luminance)
    highlight = np.quantile(center.max(axis=2), .97)
    gain = float(np.clip(min(rng.uniform(.16, .24) / max(.01, middle), 1.08 / max(.01, highlight)), .015, 8))
    scene.world.node_tree.nodes.get("Background").inputs["Strength"].default_value *= gain
    for obj in scene.objects:
        if obj.type == "LIGHT":
            obj.data.energy *= gain
    return gain


def sharp_reference(scene, directory, samples):
    """Write the pinhole beauty and one full-precision camera-space Z pass."""
    scene.camera.data.dof.use_dof = False
    view_layer = bpy.context.view_layer
    view_layer.use_pass_z = True
    view_layer.pass_alpha_threshold = 0.01
    folder = directory / ".passes"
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

    scene.cycles.samples = max(samples, 128 if scene.render.resolution_x >= 1920 else 64)
    threshold = scene.cycles.adaptive_threshold
    scene.cycles.adaptive_threshold = 0.006
    reference = directory / "reference.exr"
    scene.render.filepath = str(reference)
    bpy.ops.render.render(write_still=True)
    scene.cycles.adaptive_threshold = threshold
    view_layer.use_pass_z = False
    if modern:
        scene.compositing_node_group = None
        bpy.data.node_groups.remove(tree)
    else:
        scene.use_nodes = False

    (depth_file,) = folder.glob("*.exr")
    image = bpy.data.images.load(str(depth_file))
    width, height = image.size
    if (width, height) != (scene.render.resolution_x, scene.render.resolution_y):
        raise ValueError("Reference and Z pass resolutions do not match")
    rgba = np.empty(width * height * 4, dtype=np.float32)
    image.pixels.foreach_get(rgba)
    bpy.data.images.remove(image)
    depth_file.unlink()
    folder.rmdir()
    # Blender exposes image pixels bottom-up. Align the sidecar with the RGB
    # frame arrays and store missed rays as infinity for downstream analysis.
    depth = rgba.reshape(height, width, 4)[::-1, :, 0].copy()
    depth[~np.isfinite(depth) | (depth <= 0) | (depth > scene.camera.data.clip_end)] = np.inf
    published_depth = directory / "depth.npy"
    np.save(published_depth, depth, allow_pickle=False)
    return reference, published_depth, depth


def render(scene, scene_id, spec, style, assets, request, device, output):
    started = perf_counter()
    rng = Random(f"BokehForge photographic scene {spec['seed']} {spec['scenario']}")
    width, height = request["width"], request["height"]
    camera, profile, aperture, capture = compose(scene, assets, style, rng, width, height)
    camera_data = camera.data
    camera_data.dof.aperture_fstop = aperture
    reference_location = camera.location.copy()
    direction = (Vector(capture["camera_target_m"]) - reference_location).normalized()
    scene.render.use_persistent_data = True
    scene.cycles.seed = rng.randrange(1 << 20)
    directory = output / scene_id
    directory.mkdir(parents=True)

    base = {"scene_id": scene_id, "source_family": spec["source_family"]}
    render_started = perf_counter()
    camera_data.dof.use_dof = False
    exposure = meter_exposure(scene, directory / ".meter.exr", rng)
    reference, depth_file, depth = sharp_reference(scene, directory, request["samples"])
    sweep = plan_focus_sweep(depth, clip_end=camera_data.clip_end, width=width, focal_mm=camera_data.lens,
                            sensor_mm=profile.sensor_mm, aperture=aperture,
                            aperture_ratio=camera_data.dof.aperture_ratio, rail=profile.rail)
    count = len(sweep.planes_m)
    if request["max_frames"] is not None and count > request["max_frames"]:
        message = (f"Cannot render {scene_id}: full focus coverage needs {count} slices, exceeding --max-frames "
                   f"{request['max_frames']}. Increase the limit or reduce the render size.")
        print(message, flush=True)
        raise ValueError(message)
    print(f"Rendering scene {scene_id} · {capture['subject']} · {count} frames · {device}", flush=True)
    records = [{**base, "path": path.relative_to(output).as_posix(), "role": role}
               for path, role in ((reference, "reference"), (depth_file, "depth"))]
    scene.cycles.samples = request["samples"]
    camera_data.dof.use_dof = True
    for index, plane in enumerate(sweep.planes_m):
        offset = plane - sweep.working_distance_m if sweep.rail else 0
        camera.location = reference_location + direction * offset
        camera_data.dof.focus_distance = sweep.working_distance_m if sweep.rail else plane
        file = directory / f"frame_{index:05d}.exr"
        scene.render.filepath = str(file)
        bpy.ops.render.render(write_still=True)
        entry = {**base, "path": file.relative_to(output).as_posix(), "role": "frame",
                 "aperture_f_number": aperture, "focus_distance_m": float(camera_data.dof.focus_distance)}
        if sweep.rail:
            entry["rail_offset_m"] = offset
        records.append(entry)

    done = perf_counter()
    capture.update(
        spec, capture_mode="axial rail" if sweep.rail else "fixed camera",
        focus_range_m=[sweep.planes_m[0], sweep.planes_m[-1]], visible_depth_range_m=list(sweep.geometry_range_m),
        infinite_background=sweep.infinite_background, blur_limit_px=1.0, frame_count=count,
        depth_pass="camera-space Z in metres", reference_dof=False, aperture_f_number=aperture,
        aperture_ratio=camera_data.dof.aperture_ratio, width_px=width, height_px=height,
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
