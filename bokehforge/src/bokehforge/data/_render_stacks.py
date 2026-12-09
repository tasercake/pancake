"""Headless Blender/Cycles entry point for Bokehforge Synth."""

import json
from pathlib import Path
import sys
from time import perf_counter
from random import Random

import bpy
import numpy as np

# Blender runs this file as a script in its own Python environment.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from mathutils import Vector

from _focus_sweep import focus_sweep, sensor_filter
from _nature_scene import compose_nature
from _photo_capture import compose_photo_capture
from _photo_scene import Assets, compose
from _synth_models import NATURE_TYPES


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


def render_depth(scene, path):
    """Render the beauty image and return its first-hit camera-space depth."""
    view_layer = bpy.context.view_layer
    view_layer.use_pass_z = True
    view_layer.pass_alpha_threshold = 0.01
    folder = path.parent / ".passes"
    folder.mkdir(exist_ok=True)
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
    """Render the undenoised float target and its geometric depth together."""
    reference, depth_file = directory / "reference.exr", directory / "depth.npy"
    if reference.exists() and depth_file.exists():
        return reference, depth_file
    scene.camera.data.dof.use_dof = False
    scene.cycles.samples = max(samples, 128 if scene.render.resolution_x >= 1920 else 64)
    scene.cycles.adaptive_threshold = .006
    scene.render.image_settings.color_depth = "32"
    pending = reference.with_name(".reference.exr")
    depth = render_depth(scene, pending)
    temporary_depth = depth_file.with_name(".depth.npy")
    np.save(temporary_depth, depth, allow_pickle=False)
    temporary_depth.replace(depth_file)
    pending.replace(reference)
    return reference, depth_file


def render(scene, scene_id, spec, style, assets, request, device, output):
    started = perf_counter()
    rng = Random(f"BokehForge capture sampling {spec['seed']}")
    width, height = request["width"], request["height"]
    source = style.get("ingredients", {}).get("photographic-scene")
    if source is not None:
        camera, capture = compose_photo_capture(scene, assets.paths[source], spec)
    elif spec["scenario"] in NATURE_TYPES and style.get("assembler") != "catalog":
        camera, capture = compose_nature(scene, assets, style, spec)
    else:
        camera, _, aperture, capture = compose(scene, assets, style, rng, width, height)
        camera.data.dof.aperture_fstop = aperture
        capture["capture_mode"] = "fixed camera"

    camera_data = camera.data
    aperture = float(camera_data.dof.aperture_fstop)
    filter_type, filter_width, airy_fwhm = sensor_filter(width, camera_data.sensor_width, aperture)
    if source is not None:
        filter_type, filter_width = "GAUSSIAN", 1.29
    scene.cycles.pixel_filter_type = filter_type
    scene.cycles.filter_width = filter_width
    travel_at = capture.get("travel_at_m")
    sweep = focus_sweep(*capture["target_depth_m"], width=width, lens_mm=camera_data.lens,
                        sensor_mm=camera_data.sensor_width, aperture=aperture,
                        aperture_ratio=camera_data.dof.aperture_ratio, travel_at_m=travel_at,
                        max_frames=request["max_frames"])
    directory = output / scene_id
    directory.mkdir(parents=True, exist_ok=True)
    # Track the engine used for completed partial frames so resuming an
    # interrupted scene cannot mix different rendering backends.
    checkpoint = directory / ".engine"
    engine = f"{bpy.app.version_string}/{bpy.app.build_hash.decode()}/{device}"
    if checkpoint.exists():
        original_engine = checkpoint.read_text()
        if original_engine != engine:
            raise RuntimeError(f"Resume {scene_id} with renderer {original_engine}")
    else:
        pending = directory / ".engine.tmp"
        pending.write_text(engine)
        pending.replace(checkpoint)

    scene.render.use_persistent_data = True
    scene.cycles.seed = rng.randrange(1 << 20)
    base = {"scene_id": scene_id, "source_family": spec["source_family"]}
    render_started = perf_counter()
    count = len(sweep.planes_m)
    print(f"Rendering scene {scene_id} · {capture['subject']} · {count} frames · {device}", flush=True)
    reference, depth_file = sharp_reference(scene, directory, request["samples"])
    records = [{**base, "path": path.relative_to(output).as_posix(), "role": role}
               for path, role in ((reference, "reference"), (depth_file, "depth"))]
    scene.cycles.samples = request["samples"]
    scene.cycles.adaptive_threshold = .018
    scene.cycles.seed = rng.randrange(1 << 20)
    camera_data.dof.use_dof = True
    scene.render.image_settings.color_depth = "16"
    origin = camera.location.copy()
    forward = camera.rotation_quaternion @ Vector((0, 0, -1))
    cross_axis = camera.rotation_quaternion @ Vector((*capture.get("rail_runout_slope", (0, 0)), 0))
    for index, (plane, offset) in enumerate(zip(sweep.planes_m, sweep.offsets_m, strict=True)):
        camera_data.dof.focus_distance = plane if travel_at is None else travel_at
        camera.location = origin + (forward + cross_axis) * offset
        path = directory / f"frame_{index:05d}.exr"
        if not path.exists():
            pending = directory / ".frame.exr"
            scene.render.filepath = str(pending)
            bpy.ops.render.render(write_still=True)
            pending.replace(path)
        entry = {**base, "path": path.relative_to(output).as_posix(), "role": "frame",
                 "aperture_f_number": aperture, "focus_distance_m": float(camera_data.dof.focus_distance),
                 "focus_plane_m": plane}
        if travel_at is not None:
            entry["rail_offset_m"] = offset
        records.append(entry)

    done = perf_counter()
    capture.update(
        spec, reference_model="central projection with geometric defocus disabled",
        focus_range_m=[sweep.planes_m[0], sweep.planes_m[-1]], frame_count=count,
        focus_planes_m=sweep.planes_m,
        complete_sweep_frames=sweep.required_frames, sparse_sweep=count < sweep.required_frames,
        depth_pass="axial camera-space first-hit Z in metres", reference_dof=False, aperture_f_number=aperture,
        aperture_ratio=camera_data.dof.aperture_ratio, width_px=width, height_px=height,
        sensor_filter=filter_type, sensor_filter_width_px=float(scene.cycles.filter_width),
        diffraction_fwhm_px=airy_fwhm,
        sensor_width_mm=camera_data.sensor_width, focal_length_mm=camera_data.lens,
        renderer=device, renderer_version=bpy.app.version_string, renderer_build=bpy.app.build_hash.decode(),
        setup_seconds=round(render_started - started, 3), render_seconds=round(done - render_started, 3),
    )
    print(f"Rendered {capture['subject']} in {done - started:.2f}s", flush=True)
    return records, capture


def main(request_path):
    request = json.loads(request_path.read_text())
    (scene_id, spec), = request["scenes"].items()
    output = request_path.parent / "frames"
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    device = configure_device(scene, request["device"])
    scene.cycles.use_adaptive_sampling = True
    scene.cycles.adaptive_threshold = .018
    scene.cycles.use_denoising = False
    scene.cycles.sample_clamp_direct = 0
    scene.cycles.sample_clamp_indirect = 0
    scene.cycles.pixel_filter_type = "BOX"
    scene.cycles.max_bounces = 12
    scene.cycles.diffuse_bounces = 4
    scene.cycles.glossy_bounces = 6
    scene.cycles.transmission_bounces = 8
    scene.cycles.transparent_max_bounces = 16
    scene.render.use_motion_blur = False
    scene.render.resolution_x = request["width"]
    scene.render.resolution_y = request["height"]
    scene.render.resolution_percentage = 100
    settings = scene.render.image_settings
    settings.file_format, settings.color_mode, settings.color_depth = "OPEN_EXR", "RGB", "16"
    settings.exr_codec = "ZIP"
    assets = Assets(request["assets"])
    files, capture = render(scene, scene_id, spec, request["styles"][scene_id], assets, request, device, output)
    temporary = request_path.parent / ".rendered.json"
    temporary.write_text(json.dumps({"files": files, "scenes": {scene_id: capture}}, allow_nan=False))
    temporary.replace(request_path.parent / "rendered.json")


if __name__ == "__main__":
    main(Path(sys.argv[sys.argv.index("--") + 1]))
