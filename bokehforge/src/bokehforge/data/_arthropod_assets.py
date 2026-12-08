"""Import specimen geometry into the generator's metric mounting frame."""

import bmesh
import bpy
import numpy as np
from mathutils import Matrix, Vector

from _photo_scene import lit_scan_shader


EYE_ATTRIBUTE = "specimen_eye_region"


def _excluded(obj, names):
    while obj is not None:
        if obj.name in names or obj.name.rpartition(".")[0] in names:
            return True
        obj = obj.parent
    return False


def _world_points(obj, matrix, clip_below):
    if clip_below is not None:
        topology = bmesh.new()
        try:
            topology.from_mesh(obj.data)
            detached = [vertex for vertex in topology.verts if (matrix @ vertex.co).z < clip_below]
            bmesh.ops.delete(topology, geom=detached, context="VERTS")
            topology.to_mesh(obj.data)
        finally:
            topology.free()

    coords = np.empty(len(obj.data.vertices) * 3, dtype=np.float32)
    obj.data.vertices.foreach_get("co", coords)
    world = np.asarray(matrix)
    return coords.reshape(-1, 3) @ world[:3, :3].T + world[:3, 3]


def _positive(vector, preference):
    alignment = vector @ preference
    if abs(alignment) < .10:
        alignment = vector[np.argmax(np.abs(vector))]
    return vector if alignment >= 0 else -vector


def _mount_frame(points, mount):
    centered = points - points.mean(axis=0)
    _, axes = np.linalg.eigh(centered.T @ centered)
    up = np.asarray(mount.get("up_axis", _positive(axes[:, 0], (0, 0, 1))), dtype=float)
    up /= np.linalg.norm(up)
    forward = np.asarray(mount.get("forward_axis", _positive(axes[:, 2], (1, 0, 0))), dtype=float)
    forward -= (forward @ up) * up
    if np.linalg.norm(forward) < 1e-8:
        forward = axes[:, 1] - (axes[:, 1] @ up) * up
    forward /= np.linalg.norm(forward)
    return np.stack((forward, np.cross(up, forward), up))


def _metric_scale(record, extent):
    if "units_m" in record:
        scale = float(record["units_m"])
    else:
        nominal = record["extent_m"]
        scale = (sum(nominal) / len(nominal) if isinstance(nominal, (list, tuple)) else nominal) / extent
    if not np.isfinite(scale) or scale <= 0:
        raise ValueError(f"Invalid physical scale for {record['id']}")
    return scale


def _tag_eyes(objects, points, region):
    lower, upper = np.asarray(region, dtype=float)
    distance = np.minimum(points - lower, upper - points).min(axis=1)
    weights = np.clip(distance / .00018, 0, 1).astype(np.float32)
    offset = 0
    for obj in objects:
        count = len(obj.data.vertices)
        mask = obj.data.attributes.new(EYE_ATTRIBUTE, "FLOAT", "POINT")
        mask.data.foreach_set("value", weights[offset:offset + count])
        offset += count


def _eye_finish(graph, shader, eye):
    """Give an annotated eye region a tighter highlight through the native atlas."""
    base = shader.inputs["Base Color"]
    roughness = shader.inputs["Roughness"]
    if not base.is_linked or roughness.is_linked:
        return
    region = graph.nodes.new("ShaderNodeAttribute")
    region.attribute_name = EYE_ATTRIBUTE
    gray = graph.nodes.new("ShaderNodeRGBToBW")
    graph.links.new(base.links[0].from_socket, gray.inputs["Color"])
    pigment = graph.nodes.new("ShaderNodeMapRange")
    pigment.inputs["From Min"].default_value = .085
    pigment.inputs["From Max"].default_value = .21
    pigment.inputs["To Min"].default_value = 1
    pigment.inputs["To Max"].default_value = 0
    graph.links.new(gray.outputs[0], pigment.inputs["Value"])
    eye_mask = graph.nodes.new("ShaderNodeMath")
    eye_mask.operation = "MULTIPLY"
    graph.links.new(pigment.outputs["Result"], eye_mask.inputs[0])
    graph.links.new(region.outputs["Fac"], eye_mask.inputs[1])
    finish = graph.nodes.new("ShaderNodeMapRange")
    finish.inputs["To Min"].default_value = eye["surround_roughness"]
    finish.inputs["To Max"].default_value = eye["roughness"]
    graph.links.new(eye_mask.outputs[0], finish.inputs["Value"])
    graph.links.new(finish.outputs["Result"], roughness)


def _light_scans(objects, eye):
    materials = {slot.material for obj in objects for slot in obj.material_slots if slot.material}
    for material in materials:
        graph = material.node_tree
        if graph is None:
            continue
        shader = next((node for node in graph.nodes if node.type == "BSDF_PRINCIPLED"), None)
        if shader is None:
            shader = lit_scan_shader(graph)
        if eye and shader is not None:
            _eye_finish(graph, shader, eye)


def import_insect(scene, record):
    """Return meshes, exact metric world bounds and aim for one mounted specimen.

    The mount rests at Z=0 and its horizontal bounds are centered on the stage.
    Source-frame axes can be authored for a specimen. The automatic frame uses
    the principal span as X and the thin axis as Z.
    """
    before = set(bpy.data.objects)
    mount = record.get("mount", {})
    try:
        with bpy.context.temp_override(scene=scene, view_layer=scene.view_layers[0]):
            filepath = record["asset"]
            if record["format"] == "glb":
                bpy.ops.import_scene.gltf(filepath=filepath)
            elif record["format"] == "obj":
                bpy.ops.wm.obj_import(filepath=filepath, forward_axis="Y", up_axis="Z")
            else:
                raise ValueError(f"Unsupported arthropod mesh format {record['format']}")
            bpy.context.view_layer.update()

        imported = set(bpy.data.objects) - before
        excluded = set(mount.get("exclude_subtrees", ()))
        meshes = sorted((obj for obj in imported if obj.type == "MESH" and obj.data.polygons
                         and not _excluded(obj, excluded)), key=lambda obj: obj.name)
        if not meshes:
            raise ValueError(f"Arthropod asset {record['id']} contains no usable surface")

        matrices = [mesh.matrix_world.copy() for mesh in meshes]
        points = np.concatenate([_world_points(mesh, matrix, mount.get("clip_below_z"))
                                 for mesh, matrix in zip(meshes, matrices, strict=True)])
        if len(points) < 3 or not np.isfinite(points).all():
            raise ValueError(f"Arthropod asset {record['id']} contains invalid mesh coordinates")
        basis = _mount_frame(points, mount)
        mounted = points @ basis.T
        lower, upper = mounted.min(axis=0), mounted.max(axis=0)
        span = upper - lower
        extent = span.max()
        if not extent > 0:
            raise ValueError(f"Arthropod asset {record['id']} has zero extent")
        scale = _metric_scale(record, extent)
        origin = (lower + upper) / 2
        origin[2] = lower[2]
        transform = Matrix(basis.tolist()).to_4x4()
        transform.translation = -Vector(origin)
        transform = Matrix.Scale(scale, 4) @ transform
        for mesh, matrix in zip(meshes, matrices, strict=True):
            mesh.parent = None
            mesh.matrix_world = transform @ matrix
        for obj in imported - set(meshes):
            bpy.data.objects.remove(obj, do_unlink=True)
        eye = mount.get("eye_finish")
        if eye:
            _tag_eyes(meshes, (mounted - origin) * scale, eye["bounds_m"])
        _light_scans(meshes, eye)
    except Exception:
        for obj in set(bpy.data.objects) - before:
            bpy.data.objects.remove(obj, do_unlink=True)
        raise

    # Keep the focus aim inside the body region when legs reach far past it.
    center = np.clip(mounted.mean(axis=0), lower + .32 * span, lower + .68 * span)
    return (tuple(meshes), Vector((lower - origin) * scale), Vector((upper - origin) * scale),
            Vector((center - origin) * scale))
