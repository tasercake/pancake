"""Bake PBR Gaussian splats and render an auditable Blender macro fixture.

Run with blender -b --factory-startup --python-exit-code 1 --python run.py -- ...
"""

from argparse import ArgumentParser
from math import cos, pi, radians, sin
from pathlib import Path
from random import Random
import json
import os
import sys

import bpy
from mathutils import Matrix, Vector
import numpy as np


HERE = Path(__file__).resolve().parent
SYNTH = HERE.parents[3] / "bokehforge/src/bokehforge/data"
sys.path[:0] = [str(HERE), str(SYNTH)]
from _macro_camera import configure_camera  # noqa: E402
from _arthropod_assets import _mark_wings, _wing_weights  # noqa: E402
from _arthropod_detail import setae  # noqa: E402
from _photo_scene import lit_scan_shader, minimum_roughness  # noqa: E402
from surface_splats import (  # noqa: E402
    MATERIAL_FORMAT, MAX_COUNT, MIN_COUNT, digest, export_splats, extract_surface,
    image_node, import_mesh, materialize, point_transform, read_splats, samples,
)


VIEWS = {
    "soft": (-57, 31, 1.45, "soft"),
    "rake": (-57, 31, 1.45, "rake"),
    "front": (-90, 11, 1.45, "soft"),
    "rear": (121, 27, 1.45, "soft"),
    "under": (39, -42, 1.45, "soft"),
    "underfill": (39, -42, 1.45, "under"),
    "repeat": (-78, 39, 3.0, "soft"),
    "detail": (-57, 31, .83, "rake"),
    "over": (14, 77, 1.45, "soft"),
    "cross": (76, 19, 1.37, "rake"),
    "focus-near": (-57, 31, 1.45, "soft"),
    "focus-far": (-57, 31, 1.45, "soft"),
}

# The incident-light solutions are calibrated relative to object size.
LIGHTS = {
    "soft": [((-1.5, -1.2, 2.0), 1.72, 1400, (1, .93, .83)),
             ((1.7, .85, 1.4), 2.4, 600, (.81, .90, 1))],
    "rake": [((1.5, .2, .62), .53, 660, (.92, .97, 1)),
             ((-1.85, -1.7, 1.4), 2.23, 160, (1, .91, .79))],
    "under": [((1.5, -.3, -1.4), 1.8, 1250, (1, .94, .86)),
              ((-.4, 1.8, -.42), 2.1, 650, (.88, .94, 1))],
}


def add_area(scene, name, target, extent, spec):
    offset, width, energy, color = spec
    area = bpy.data.lights.new(name, "AREA")
    area.shape = "DISK"
    area.size = width * extent
    area.color = color
    area.energy = energy * extent**2
    obj = bpy.data.objects.new(name, area)
    obj.location = target + Vector(offset) * extent
    obj.rotation_euler = (target - obj.location).to_track_quat("-Z", "Y").to_euler()
    scene.collection.objects.link(obj)
    return obj


def support(scene, extent):
    bpy.ops.mesh.primitive_plane_add(size=max(2, 38 * extent))
    obj = bpy.context.object
    obj.name = "Matte mineral studio surface"
    obj.location.z = -extent * .0006
    mat = bpy.data.materials.new("Matte mineral surface")
    mat.use_nodes = True
    nodes = mat.node_tree.nodes
    link = mat.node_tree.links.new
    bsdf = nodes.get("Principled BSDF")
    bsdf.inputs["Roughness"].default_value = .79
    coord = nodes.new("ShaderNodeTexCoord")
    noise = nodes.new("ShaderNodeTexNoise")
    noise.inputs["Scale"].default_value = 62 * max(38, 2 / extent)
    noise.inputs["Detail"].default_value = 3.2
    link(coord.outputs["Generated"], noise.inputs["Vector"])
    ramp = nodes.new("ShaderNodeValToRGB")
    ramp.color_ramp.elements[0].color = (.049, .047, .041, 1)
    ramp.color_ramp.elements[1].color = (.118, .109, .095, 1)
    link(noise.outputs["Fac"], ramp.inputs["Fac"])
    link(ramp.outputs["Color"], bsdf.inputs["Base Color"])
    bump = nodes.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = .22
    bump.inputs["Distance"].default_value = extent * .00014
    link(noise.outputs["Fac"], bump.inputs["Height"])
    link(bump.outputs["Normal"], bsdf.inputs["Normal"])
    obj.data.materials.append(mat)
    return obj


def set_device(scene, device):
    if device == "CPU":
        scene.render.threads_mode = "FIXED"
        scene.render.threads = min(20, os.cpu_count() or 1)
        return
    cycles = bpy.context.preferences.addons["cycles"].preferences
    cycles.compute_device_type = device
    cycles.refresh_devices()
    active = [d for d in cycles.devices if d.type == device]
    if not active:
        raise RuntimeError(f"No Cycles device for {device}")
    for d in cycles.devices:
        d.use = d in active
    scene.cycles.device = "GPU"


def calibrate_materials(objects, normal_gain, roughness_floor, specular_level, light_atlas, albedo_gain):
    materials = {m for obj in objects for m in obj.data.materials if m and m.node_tree}
    for material in materials:
        graph = material.node_tree
        bsdf = next((node for node in graph.nodes if node.type == "BSDF_PRINCIPLED"), None)
        if bsdf is None and light_atlas:
            bsdf = lit_scan_shader(graph)
        if bsdf is None:
            continue
        color = bsdf.inputs["Base Color"]
        if tuple(albedo_gain) != (1, 1, 1):
            if color.is_linked:
                multiply = graph.nodes.new("ShaderNodeMixRGB")
                multiply.blend_type = "MULTIPLY"
                multiply.inputs[0].default_value = 1
                graph.links.new(color.links[0].from_socket, multiply.inputs[1])
                multiply.inputs[2].default_value = (*albedo_gain, 1)
                graph.links.new(multiply.outputs[0], color)
            else:
                rgb = np.asarray(color.default_value[:3]) * albedo_gain
                color.default_value = (*np.clip(rgb, 0, 1), color.default_value[3])
        normal = image_node(bsdf.inputs["Normal"])
        if normal is not None and normal.type == "NORMAL_MAP":
            normal.inputs["Strength"].default_value *= normal_gain
        if roughness_floor:
            minimum_roughness(graph, bsdf.inputs["Roughness"], roughness_floor)
        if specular_level is not None:
            specular = bsdf.inputs["Specular IOR Level"]
            if specular.is_linked:
                graph.links.remove(specular.links[0])
            specular.default_value = specular_level


def arthropod_parts(scan, transform, profile_id, source, seed, include_setae):
    pack = json.loads((SYNTH / "asset_packs/arthropods.json").read_text())
    specimen = next((record for record in pack["assets"] if record["id"] == profile_id), None)
    if specimen is None or specimen["files"]["asset"]["sha256"] != digest(source):
        raise ValueError("The arthropod profile is tied to one exact specimen scan")
    profile = specimen["mount"]
    wings = profile["wing_membranes"]
    to_scan = transform.inverted()
    _mark_wings(scan, [to_scan @ obj.matrix_world for obj in scan], wings)
    if not include_setae:
        return []
    focus = np.asarray(transform @ Vector(profile["focus_point"]))

    def wing_mask(points):
        return _wing_weights(point_transform(to_scan, points), wings)

    return setae(bpy.context.scene, scan, Random(seed), profile["setae"], wings=wing_mask,
                 eyes=((focus, .00052),))


def scene_setup(args, extent):
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    set_device(scene, args.device)
    scene.cycles.samples = args.samples
    scene.cycles.seed = args.scene_seed
    scene.cycles.use_adaptive_sampling = True
    scene.cycles.adaptive_threshold = .018
    scene.cycles.use_denoising = True
    scene.cycles.max_bounces = 7
    scene.cycles.transparent_max_bounces = 40
    scene.cycles.diffuse_bounces = 2
    scene.cycles.glossy_bounces = 4
    scene.render.resolution_x = args.resolution
    scene.render.resolution_y = round(args.resolution * .8)
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGB"
    scene.render.film_transparent = False
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.exposure = args.exposure
    scene.view_settings.gamma = 1
    scene.world = bpy.data.worlds.new("Neutral ambient")
    scene.world.use_nodes = True
    world = scene.world.node_tree.nodes["Background"]
    world.inputs["Color"].default_value = (.63, .66, .69, 1)
    world.inputs["Strength"].default_value = .24
    stage = support(scene, extent)
    cam = bpy.data.cameras.new("Macro camera")
    cam.clip_start = .0005
    cam.clip_end = 12
    camera = bpy.data.objects.new("Macro camera", cam)
    scene.collection.objects.link(camera)
    scene.camera = camera
    return scene, camera, stage


def instance(scene, obj):
    duplicate = obj.copy()
    scene.collection.objects.link(duplicate)
    return duplicate


def write_library(path, cloud, scan, include_shadow_proxy):
    proxies = []
    if include_shadow_proxy:
        for i, obj in enumerate(scan, start=1):
            geometry = obj.data.copy()
            geometry.materials.clear()
            proxy = bpy.data.objects.new(f"{cloud.name} shadow {i}", geometry)
            proxy.parent = cloud
            proxy.matrix_world = obj.matrix_world.copy()
            proxy.visible_camera = proxy.visible_glossy = proxy.visible_diffuse = proxy.visible_transmission = False
            proxies.append(proxy)
    names = [obj.name for obj in [cloud, *proxies]]
    try:
        bpy.data.libraries.write(str(path), {cloud, *proxies}, fake_user=True, compress=True)
    finally:
        for obj in proxies:
            mesh = obj.data
            bpy.data.objects.remove(obj, do_unlink=True)
            bpy.data.meshes.remove(mesh)
    return names


def render_views(args, scan, cloud, span, source_material=None):
    scene, camera, stage = scene_setup(args, args.extent)
    extent = args.extent
    rng = np.random.default_rng(args.scene_seed)
    angle = float(rng.uniform(radians(59), radians(146)))
    shift = Vector((extent * 1.04, extent * rng.uniform(.06, .25), 0))
    repeat = {obj: instance(scene, obj) for obj in scan + [cloud]}
    for obj, other in repeat.items():
        other.matrix_world = Matrix.Translation(shift) @ Matrix.Rotation(angle, 4, "Z") @ obj.matrix_world
    for mode in args.modes:
        folder = args.out / mode
        folder.mkdir(exist_ok=True)
        material = None
        if mode not in {"mesh", "emitter"}:
            material = materialize(cloud, args.out, mesh_visibility=mode.endswith("proxy"),
                                   source_material=source_material if mode.startswith("affine") else None)
        if material is None:
            cloud.data.materials.clear()
            cloud.visible_shadow = True
        repeat[cloud].visible_shadow = cloud.visible_shadow
        settings = {}
        for view in args.views:
            azimuth, elevation, field, light = VIEWS[view]
            field *= extent * args.framing
            az, el = map(radians, (azimuth, elevation))
            target = Vector((0, 0, float(span[2]) * .51))
            if view == "repeat":
                target += shift * .48
            cam = camera.data
            distance = configure_camera(cam, 85, 23.5, .0235 / field, 7.1)
            direction = Vector((cos(el) * cos(az), cos(el) * sin(az), sin(el)))
            camera.location = target + distance * direction
            camera.rotation_euler = (-direction).to_track_quat("-Z", "Y").to_euler()
            cam.dof.use_dof = view.startswith("focus-")
            offset = {"focus-near": -.22, "focus-far": .22}.get(view, 0)
            cam.dof.focus_distance = distance + offset * extent
            stage.hide_render = view.startswith("under")
            lights = [add_area(scene, f"{light} {i + 1}", target, extent, spec)
                      for i, spec in enumerate(LIGHTS[light])]
            active = scan if mode == "mesh" else [cloud]
            for obj in repeat:
                proxy = mode.endswith("proxy") and obj in scan
                visible = obj in active
                for o, show in ((obj, True), (repeat[obj], view == "repeat")):
                    o.hide_render = not (visible or proxy) or not show
                    o.visible_camera = not proxy
                    o.visible_glossy = not proxy
                    o.visible_diffuse = not proxy
                    o.visible_transmission = not proxy
            bpy.context.view_layer.update()
            settings[view] = {
                "scene_seed": str(args.scene_seed), "azimuth_deg": azimuth, "elevation_deg": elevation,
                "field_width_m": field, "camera_distance_m": distance, "target_m": list(target),
                "camera_location_m": list(camera.location), "lighting": light, "light_specs": LIGHTS[light],
                "supported": not stage.hide_render,
                "in_focus_diagnostic": not cam.dof.use_dof,
                "focal_length_mm": 85, "sensor_width_mm": 23.5,
                "nominal_f_number": 7.1 if cam.dof.use_dof else None,
                "focus_distance_m": cam.dof.focus_distance if cam.dof.use_dof else None,
                "second_instance_offset_m": list(shift) if view == "repeat" else None,
                "second_instance_rotation_deg": angle * 180 / pi if view == "repeat" else None,
            }
            scene.render.filepath = str(folder / (view + ".png"))
            bpy.ops.render.render(write_still=True)
            for area in lights:
                data = area.data
                bpy.data.objects.remove(area, do_unlink=True)
                bpy.data.lights.remove(data)
        (folder / "fixture.json").write_text(json.dumps({
            "setup": "macro support and meter-calibrated camera, Cycles", "renderer": bpy.app.version_string,
            "device": args.device, "samples": args.samples,
            "resolution": [scene.render.resolution_x, scene.render.resolution_y],
            "display": "AgX, sRGB PNG", "exposure_ev": args.exposure,
            "views": settings,
        }, indent=2) + "\n")


def main():
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("source", type=Path)
    cli.add_argument("out", type=Path)
    cli.add_argument("--id", required=True)
    cli.add_argument("--extent", required=True, type=float, help="Maximum span in meters")
    cli.add_argument("--rotation", type=float, nargs=3, default=(0, 0, 0), metavar=("X", "Y", "Z"))
    cli.add_argument("--count", type=int, default=360_000)
    cli.add_argument("--seed", type=int, default=4821)
    cli.add_argument("--sampler", choices=("random", "stratified"), default="random")
    cli.add_argument("--kernel", choices=("smooth", "face"), default="smooth")
    cli.add_argument("--subdivide", type=int, choices=(0, 1, 2), default=0,
                     help="Explicitly smooth a low-resolution substrate while retaining its UVs")
    cli.add_argument("--scene-seed", type=int, default=62091)
    cli.add_argument("--footprint", type=float, default=.82, help="Gaussian tangent sigma in sample spacings")
    cli.add_argument("--thickness", type=float, default=.14, help="Normal sigma as a fraction of tangent sigma")
    cli.add_argument("--normal-gain", type=float, default=1, help="Multiplier for scanned normal map strength")
    cli.add_argument("--roughness-floor", type=float, default=0)
    cli.add_argument("--specular-level", type=float)
    cli.add_argument("--albedo-gain", type=float, nargs=3, default=(1, 1, 1), metavar=("R", "G", "B"))
    cli.add_argument("--light-atlas", action="store_true", help="Use an unlit texture atlas as approximate albedo")
    cli.add_argument("--arthropod-profile", choices=("objaverse-housefly",))
    cli.add_argument("--setae-count", type=int, default=0, help="Additional surfaces reserved for measured setae")
    cli.add_argument("--exposure", type=float, default=0)
    cli.add_argument("--framing", type=float, default=1, help="Multiplier on the fixture field widths")
    cli.add_argument("--resolution", type=int, default=1000)
    cli.add_argument("--samples", type=int, default=48)
    cli.add_argument("--device", choices=("CPU", "CUDA", "OPTIX"), default="CPU")
    cli.add_argument("--views", choices=VIEWS, nargs="+", default=("soft", "rake", "rear", "under", "repeat", "detail"))
    cli.add_argument("--modes", choices=("mesh", "emitter", "material", "proxy", "affine", "affine-proxy"), nargs="+",
                     default=("mesh", "emitter", "material"))
    cli.add_argument("--bake-only", action="store_true")
    cli.add_argument("--package", action="store_true", help="Write a relightable Blender object library")
    args = cli.parse_args(sys.argv[sys.argv.index("--") + 1:])
    if not MIN_COUNT <= args.count <= MAX_COUNT:
        cli.error(f"Expected {MIN_COUNT} to {MAX_COUNT} surface samples")
    if args.setae_count and (not args.arthropod_profile or args.setae_count < MIN_COUNT
                             or args.setae_count + args.count > MAX_COUNT):
        cli.error("Setae require a measured profile and must fit the combined sample budget")
    if not .2 <= args.footprint <= 2 or not .02 <= args.thickness <= 1:
        cli.error("Footprint must be between .2 and 2 and thickness between .02 and 1")
    if (not 0 <= args.normal_gain <= 2 or not 0 <= args.roughness_floor <= 1
            or args.specular_level is not None and not 0 <= args.specular_level <= 1
            or not -4 <= args.exposure <= 4 or not .5 <= args.framing <= 2
            or any(not 0 < gain <= 2 for gain in args.albedo_gain)):
        cli.error("Invalid material or display calibration")
    if not 128 <= args.resolution <= 2400 or not 1 <= args.samples <= 512:
        cli.error("Resolution must be within 128–2400 and samples within 1–512")
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scan, span, transform = import_mesh(args.source.resolve(), args.extent, tuple(map(radians, args.rotation)),
                                        subdivisions=args.subdivide)
    hairs = arthropod_parts(scan, transform, args.arthropod_profile, args.source, args.seed,
                           args.setae_count > 0) if args.arthropod_profile else []
    calibrate_materials(scan, args.normal_gain, args.roughness_floor, args.specular_level,
                        args.light_atlas, args.albedo_gain)
    surface = extract_surface(scan)
    affine = any(mode.startswith("affine") for mode in args.modes)
    if affine and args.arthropod_profile:
        cli.error("A membrane and setae bundle uses the per-point material")
    source_material = None
    if affine:
        if len(set(surface.materials)) != 1 or surface.materials[0] is None:
            cli.error("Affine UV reconstruction requires a single Principled source material")
        source_material = surface.materials[0]
        if not any(n.type == "BSDF_PRINCIPLED" for n in source_material.node_tree.nodes):
            cli.error("Affine UV reconstruction requires a Principled source material")
    arrays = samples(surface, args.count, args.seed, args.footprint, args.thickness, args.sampler,
                     affine=affine, kernel=args.kernel)
    if hairs:
        fine = samples(extract_surface(hairs), args.setae_count, args.seed + 1, .66, .20, "stratified")
        arrays = {key: np.concatenate((value, fine[key])) for key, value in arrays.items()}
    info = export_splats(args.out, arrays)
    info.update({
        "id": args.id, "format": MATERIAL_FORMAT, "extent_m": args.extent, "span_m": span.tolist(),
        "units": "m", "axes": "Blender Z up, Y forward, base at Z=0",
        "material_color_space": "linear sRGB", "ply_color_space": "sRGB",
        "seed": str(args.seed), "requested_count": args.count, "footprint": args.footprint,
        "thickness": args.thickness, "rotation_deg": args.rotation,
        "source_file": args.source.name, "source_sha256": digest(args.source),
        "sampling": args.sampler, "kernel": args.kernel, "subdivisions": args.subdivide, "affine_uv": affine,
        "arthropod_profile": args.arthropod_profile, "requested_setae_count": args.setae_count,
        "material_calibration": {"normal_gain": args.normal_gain, "roughness_floor": args.roughness_floor,
                                 "specular_level": args.specular_level, "light_atlas": args.light_atlas,
                                 "albedo_gain": args.albedo_gain},
        "blender_version": bpy.app.version_string,
    })
    (args.out / "manifest.json").write_text(json.dumps(info, indent=2) + "\n")
    if args.package or not args.bake_only:
        cloud = read_splats(args.out / "asset.ply")
        cloud.name = args.id
    if args.package:
        with_proxy = any(mode.endswith("proxy") for mode in args.modes)
        materialize(cloud, args.out, mesh_visibility=with_proxy, source_material=source_material)
        # Pack copied shader textures and save only the cloud and its dependencies.
        for node in cloud.data.materials[0].node_tree.nodes:
            if node.type == "TEX_IMAGE" and node.image and not node.image.packed_file:
                node.image.pack()
        path = args.out / "asset.blend"
        info["library_objects"] = write_library(path, cloud, scan, with_proxy)
        info["blend_sha256"] = digest(path)
        info["object_name"] = cloud.name
        (args.out / "manifest.json").write_text(json.dumps(info, indent=2) + "\n")
    print(json.dumps(info), flush=True)
    if not args.bake_only:
        render_views(args, scan + hairs, cloud, span, source_material)


if __name__ == "__main__":
    main()
