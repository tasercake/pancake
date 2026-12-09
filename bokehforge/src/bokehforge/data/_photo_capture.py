"""Reconstruct an optically recapturable macro scene from pinned photographs."""

from random import Random

import bpy
from mathutils import Vector
import numpy as np

from _macro_camera import configure_camera, framed_depths
from _photo_scene import area


def _radiance(texture, relighting):
    material = bpy.data.materials.new("Captured appearance and diffuse reflectance")
    material.use_nodes = True
    graph = material.node_tree
    source = graph.nodes.new("ShaderNodeTexImage")
    source.image = bpy.data.images.load(texture, check_existing=True)
    source.extension = "EXTEND"
    radiance = graph.nodes.new("ShaderNodeEmission")
    graph.links.new(source.outputs["Color"], radiance.inputs["Color"])
    diffuse = graph.nodes.get("Principled BSDF")
    diffuse.inputs["Roughness"].default_value = .63
    diffuse.inputs["Specular IOR Level"].default_value = .15
    diffuse.inputs["Subsurface Weight"].default_value = .07
    diffuse.inputs["Subsurface Scale"].default_value = .00008
    graph.links.new(source.outputs["Color"], diffuse.inputs["Base Color"])
    mix = graph.nodes.new("ShaderNodeMixShader")
    mix.inputs[0].default_value = relighting
    graph.links.new(radiance.outputs[0], mix.inputs[1])
    graph.links.new(diffuse.outputs[0], mix.inputs[2])
    graph.links.new(mix.outputs[0], graph.nodes.get("Material Output").inputs["Surface"])
    return material


def _surface(scene, name, points, faces, uv, material):
    data = bpy.data.meshes.new(name)
    data.vertices.add(len(points))
    data.vertices.foreach_set("co", points.astype(np.float32).ravel())
    data.loops.add(faces.size)
    data.loops.foreach_set("vertex_index", faces.ravel())
    data.polygons.add(len(faces))
    data.polygons.foreach_set("loop_start", 4*np.arange(len(faces), dtype=np.int32))
    data.polygons.foreach_set("use_smooth", np.ones(len(faces), dtype=bool))
    data.update(calc_edges=True)
    chart = data.uv_layers.new(name="Source camera projection")
    chart.data.foreach_set("uv", uv[faces.ravel()].astype(np.float32).ravel())
    obj = bpy.data.objects.new(name, data)
    data.materials.append(material)
    scene.collection.objects.link(obj)
    return obj


def _geometry(scene, record, ranks, field, depth_scale, working):
    height, width = ranks.shape
    stride = max(2, min(height, width)//390)
    row, column = np.mgrid[0:height:stride, 0:width:stride]
    u = (column + .5)/width
    v = 1 - (row + .5)/height
    metric_height = field*height/width
    depth = working + depth_scale*(.54-ranks[row, column])
    x = (u-.5)*field*depth/working
    z = (v-.5)*metric_height*depth/working
    points = np.stack((x, depth, z), axis=-1).reshape(-1, 3)
    grid = np.arange(row.size, dtype=np.int32).reshape(row.shape)
    faces = np.stack((grid[:-1, :-1], grid[1:, :-1], grid[1:, 1:], grid[:-1, 1:]), axis=-1).reshape(-1, 4)
    uv = np.stack((u, v), axis=-1).reshape(-1, 2)
    surface = _surface(scene, "Relief reconstructed from the macro capture", points, faces, uv,
                       _radiance(record["capture_color"], .085))

    back = working + 1.60*depth_scale
    radius_x = .76*field*back/working
    radius_z = .76*metric_height*back/working
    corners = np.array([(-radius_x, back, -radius_z), (radius_x, back, -radius_z),
                        (radius_x, back, radius_z), (-radius_x, back, radius_z)])
    chart = np.array([(-.26, -.26), (1.26, -.26), (1.26, 1.26), (-.26, 1.26)])
    _surface(scene, "Distant radiance behind the relief", corners, np.array([[0, 1, 2, 3]], dtype=np.int32),
             chart, _radiance(record["capture_rear"], 0))
    return surface


def compose_photo_capture(scene, record, spec):
    """Build relief, relight it and place a new perspective camera."""
    rng = Random(f"RGB-D photograph {spec['seed']}")
    ranks = np.load(record["capture_depth"], allow_pickle=False)
    field, relative_span = record["field_width_m"], record["depth_span_ratio"]
    depth_scale = field*relative_span
    world = bpy.data.worlds.new("Ambient side fill")
    world.use_nodes = True
    background = world.node_tree.nodes.get("Background")
    background.inputs["Strength"].default_value = .33
    background.inputs["Color"].default_value = (.79, .83, .91, 1)
    scene.world = world
    data = bpy.data.cameras.new("Macro recapture lens")
    data.sensor_fit = "HORIZONTAL"
    camera = bpy.data.objects.new("Macro recapture lens", data)
    scene.collection.objects.link(camera)
    scene.camera = camera
    aspect = scene.render.resolution_x/scene.render.resolution_y
    source_aspect = ranks.shape[1]/ranks.shape[0]
    crop = rng.uniform(.946, .967)*min(1., aspect/source_aspect)
    magnification = 23.5/(1000*field*crop)
    nominal = rng.choice((5.6, 7.1, 8.0))
    distance = configure_camera(data, 84, 23.5, magnification, nominal)
    data.clip_start, data.clip_end = .0005, 5
    surface = _geometry(scene, record, ranks, field, depth_scale, distance)

    side = rng.choice((-1, 1))
    shift = rng.uniform(.036, .065)
    camera.location = (side*field*shift, -.018*depth_scale, field*rng.uniform(-.031, .030))
    target = Vector((field*rng.uniform(-.014, .014), distance, .008*field))
    camera.rotation_mode = "QUATERNION"
    camera.rotation_quaternion = (target-camera.location).to_track_quat("-Z", "Y")
    lateral = 1.9*field
    key = target + lateral*Vector((.61*side, -1.11, .96))
    area(scene, "Diffused macro strobe", key, target, lateral**2*25, 1.45*lateral, (1, .96, .92), rectangle=True)
    fill = target + lateral*Vector((-.42, -.65, .12))
    area(scene, "Reflected macro fill", fill, target, lateral**2*6, 1.35*lateral, (.88, .96, 1))

    bpy.context.view_layer.update()
    near, far = framed_depths(scene, camera, [(surface, surface.matrix_world)])
    provenance = ("id", "source", "credit", "license", "license_url", "lineage")
    return camera, {
        "subject": record["title"], "capture_mode": "fixed camera", "subject_representation": "photographic depth relief",
        "target_depth_m": [near, far], "magnification": magnification, "object_field_width_m": field*crop,
        "camera_location_m": list(camera.location), "camera_target_m": list(target),
        "physical_focal_length_mm": 84, "nominal_f_number": nominal,
        "asset_roles": {"photographic-scene": record["id"]},
        "specimen_sources": [{key: record[key] for key in provenance if key in record}],
    }
