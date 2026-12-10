"""Append a portable bundle and render a bracket using Synth's depth and lens helpers."""

from argparse import ArgumentParser
import json
from pathlib import Path
from random import Random
import sys

import bpy
from mathutils import Vector
import numpy as np


HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from run import LIGHTS, add_area, configure_camera, scene_setup  # noqa: E402
from _captured_assets import mount_splats, splat_depth_range  # noqa: E402
from surface_splats import MATERIAL_FORMAT, digest, materialize  # noqa: E402


def mount_bundle(directory, *, mode="library"):
    manifest = json.loads((directory / "manifest.json").read_text())
    if manifest["format"] != MATERIAL_FORMAT:
        raise ValueError("Expected a metric surface splat bundle")
    if mode == "ply":
        extent = manifest["extent_m"]
        record = {
            "id": manifest["id"], "title": manifest["id"], "asset": str(directory / "asset.ply"),
            "capture_basis": [[1, 0, 0], [0, 1, 0], [0, 0, 1]], "extent_m": [extent, extent],
        }
        object_, _, _ = mount_splats(record, Random(int(manifest["seed"])))
        materialize(object_, directory)
    else:
        path = directory / "asset.blend"
        if digest(path) != manifest["blend_sha256"]:
            raise ValueError("The Blender library does not match the bundle manifest")
        root = manifest.get("object_name", manifest["id"])
        expected = manifest.get("library_objects", [root])
        if root not in expected:
            raise ValueError("The Gaussian object is missing from the manifest")
        root_index = expected.index(root)
        with bpy.data.libraries.load(str(path), link=False) as (available, selected):
            if set(available.objects) != set(expected):
                raise ValueError("Unexpected objects in the splat bundle")
            selected.objects = list(expected)
        object_ = selected.objects[root_index]
        for obj in selected.objects:
            if obj != object_ and (obj.type != "MESH" or obj.parent != object_ or obj.visible_camera):
                raise ValueError("Expected only the Gaussian object and its shadow-only mesh children")
            bpy.context.scene.collection.objects.link(obj)
    if object_.type != "POINTCLOUD" or object_.data.type != "GAUSSIAN_SPLAT":
        raise ValueError("The imported asset must be a native Gaussian point cloud")
    if len(object_.data.points) != manifest["splat_count"]:
        raise ValueError("Imported point count differs from the bundle manifest")
    return object_, manifest


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--mode", choices=("library", "ply"), default="library")
    parser.add_argument("--planes", type=int, default=7)
    parser.add_argument("--resolution", type=int, default=900)
    parser.add_argument("--samples", type=int, default=48)
    parser.add_argument("--exposure", type=float, default=-.5)
    parser.add_argument("--scene-seed", type=int, default=361427)
    parser.add_argument("--device", choices=("CPU", "CUDA", "OPTIX"), default="CPU")
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1:])
    if not 3 <= args.planes <= 50 or not 128 <= args.resolution <= 2400 or not 1 <= args.samples <= 512:
        parser.error("Use 3–50 focal planes, 128–2400 px and 1–512 samples")
    directory = args.bundle.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    bpy.ops.wm.read_factory_settings(use_empty=True)
    obj, info = mount_bundle(directory, mode=args.mode)
    extent = info["extent_m"]
    scene, camera, _ = scene_setup(args, extent)
    # Fixed-camera sweep. Position and exposure are identical for every plane.
    view = Vector((.53, -.77, .44)).normalized()
    target = Vector((0, 0, info["span_m"][2] * .46))
    field = extent * 1.35
    distance = configure_camera(camera.data, 85, 23.5, .0235 / field, 5.6)
    camera.location = target + view * distance
    camera.rotation_euler = (-view).to_track_quat("-Z", "Y").to_euler()
    for i, spec in enumerate(LIGHTS["soft"]):
        add_area(scene, f"Softbox {i + 1}", target, extent, spec)
    bpy.context.view_layer.update()
    near, far = splat_depth_range(scene, camera, obj)
    if not np.isfinite(near + far) or not (0 < near < far):
        raise ValueError("Invalid focus range")
    positions = np.linspace(near, far, args.planes).tolist()
    for i, depth in enumerate(positions):
        camera.data.dof.use_dof = True
        camera.data.dof.focus_distance = depth
        scene.render.filepath = str((args.out / f"plane-{i:02}.png").resolve())
        bpy.ops.render.render(write_still=True)
    camera.data.dof.use_dof = False
    scene.render.filepath = str((args.out / "diagnostic.png").resolve())
    bpy.ops.render.render(write_still=True)
    receipt = {"id": info["id"], "mode": args.mode, "extent_m": extent, "scene_seed": str(args.scene_seed),
               "splat_count": info["splat_count"], "focus_distances_m": positions,
               "camera_location_m": list(camera.location), "target_m": list(target), "field_width_m": field,
               "focal_length_mm": 85, "nominal_f_number": 5.6, "sensor_width_mm": 23.5,
               "renderer": bpy.app.version_string, "device": args.device, "samples": args.samples,
               "light_specs": LIGHTS["soft"], "exposure_ev": args.exposure,
               "display": "AgX, sRGB PNG"}
    (args.out / "capture.json").write_text(json.dumps(receipt, indent=2) + "\n")


if __name__ == "__main__":
    main()
