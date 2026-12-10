"""Deterministic surface sampling and relightable Gaussian asset I/O for Blender."""

from contextlib import contextmanager
from dataclasses import dataclass
from hashlib import file_digest
from math import sqrt
from pathlib import Path
import json
import shutil
import struct
from tempfile import TemporaryDirectory

import bpy
from mathutils import Matrix, Vector
import numpy as np


SH_DC = 0.28209479177387814
MATERIAL_FORMAT = "bokehforge-surface-splats-v1"
MIN_COUNT = 1000
MAX_COUNT = 4_000_000


def digest(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def unit(v):
    return v / np.maximum(np.linalg.norm(v, axis=-1, keepdims=True), 1e-20)


def srgb_to_linear(v):
    return np.where(v <= .04045, v / 12.92, ((v + .055) / 1.055) ** 2.4)


def linear_to_srgb(v):
    v = np.clip(v, 0, 1)
    return np.where(v <= .0031308, v * 12.92, 1.055 * v ** (1 / 2.4) - .055)


def bulk(records, field, width=1, dtype=np.float32):
    values = np.empty((len(records), width), dtype=dtype)
    records.foreach_get(field, values.ravel())
    return values if width > 1 else values[:, 0]


def point_transform(matrix, points):
    return points @ np.asarray(matrix.to_3x3(), dtype=np.float32).T + np.asarray(matrix.translation)


@contextmanager
def source_for_import(path):
    """Approximate deprecated self-contained GLB diffuse/gloss materials on import."""
    if path.suffix.lower() != ".glb":
        yield path
        return
    legacy = "KHR_materials_pbrSpecularGlossiness"
    with path.open("rb") as stream:
        magic, version, length = struct.unpack("<4sII", stream.read(12))
        size, kind = struct.unpack("<I4s", stream.read(8))
        if magic != b"glTF" or version != 2 or kind != b"JSON" or size > 16 * 1024**2:
            raise ValueError(f"Expected a GLB 2.0 JSON header in {path}")
        gltf = json.loads(stream.read(size))
        if legacy not in gltf.get("extensionsUsed", ()):
            yield path
            return
        if any("uri" in member for key in ("buffers", "images") for member in gltf.get(key, ())):
            raise ValueError("Deprecated specular/gloss conversion requires an embedded GLB")
        for mat in gltf.get("materials", ()):
            spec = mat.get("extensions", {}).pop(legacy, None)
            if spec is None:
                continue
            pbr = mat.setdefault("pbrMetallicRoughness", {})
            pbr.update(baseColorFactor=spec.get("diffuseFactor", [1, 1, 1, 1]), metallicFactor=0,
                       roughnessFactor=1 - spec.get("glossinessFactor", 1))
            if "diffuseTexture" in spec:
                pbr["baseColorTexture"] = spec["diffuseTexture"]
        for key in ("extensionsUsed", "extensionsRequired"):
            if legacy in gltf.get(key, ()):
                gltf[key].remove(legacy)
        raw = json.dumps(gltf, separators=(",", ":"), ensure_ascii=True).encode("ascii")
        raw += b" " * (-len(raw) % 4)
        with TemporaryDirectory(prefix="macro-splat-glb-") as directory:
            prepared = Path(directory) / path.name
            with prepared.open("wb") as target:
                target.write(struct.pack("<4sIII4s", magic, version, length - size + len(raw), len(raw), kind))
                target.write(raw)
                shutil.copyfileobj(stream, target)
            yield prepared


def import_mesh(path, extent, rotation, *, subdivisions=0):
    before = set(bpy.data.objects)
    if path.suffix.lower() == ".obj":
        bpy.ops.wm.obj_import(filepath=str(path), forward_axis="Y", up_axis="Z")
    else:
        with source_for_import(path) as model:
            bpy.ops.import_scene.gltf(filepath=str(model), import_pack_images=model.suffix.lower() == ".glb")
    objects = sorted((o for o in set(bpy.data.objects) - before if o.type == "MESH"), key=lambda o: o.name)
    if not objects:
        raise ValueError(f"No mesh primitives in {path}")
    if subdivisions:
        for obj in objects:
            bpy.context.view_layer.objects.active = obj
            modifier = obj.modifiers.new("Continuous substrate", "SUBSURF")
            modifier.levels = subdivisions
            modifier.uv_smooth = "PRESERVE_BOUNDARIES"
            bpy.ops.object.modifier_apply(modifier=modifier.name)
    # Remove inherited transforms before applying one common metric placement.
    rotation = Matrix.Rotation(rotation[2], 4, "Z") @ Matrix.Rotation(rotation[1], 4, "Y") @ Matrix.Rotation(rotation[0], 4, "X")
    matrices = [rotation @ obj.matrix_world.copy() for obj in objects]
    pts = [point_transform(t, bulk(o.data.vertices, "co", 3)) for o, t in zip(objects, matrices)]
    lo = np.min([p.min(axis=0) for p in pts], axis=0)
    hi = np.max([p.max(axis=0) for p in pts], axis=0)
    span = float(max(hi - lo))
    if not np.isfinite(span) or span <= 0 or not (0.0005 <= extent <= .5):
        raise ValueError("Expected a finite, non-empty macro subject between 0.5 and 500 mm")
    origin = (lo + hi) / 2
    origin[2] = lo[2]
    placement = Matrix.Scale(extent / span, 4) @ Matrix.Translation(-Vector(origin))
    for obj, matrix in zip(objects, matrices):
        obj.parent = None
        obj.matrix_world = placement @ matrix
    bpy.context.view_layer.update()
    return objects, (hi - lo) * extent / span, placement @ rotation


@dataclass
class Surface:
    points: np.ndarray
    normal: np.ndarray
    tangent: np.ndarray
    handedness: np.ndarray
    uv: np.ndarray
    area: np.ndarray
    material_index: np.ndarray
    membrane: np.ndarray
    materials: list


def extract_surface(objects):
    chunks = []
    materials = []
    for obj in objects:
        mesh = obj.data
        mesh.calc_loop_triangles()
        corner = bulk(mesh.loop_triangles, "loops", 3, np.int32)
        vertex = bulk(mesh.loop_triangles, "vertices", 3, np.int32)
        points = point_transform(obj.matrix_world, bulk(mesh.vertices, "co", 3))[vertex]
        edge1, edge2 = points[:, 1] - points[:, 0], points[:, 2] - points[:, 0]
        cross = np.cross(edge1, edge2)
        area = np.linalg.norm(cross, axis=1) * .5
        transform = obj.matrix_world.to_3x3()
        normal = unit(bulk(mesh.corner_normals, "vector", 3) @ np.asarray(transform.inverted().transposed()).T)[corner]
        layer = mesh.uv_layers.active
        if layer is None:
            uv = np.zeros((*corner.shape, 2), dtype=np.float32)
            tangent = np.broadcast_to(unit(edge1)[:, None, :], normal.shape)
            handedness = np.ones(corner.shape, dtype=np.float32)
        else:
            uv = bulk(layer.uv, "vector", 2)[corner]
            mesh.calc_tangents(uvmap=layer.name)
            tangent = unit(bulk(mesh.loops, "tangent", 3) @ np.asarray(transform).T)[corner]
            handedness = bulk(mesh.loops, "bitangent_sign")[corner] * np.sign(transform.determinant())
            mesh.free_tangents()
        remap = []
        for mat in list(mesh.materials) or [None]:
            if mat not in materials:
                materials.append(mat)
            remap.append(materials.index(mat))
        material_index = np.asarray(remap)[bulk(mesh.loop_triangles, "material_index", dtype=np.int32)]
        wing_attr = mesh.attributes.get("specimen_wing_membrane")
        membrane = (bulk(wing_attr.data, "value")[vertex] if wing_attr is not None
                    else np.zeros(vertex.shape, dtype=np.float32))
        valid = area > 1e-18
        chunks.append([a[valid] for a in (points, normal, tangent, handedness, uv, area, material_index, membrane)])
    if not chunks or not sum(len(part[0]) for part in chunks):
        raise ValueError("No non-degenerate surface triangles")
    return Surface(*(np.concatenate(parts) for parts in zip(*chunks)), materials)


def image_data(image, cache):
    if image not in cache:
        w, h = image.size
        if w < 1 or h < 1 or w * h > 8192**2:
            raise ValueError(f"Invalid or oversized texture {image.name}")
        array = np.empty((h, w, 4), dtype=np.float32)
        image.pixels.foreach_get(array.ravel())
        if not image.is_float and image.colorspace_settings.name == "sRGB":
            array[..., :3] = srgb_to_linear(array[..., :3])
        cache[image] = array
    return cache[image]


def texture(node, uv, cache):
    pixels = image_data(node.image, cache)
    h, w = pixels.shape[:2]
    coords = uv * (w, h) - .5
    xy = np.floor(coords).astype(np.int64)
    fx, fy = (coords - xy).T[:, :, None]
    x0, y0 = xy.T
    x1, y1 = x0 + 1, y0 + 1
    if node.extension == "EXTEND":
        x0, x1 = np.clip(x0, 0, w - 1), np.clip(x1, 0, w - 1)
        y0, y1 = np.clip(y0, 0, h - 1), np.clip(y1, 0, h - 1)
    else:
        x0, x1, y0, y1 = x0 % w, x1 % w, y0 % h, y1 % h
    low = pixels[y0, x0] * (1 - fx) + pixels[y0, x1] * fx
    high = pixels[y1, x0] * (1 - fx) + pixels[y1, x1] * fx
    return low * (1 - fy) + high * fy


def image_node(socket):
    return socket.links[0].from_node if socket.is_linked else None


def read_input(socket, uv, cache):
    """Evaluate the scalar and image paths produced by the glTF/OBJ importers."""
    node = image_node(socket)
    if node is None:
        return np.asarray(socket.default_value)
    source = socket.links[0].from_socket
    if node.type == "TEX_IMAGE" and node.image is not None:
        if image_node(node.inputs["Vector"]) is not None:
            vector_source = image_node(node.inputs["Vector"])
            if vector_source.type not in {"UVMAP", "TEX_COORD"}:
                raise ValueError(f"Texture coordinate node {vector_source.type} needs a bake")
        rgba = texture(node, uv, cache)
        return rgba[:, 3] if source.name == "Alpha" else rgba
    if node.type in {"SEPARATE_COLOR", "SEPRGB"}:
        rgba = read_input(node.inputs[0], uv, cache)
        return rgba[..., {"Red": 0, "Green": 1, "Blue": 2, "R": 0, "G": 1, "B": 2}[source.name]]
    if node.type == "MATH" and node.operation in {"MULTIPLY", "MAXIMUM"}:
        a, b = (read_input(pin, uv, cache) for pin in node.inputs[:2])
        return a * b if node.operation == "MULTIPLY" else np.maximum(a, b)
    if node.type == "MIX" and node.data_type == "RGBA" and node.blend_type == "MULTIPLY":
        a, b = (read_input(pin, uv, cache) for pin in node.inputs[6:8])
        weight = float(node.inputs[0].default_value)
        return a * (1 - weight + weight * b)
    if node.type == "MIX_RGB" and node.blend_type == "MULTIPLY":
        a, b = (read_input(pin, uv, cache) for pin in node.inputs[1:3])
        weight = float(node.inputs[0].default_value)
        return a * (1 - weight + weight * b)
    raise ValueError(f"Material input {socket.name} uses {node.type}. Bake it to PBR textures first.")


def material_samples(material, uv, normal, tangent, handedness, cache):
    base = np.full((len(uv), 3), .5, dtype=np.float32)
    roughness = np.full(len(uv), .55, dtype=np.float32)
    metallic = np.zeros(len(uv), dtype=np.float32)
    alpha = np.ones(len(uv), dtype=np.float32)
    specular = np.full(len(uv), .5, dtype=np.float32)
    if material is None or not material.use_nodes:
        return base, normal, roughness, metallic, alpha, specular
    nodes = material.node_tree.nodes
    bsdf = next((n for n in nodes if n.type == "BSDF_PRINCIPLED"), None)
    if bsdf is None:
        emissive = next((n for n in nodes if n.type == "EMISSION"), None)
        if emissive is None:
            raise ValueError(f"Material {material.name} needs a Principled or emissive color source")
        base[:] = read_input(emissive.inputs["Color"], uv, cache)[..., :3]
        return base, normal, roughness, metallic, alpha, specular
    base[:] = read_input(bsdf.inputs["Base Color"], uv, cache)[..., :3]
    roughness[:] = read_input(bsdf.inputs["Roughness"], uv, cache)
    metallic[:] = read_input(bsdf.inputs["Metallic"], uv, cache)
    spec = bsdf.inputs["Specular IOR Level"]
    if not spec.is_linked:
        specular[:] = float(spec.default_value)
    if bsdf.inputs["Alpha"].is_linked:
        alpha[:] = read_input(bsdf.inputs["Alpha"], uv, cache)
    node = image_node(bsdf.inputs["Normal"])
    if node is not None:
        if node.type != "NORMAL_MAP" or node.space != "TANGENT":
            raise ValueError(f"Material {material.name} needs a tangent-space normal map")
        mapped = read_input(node.inputs["Color"], uv, cache)[..., :3] * 2 - 1
        strength = float(node.inputs["Strength"].default_value)
        bitangent = np.cross(normal, tangent) * np.sign(handedness)[:, None]
        normal = unit(normal * np.maximum(mapped[..., 2:3], .001)
                      + strength * (tangent * mapped[..., :1] + bitangent * mapped[..., 1:2]))
    return base, normal, roughness, metallic, alpha, specular


def sample_positions(surface, count, rng, sampler):
    if sampler == "random":
        cdf = np.cumsum(surface.area, dtype=np.float64)
        ids = np.searchsorted(cdf, rng.random(count) * cdf[-1])
        u, v = rng.random((2, count))
    else:
        # Sort faces in spatial order before systematically drawing their mass.
        face = surface.points.mean(axis=1)
        low = face.min(axis=0)
        grid = ((face - low) / max(np.ptp(face, axis=0).max(), 1e-20) * 1023).astype(np.uint32)
        key = np.zeros(len(face), dtype=np.uint32)
        for bit in range(10):
            for axis in range(3):
                key |= ((grid[:, axis] >> bit) & 1) << (3 * bit + axis)
        order = np.argsort(key, kind="stable")
        cdf = np.cumsum(surface.area[order], dtype=np.float64)
        ids = order[np.searchsorted(cdf, (np.arange(count) + rng.random()) * cdf[-1] / count)]
        starts = np.flatnonzero(np.r_[True, ids[1:] != ids[:-1]])
        per_face = np.diff(np.r_[starts, count])
        k = np.arange(count) - np.repeat(starts, per_face) + 1
        shift = np.repeat(rng.random((len(starts), 2)), per_face, axis=0)
        # R2 low-discrepancy samples with an independent per-face shift.
        u, v = ((shift + k[:, None] * (.7548776662466927, .5698402909980532)) % 1).T
    r = np.sqrt(u)
    return ids, np.column_stack((1 - r, r * (1 - v), r * v)).astype(np.float32)


def samples(surface, count, seed, footprint, thickness, sampler="random", *, affine=False, kernel="smooth"):
    rng = np.random.default_rng(seed)
    ids, bary = sample_positions(surface, count, rng, sampler)
    def interpolate(values):
        return np.einsum("ij,ij...->i...", bary, values[ids])

    points = interpolate(surface.points)
    normal = unit(interpolate(surface.normal))
    tangent = interpolate(surface.tangent)
    tangent = unit(tangent - (normal * tangent).sum(axis=1, keepdims=True) * normal)
    bad_tangent = np.linalg.norm(tangent, axis=1) < .1
    tangent[bad_tangent] = stable_tangent(normal[bad_tangent])
    handedness = interpolate(surface.handedness)
    uv = interpolate(surface.uv)
    base = np.empty_like(points)
    shading = np.empty_like(normal)
    roughness, metallic, alpha, specular = (np.empty(count, dtype=np.float32) for _ in range(4))
    mat = surface.material_index[ids]
    for slot in np.unique(mat):
        mask = mat == slot
        material = material_samples(surface.materials[slot], uv[mask], normal[mask], tangent[mask], handedness[mask], {})
        base[mask], shading[mask], roughness[mask], metallic[mask], alpha[mask], specular[mask] = material
    if surface.membrane.any():
        membrane = np.clip(interpolate(surface.membrane), 0, 1)
        # Overlapping thin sheets need lower opacity per Gaussian than the wing as a whole.
        alpha *= 1 - .89 * membrane
        roughness += (.24 - roughness) * membrane
    sigma = sqrt(float(surface.area.sum(dtype=np.float64)) / count) * footprint
    keep = alpha > .04
    if not keep.any():
        raise ValueError("The surface samples are fully transparent")
    arrays = dict(point=points, normal=normal, shading=shading, base=base,
                  roughness=np.clip(roughness, .03, 1), metallic=np.clip(metallic, 0, 1),
                  opacity=np.clip(alpha * .96, .004, .995), specular=specular)
    if affine or kernel == "face":
        edge_a = surface.points[:, 1] - surface.points[:, 0]
        edge_b = surface.points[:, 2] - surface.points[:, 0]
        face_normal = unit(np.cross(edge_a, edge_b))
    if kernel == "face":
        selected = face_normal[ids]
        arrays["normal"] = selected * np.where((selected * normal).sum(axis=1, keepdims=True) < 0, -1, 1)
    if affine:
        dual_a = np.cross(edge_b, face_normal) / (2 * surface.area[:, None])
        dual_b = np.cross(face_normal, edge_a) / (2 * surface.area[:, None])
        uv_a = surface.uv[:, 1] - surface.uv[:, 0]
        uv_b = surface.uv[:, 2] - surface.uv[:, 0]
        jac = uv_a[..., None] * dual_a[:, None, :] + uv_b[..., None] * dual_b[:, None, :]
        # A single Gaussian reconstructs local UV as an affine function of its hit point.
        arrays.update(uv=np.column_stack((uv, np.zeros(len(uv)))), du=jac[ids, 0], dv=jac[ids, 1],
                      tangent=tangent, bitangent=np.cross(normal, tangent) * np.sign(handedness)[:, None],
                      carrier_normal=normal)
    arrays = {name: value[keep] for name, value in arrays.items()}
    arrays["scale"] = np.broadcast_to([sigma, sigma, sigma * thickness], (keep.sum(), 3)).copy()
    arrays["quat"] = z_to_normal(arrays["normal"])
    return arrays


def stable_tangent(normals):
    axis = np.eye(3, dtype=np.float32)[np.argmin(np.abs(normals), axis=1)]
    return unit(np.cross(axis, normals))


def z_to_normal(normal):
    # Shortest rotation from +Z, with a deterministic 180-degree case.
    q = np.column_stack((1 + normal[:, 2], -normal[:, 1], normal[:, 0], np.zeros(len(normal))))
    q[q[:, 0] < 1e-7] = (0, 1, 0, 0)
    return unit(q)


def export_splats(out, arrays):
    count = len(arrays["point"])
    fields = ("x", "y", "z", "nx", "ny", "nz", *(f"f_dc_{i}" for i in range(3)), "opacity",
              *(f"scale_{i}" for i in range(3)), *(f"rot_{i}" for i in range(4)))
    rows = np.column_stack((arrays["point"], arrays["normal"], (linear_to_srgb(arrays["base"]) - .5) / SH_DC,
                            np.log(arrays["opacity"] / (1 - arrays["opacity"])),
                            np.log(arrays["scale"]), arrays["quat"])).astype("<f4")
    if not np.all(np.isfinite(rows)):
        raise ValueError("Splat export contains non-finite values")
    ply = out / "asset.ply"
    header = ["ply", "format binary_little_endian 1.0", "comment BokehForge surface splats in metres, Z up",
              f"element vertex {count}", *(f"property float {name}" for name in fields), "end_header", ""]
    with ply.open("wb") as stream:
        stream.write("\n".join(header).encode("ascii"))
        rows.tofile(stream)
    material_path = out / "surface.npz"
    extra = {}
    if "uv" in arrays:
        extra = {name: arrays[name].astype("<f4") for name in ("uv", "du", "dv", "tangent", "bitangent")}
        extra["carrier_normal"] = arrays["carrier_normal"].astype("<f4")
    np.savez_compressed(material_path, point=arrays["point"].astype("<f4"),
                        base=arrays["base"].astype("<f2"), normal=arrays["shading"].astype("<f2"),
                        roughness=arrays["roughness"].astype("<f2"), metallic=arrays["metallic"].astype("<f2"),
                        specular=arrays["specular"].astype("<f2"),
                        **extra)
    return {"ply_sha256": digest(ply), "surface_sha256": digest(material_path), "splat_count": count}


def read_splats(path):
    bpy.ops.wm.ply_import(filepath=str(path), forward_axis="Y", up_axis="Z")
    obj = bpy.context.object
    if obj is None or obj.type != "POINTCLOUD" or obj.data.type != "GAUSSIAN_SPLAT":
        raise ValueError(f"Expected Blender 5.3 Gaussian PLY import for {path}")
    return obj


def materialize(obj, bundle, *, mesh_visibility=False, source_material=None):
    """Bind the material sidecar in Gaussian PLY vertex order."""
    info = json.loads((bundle / "manifest.json").read_text())
    if (info["format"] != MATERIAL_FORMAT or digest(bundle / "asset.ply") != info["ply_sha256"]
            or digest(bundle / "surface.npz") != info["surface_sha256"]):
        raise ValueError("The Gaussian PLY and material sidecar must belong to the same bundle")
    return assign_material(obj, bundle / "surface.npz", mesh_visibility=mesh_visibility,
                           source_material=source_material)


def assign_material(obj, path, *, mesh_visibility=False, source_material=None):
    cloud = obj.data
    points = bulk(cloud.attributes["position"].data, "vector", 3)
    with np.load(path, allow_pickle=False) as data:
        if data["point"].shape != points.shape or not np.array_equal(data["point"], points):
            raise ValueError("Material rows do not match the imported PLY vertex order")
        if source_material is None:
            for key, kind, field in (("base", "FLOAT_COLOR", "color"),
                                     ("normal", "FLOAT_VECTOR", "vector"),
                                     ("roughness", "FLOAT", "value"),
                                     ("metallic", "FLOAT", "value")):
                values = data[key].astype(np.float32)
                if key == "base":
                    values = np.column_stack((values, np.ones(len(points), dtype=np.float32)))
                set_attribute(cloud, key, kind, field, values)
            if "specular" in data:
                set_attribute(cloud, "specular", "FLOAT", "value", data["specular"])
        else:
            for key in ("point", "uv", "du", "dv", "tangent", "bitangent", "carrier_normal"):
                set_attribute(cloud, key, "FLOAT_VECTOR", "vector", data[key])
    if source_material is not None:
        mat = affine_material(source_material)
        cloud.materials.clear()
        cloud.materials.append(mat)
        obj.visible_shadow = not mesh_visibility
        return mat
    mat = bpy.data.materials.new("Macro splat surface")
    mat.use_nodes = True
    nodes = mat.node_tree.nodes
    link = mat.node_tree.links.new
    bsdf = nodes.get("Principled BSDF")
    for name, output, target in (("base", "Color", "Base Color"), ("roughness", "Fac", "Roughness"),
                                 ("metallic", "Fac", "Metallic")):
        attr = nodes.new("ShaderNodeAttribute")
        attr.attribute_name = "bf_" + name
        link(attr.outputs[output], bsdf.inputs[target])
    if "bf_specular" in cloud.attributes:
        attr = nodes.new("ShaderNodeAttribute")
        attr.attribute_name = "bf_specular"
        link(attr.outputs["Fac"], bsdf.inputs["Specular IOR Level"])
    attr = nodes.new("ShaderNodeAttribute")
    attr.attribute_name = "bf_normal"
    transform = nodes.new("ShaderNodeVectorTransform")
    transform.vector_type = "NORMAL"
    transform.convert_from = "OBJECT"
    transform.convert_to = "WORLD"
    link(attr.outputs["Vector"], transform.inputs["Vector"])
    link(transform.outputs["Vector"], bsdf.inputs["Normal"])
    cloud.materials.clear()
    cloud.materials.append(mat)
    obj.visible_shadow = not mesh_visibility
    return mat


def set_attribute(cloud, key, kind, field, values):
    name = "bf_" + key
    attr = cloud.attributes.get(name) or cloud.attributes.new(name, kind, "POINT")
    attr.data.foreach_set(field, np.ascontiguousarray(values, dtype=np.float32).ravel())


def affine_material(source):
    """Keep a continuous UV texture inside each Gaussian's tangent patch."""
    material = source.copy()
    material.name = "Macro splat with affine UV reconstruction"
    nodes = material.node_tree.nodes
    link = material.node_tree.links.new

    def attr(name):
        node = nodes.new("ShaderNodeAttribute")
        node.attribute_name = "bf_" + name
        return node.outputs["Vector"]

    def vm(operation, left, right):
        node = nodes.new("ShaderNodeVectorMath")
        node.operation = operation
        link(left, node.inputs[0])
        link(right, node.inputs["Scale"] if operation == "SCALE" else node.inputs[1])
        return node.outputs["Value" if operation == "DOT_PRODUCT" else "Vector"]

    origin = nodes.new("ShaderNodeNewGeometry")
    local = nodes.new("ShaderNodeVectorTransform")
    local.vector_type = "POINT"
    local.convert_from = "WORLD"
    local.convert_to = "OBJECT"
    link(origin.outputs["Position"], local.inputs["Vector"])
    delta = vm("SUBTRACT", local.outputs["Vector"], attr("point"))
    uv = nodes.new("ShaderNodeCombineXYZ")
    link(vm("DOT_PRODUCT", delta, attr("du")), uv.inputs["X"])
    link(vm("DOT_PRODUCT", delta, attr("dv")), uv.inputs["Y"])
    reconstructed = vm("ADD", attr("uv"), uv.outputs["Vector"])
    bsdf = next(node for node in nodes if node.type == "BSDF_PRINCIPLED")
    for node in list(nodes):
        if node.type == "TEX_IMAGE":
            link(reconstructed, node.inputs["Vector"])
    transform = nodes.new("ShaderNodeVectorTransform")
    transform.vector_type = "NORMAL"
    transform.convert_from = "OBJECT"
    transform.convert_to = "WORLD"
    normal = attr("carrier_normal")
    normal_map = image_node(bsdf.inputs["Normal"])
    if normal_map is not None:
        rgb = normal_map.inputs["Color"].links[0].from_socket
        remap = nodes.new("ShaderNodeVectorMath")
        remap.operation = "MULTIPLY_ADD"
        link(rgb, remap.inputs[0])
        remap.inputs[1].default_value = (2, 2, 2)
        remap.inputs[2].default_value = (-1, -1, -1)
        channels = nodes.new("ShaderNodeSeparateXYZ")
        link(remap.outputs["Vector"], channels.inputs[0])
        xy = vm("ADD", vm("SCALE", attr("tangent"), channels.outputs["X"]),
                vm("SCALE", attr("bitangent"), channels.outputs["Y"]))
        gain = normal_map.inputs["Strength"].default_value
        factor = nodes.new("ShaderNodeValue")
        factor.outputs[0].default_value = gain
        normal = vm("ADD", vm("SCALE", xy, factor.outputs[0]), vm("SCALE", normal, channels.outputs["Z"]))
    norm = nodes.new("ShaderNodeVectorMath")
    norm.operation = "NORMALIZE"
    link(normal, norm.inputs[0])
    link(norm.outputs["Vector"], transform.inputs["Vector"])
    link(transform.outputs["Vector"], bsdf.inputs["Normal"])
    return material
