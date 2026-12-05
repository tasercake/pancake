"""Compose photographs from scanned objects using support and clearance constraints.

This module runs in Blender's Python. All model transforms, material setup,
camera selection, and visibility tests use the Blender scene.
"""

from dataclasses import dataclass
from math import cos, pi, radians, sin
from pathlib import Path

import bpy
from mathutils import Euler, Matrix, Vector
from mathutils.noise import fractal
import numpy as np

from _macro_models import build, finish
from _scan_detail import DETAILS, add_scan_relief


@dataclass(frozen=True)
class CameraProfile:
    sensor_mm: float
    lenses_mm: tuple
    apertures: tuple
    pitches_deg: tuple
    fill: tuple
    close_focus: bool = False


CAMERAS = {
    "wide": CameraProfile(36, (20, 24, 28), (4, 5.6, 8), (5, 20), (0.36, 0.61)),
    "wide-crop": CameraProfile(23.5, (16, 18, 23), (3.5, 4, 5.6), (9, 27), (0.35, 0.61)),
    "normal": CameraProfile(36, (35, 45, 50), (2.8, 4, 5.6), (15, 38), (0.40, 0.62)),
    "crop-normal": CameraProfile(17.3, (20, 25, 30), (2.8, 4, 5.6), (19, 42), (0.38, 0.65)),
    "phone": CameraProfile(7.6, (5.2, 5.9, 6.8), (1.8, 2.2), (17, 48), (0.36, 0.54)),
    "short-tele": CameraProfile(36, (60, 70, 85), (4, 5.6, 8), (14, 38), (0.43, 0.63)),
    "crop-tele": CameraProfile(23.5, (50, 60, 70), (4, 5.6, 8), (14, 34), (0.43, 0.69)),
    "macro": CameraProfile(36, (70, 90, 105), (5.6, 8, 11), (15, 42), (0.54, 0.76)),
    "crop-macro": CameraProfile(23.5, (40, 55, 65), (5.6, 8, 11), (25, 58), (0.55, 0.81)),
    "close-focus": CameraProfile(36, (75, 90, 100), (8, 11, 13), (22, 55), (0.61, 0.82), close_focus=True),
    "close-focus-crop": CameraProfile(17.3, (45, 60, 65), (6.3, 8, 11), (20, 49), (0.62, 0.80), close_focus=True),
}
VARIANT_MODELS = {
    "anthurium_botany_01", "bark_debris_01", "calathea_orbifolia_01", "celandine_01", "dandelion_01",
    "decorative_book_set_01",
    "fern_02", "flower_empodium", "flower_gazania", "flower_heliophila", "flower_stinkkruid", "flower_ursinia",
    "food_pears_asian_01", "grass_bermuda_01", "grass_medium_01", "grass_medium_02", "moss_01", "periwinkle_plant",
    "rock_moss_set_02",
    "throw_pillows_01", "tree_small_02", "wine_bottles_01",
}
FLAT_DISPLAY_ASSETS = {"decorative_book_set_01", "magnifying_glass_01", "sweet_potato"}
FUNGI_SCANS = {"fly_agaric_scan", "porcini_scan", "woodland_mushroom_scan"}
LOW_POLY_FUNGI = {"porcini_scan", "woodland_mushroom_scan"}
UNLIT_SCANS = {"fly_agaric_scan", "hercules_beetle_scan"}
CAKES = {"carrot_cake", "strawberry_chocolate_cake"}
ELONGATED_DETAILS = {"wooden_spoon", "combination_wrench", "flathead_screwdriver"}
HAND_TOOL_CATEGORIES = tuple("Tools & Equipment/Hand Tools/" + kind for kind in (
    "Hammers & Mallets", "Pliers & Grippers", "Saws & Cutting", "Screwdrivers", "Wrenches & Spanners",
))
BOTANICAL_HEIGHTS = {
    "anthurium_botany_01": (0.20, 0.48), "calathea_orbifolia_01": (0.23, 0.57),
    "celandine_01": (0.11, 0.26), "cheiridopsis_succulent": (0.06, 0.18), "fern_02": (0.23, 0.65),
    "flower_empodium": (0.10, 0.23), "flower_gazania": (0.10, 0.25), "flower_heliophila": (0.13, 0.40),
    "flower_stinkkruid": (0.13, 0.38), "flower_ursinia": (0.13, 0.36),
}


@dataclass(frozen=True)
class Model:
    collection: object
    lower: Vector
    upper: Vector
    variant: str
    meshes: frozenset
    contacts: tuple = ()
    detail_feature: tuple[Vector, float] | None = None

    @property
    def dimensions(self):
        return self.upper - self.lower


@dataclass(frozen=True)
class Placement:
    name: str
    position: Vector
    dimensions: Vector
    radius: float
    rotation: float
    scale: float
    variant: str

    def overlaps(self, x, y, dimensions, radius, angle):
        dx, dy = x - self.position.x, y - self.position.y
        if dx**2 + dy**2 >= (radius + self.radius)**2:
            return False
        for axis in (angle, angle + pi/2, self.rotation, self.rotation + pi/2):
            separation = abs(dx * cos(axis) + dy * sin(axis))
            overlap = (abs(dimensions.x * cos(axis - angle)) + abs(dimensions.y * sin(axis - angle))
                       + abs(self.dimensions.x * cos(axis - self.rotation))
                       + abs(self.dimensions.y * sin(axis - self.rotation))) / 2
            if separation >= overlap:
                return False
        return True


def world_transform(obj):
    # Linked objects can be outside the active scene until their collection
    # is instanced. Their evaluated matrix_world is unavailable at that point.
    if obj.parent is None:
        return obj.matrix_basis
    return world_transform(obj.parent) @ obj.matrix_parent_inverse @ obj.matrix_basis


def minimum_roughness(graph, roughness, value):
    if roughness.is_linked:
        floor = graph.nodes.new("ShaderNodeMath")
        floor.operation = "MAXIMUM"
        floor.inputs[1].default_value = value
        graph.links.new(roughness.links[0].from_socket, floor.inputs[0])
        graph.links.new(floor.outputs["Value"], roughness)
    else:
        roughness.default_value = max(value, roughness.default_value)


def lit_scan_shader(graph):
    """Light an opaque, single-atlas scan using its existing mapped color."""
    emission = next((node for node in graph.nodes if node.type == "EMISSION"), None)
    output = next((node for node in graph.nodes if node.type == "OUTPUT_MATERIAL" and node.is_active_output), None)
    if emission is None or output is None:
        return None
    color = emission.inputs["Color"]
    shader = graph.nodes.new("ShaderNodeBsdfPrincipled")
    shader.inputs["Base Color"].default_value = color.default_value
    shader.inputs["Roughness"].default_value = .63
    shader.inputs["Specular IOR Level"].default_value = .30
    if color.is_linked:
        graph.links.new(color.links[0].from_socket, shader.inputs["Base Color"])
    graph.links.new(shader.outputs["BSDF"], output.inputs["Surface"])
    return shader


def refine_scan(name, meshes):
    """Keep the scan's color, while restoring its surface response in close-up."""
    if name in LOW_POLY_FUNGI:
        for obj in meshes:
            subdivision = obj.modifiers.new("Smooth scan silhouette", "SUBSURF")
            subdivision.levels = subdivision.render_levels = 2
            depsgraph = bpy.context.evaluated_depsgraph_get()
            smooth_mesh = bpy.data.meshes.new_from_object(obj.evaluated_get(depsgraph),
                                                        preserve_all_data_layers=True, depsgraph=depsgraph)
            obj.modifiers.remove(subdivision)
            obj.data = smooth_mesh
            smooth_mesh.polygons.foreach_set("use_smooth", np.ones(len(smooth_mesh.polygons), dtype=np.bool_))
    if name not in FUNGI_SCANS and name not in DETAILS and name not in {"rock_07", "flight_feather_mesh"}:
        return
    materials = {slot.material for obj in meshes for slot in obj.material_slots if slot.material}
    for material in materials:
        graph = material.node_tree
        shader = next((node for node in graph.nodes if node.type == "BSDF_PRINCIPLED"), None)
        if shader is None and name in UNLIT_SCANS:
            shader = lit_scan_shader(graph)
        if shader is None:
            continue
        if name in FUNGI_SCANS:
            minimum_roughness(graph, shader.inputs["Roughness"], .72)
        elif name in {"rock_07", "flight_feather_mesh"}:
            minimum_roughness(graph, shader.inputs["Roughness"], .60)
        if name == "flight_feather_mesh":
            shader.inputs["Specular IOR Level"].default_value = .23
        if name in FUNGI_SCANS:
            shader.inputs["Subsurface Weight"].default_value = .035
            shader.inputs["Subsurface Scale"].default_value = .0015
            noise = graph.nodes.new("ShaderNodeTexNoise")
            noise.inputs["Scale"].default_value = 4200
            noise.inputs["Detail"].default_value = 2
            position = graph.nodes.new("ShaderNodeNewGeometry")
            bump = graph.nodes.new("ShaderNodeBump")
            bump.inputs["Distance"].default_value = .00006
            bump.inputs["Strength"].default_value = .36
            normal = shader.inputs["Normal"]
            if normal.is_linked:
                graph.links.new(normal.links[0].from_socket, bump.inputs["Normal"])
            graph.links.new(position.outputs["Position"], noise.inputs["Vector"])
            graph.links.new(noise.outputs["Fac"], bump.inputs["Height"])
            graph.links.new(bump.outputs["Normal"], normal)
        add_scan_relief(name, material, shader)


class Assets:
    def __init__(self, paths):
        self.paths = paths
        self.models = {}
        self.materials = {}
        self.environments = {}
        self.relief_maps = {}

    def model(self, name, rng, fabric=None):
        if name.startswith("procedural:"):
            material = self.material(fabric) if fabric else None
            tile = self.tile(fabric) if fabric else None
            return self._model(name, build(name.split(":", 1)[1], rng, material, tile), 0)
        if name in self.models:
            return rng.choice(self.models[name])
        path = Path(self.paths[name]["asset"])
        if path.suffix == ".blend":
            with bpy.data.libraries.load(str(path), link=True) as (source, imported):
                labels = (f"{name}_LOD0", name)
                if name == "jacaranda_tree":
                    labels = (f"{name}_LOD1", *labels)
                collection_name = next((label for label in labels if label in source.collections), None)
                if collection_name is None and source.collections:
                    collection_name = min(source.collections, key=len)
                if collection_name is None:
                    imported.objects = source.objects
                else:
                    imported.collections = [collection_name]
            objects = list(imported.collections[0].all_objects) if collection_name else imported.objects
        else:
            prior = set(bpy.data.objects)
            bpy.ops.import_scene.gltf(filepath=str(path))
            bpy.context.view_layer.update()
            # The glTF importer may construct hidden bone displays alongside
            # the mesh. The scene must only instance the imported asset.
            objects = [obj for obj in bpy.context.visible_objects if obj not in prior]
        meshes = sorted((obj for obj in objects if obj.type == "MESH"), key=lambda obj: obj.name)
        if path.suffix != ".blend":
            refine_scan(name, meshes)
        variants = [objects]
        if name in VARIANT_MODELS:
            variants = [(obj,) for obj in meshes]
        elif name == "bananas":
            variants = [tuple(obj for obj in meshes if obj.name.startswith("bananas_bunch"))]
        elif name == "tea_set_01":
            variants = [tuple(obj for obj in meshes if key in obj.name) for key in ("teapot", "sugar_cup", "cup_small_01")]
        for obj in objects:
            for owner in list(obj.users_collection):
                if owner.library is None:
                    owner.objects.unlink(obj)
        self.models[name] = [self._model(name, variant, i) for i, variant in enumerate(variants) if variant]
        if not self.models[name]:
            raise ValueError(f"Model {name} has no usable variants")
        if name in {"beaded_earrings_mesh", "diamond_ring_mesh", "blue_drop_earring"}:
            for material in {slot.material for obj in meshes for slot in obj.material_slots if slot.material}:
                shader = next(node for node in material.node_tree.nodes if node.type == "BSDF_PRINCIPLED")
                if name == "beaded_earrings_mesh":
                    if material.name.startswith("blinn12"):
                        shader.inputs["Metallic"].default_value = 1
                        shader.inputs["Roughness"].default_value = .24
                    else:
                        color = shader.inputs["Base Color"]
                        color.default_value = tuple(max(.013, value * .68) for value in color.default_value[:3]) + (1,)
                        shader.inputs["Roughness"].default_value = .19
                        shader.inputs["IOR"].default_value = 1.52
                        shader.inputs["Coat Weight"].default_value = .16
                elif name == "blue_drop_earring":
                    if material.name.startswith("blinn3"):
                        shader.inputs["Base Color"].default_value = (.045, .24, .48, 1)
                        shader.inputs["Transmission Weight"].default_value = .62
                        shader.inputs["IOR"].default_value = 1.76
                        shader.inputs["Metallic"].default_value = 0
                        shader.inputs["Coat Weight"].default_value = .12
                        shader.inputs["Roughness"].default_value = .07
                    else:
                        shader.inputs["Base Color"].default_value = (.82, .62, .33, 1)
                        shader.inputs["Metallic"].default_value = 1
                        shader.inputs["Roughness"].default_value = .23
                elif "diamond" in material.name.casefold():
                    shader.inputs["Transmission Weight"].default_value = 1
                    shader.inputs["IOR"].default_value = 2.417
                    shader.inputs["Roughness"].default_value = .014
                else:
                    shader.inputs["Base Color"].default_value = (.83, .88, .91, 1)
                    shader.inputs["Metallic"].default_value = 1
                    shader.inputs["Roughness"].default_value = .22
        return rng.choice(self.models[name])

    def _model(self, name, objects, index):
        collection = bpy.data.collections.new(f"{name} variant {index}")
        meshes = frozenset(obj for obj in objects if obj.type == "MESH" and obj.data.vertices)
        entry = self.paths.get(name, {})
        orientation = (-90, 0, 0) if name == "Ukulele_01" else entry.get("rotation_deg", (0, 0, 0))
        if name in FLAT_DISPLAY_ASSETS or entry.get("category", "").startswith(HAND_TOOL_CATEGORIES):
            bounds = [world_transform(obj) @ Vector(corner) for obj in objects if obj in meshes
                      for corner in obj.bound_box]
            x, y, z = (max(v[i] for v in bounds) - min(v[i] for v in bounds) for i in range(3))
            if z > 1.25 * min(x, y):
                orientation = (90, 0, 0) if y < x else (0, 90, 0)
        rotation = Euler(tuple(map(radians, orientation))).to_matrix()
        transforms = [(obj, rotation.to_4x4() @ world_transform(obj)) for obj in objects if obj in meshes]
        vertices = [transform @ Vector(corner) for obj, transform in transforms for corner in obj.bound_box]
        if not vertices:
            raise ValueError(f"Model {name} has no mesh bounds")
        for obj in objects:
            if obj.type in {"ARMATURE", "EMPTY", "MESH", "CURVE"}:
                collection.objects.link(obj)
        if any(orientation):
            wrapper = bpy.data.collections.new(f"{name} on its side")
            instance = bpy.data.objects.new(name, None)
            instance.instance_type, instance.instance_collection = "COLLECTION", collection
            instance.rotation_euler = rotation.to_euler()
            wrapper.objects.link(instance)
            collection = wrapper
        lower = Vector(tuple(min(point[axis] for point in vertices) for axis in range(3)))
        upper = Vector(tuple(max(point[axis] for point in vertices) for axis in range(3)))
        # A rotated box may extend well below its mesh. Seat tilted subjects
        # using the real geometry, even when the source deliberately tilts it.
        extremes = []
        for obj, transform in transforms:
            row = np.asarray(transform, dtype=np.float32)[2]
            if np.count_nonzero(abs(row[:3]) > 1e-6) < 2:
                heights = [(transform @ Vector(corner)).z for corner in obj.bound_box]
            else:
                xyz = np.empty(len(obj.data.vertices) * 3, np.float32)
                obj.data.vertices.foreach_get("co", xyz)
                heights = xyz.reshape(-1, 3) @ row[:3] + row[3]
            extremes.append((min(heights), max(heights)) if isinstance(heights, list)
                            else (heights.min(), heights.max()))
        lower.z = min(pair[0] for pair in extremes)
        upper.z = max(pair[1] for pair in extremes)
        collection.instance_offset = ((lower.x + upper.x) / 2, (lower.y + upper.y) / 2, lower.z)
        category = entry.get("category", "")
        boulder = category.startswith("Nature/Rocks & Stone/") and "Boulder" in category
        needs_contacts = name in FUNGI_SCANS or name in CAKES or name.endswith("beetle_scan") or boulder
        wildflower = category.startswith("Nature/Plants/Wildflowers") or name.startswith("flower_")
        elongated = name in ELONGATED_DETAILS
        contacts, features = [], []
        if needs_contacts or wildflower or elongated:
            for obj, transform in transforms:
                xyz = np.empty(len(obj.data.vertices) * 3, np.float32)
                obj.data.vertices.foreach_get("co", xyz)
                matrix = np.asarray(transform, dtype=np.float32)
                xyz = xyz.reshape(-1, 3) @ matrix[:3, :3].T + matrix[:3, 3]
                if needs_contacts:
                    nearby = xyz[xyz[:, 2] <= lower.z + .08*(upper.z - lower.z)]
                    if nearby.size:
                        subset = nearby[np.linspace(0, len(nearby) - 1, min(96, len(nearby)), dtype=int)]
                        contacts.extend(Vector(row) - collection.instance_offset for row in subset)
                if wildflower:
                    xyz = xyz[xyz[:, 2] >= lower.z + .64*(upper.z - lower.z)]
                if (wildflower or elongated) and xyz.size:
                    features.append(xyz)
        feature = None
        if features:
            points = np.concatenate(features)
            if elongated:
                # A broad end exposes the bowl, jaw or handle. Centring the
                # full mesh would often show only an unrecognizable shaft.
                dimensions = upper - lower
                axis = int(dimensions.y > dimensions.x)
                edge = points[:, axis]
                length = np.ptp(edge)
                margin = .27 * length
                ends = (points[edge <= edge.min() + margin], points[edge >= edge.max() - margin])
                end = max(range(len(ends)), key=lambda index: np.ptp(ends[index][:, 1 - axis]))
                points = ends[end]
            low, high = np.quantile(points, (.10, .90), axis=0)
            center, extent = (low + high) / 2, float(max(high - low))
            if name == "flathead_screwdriver":
                center[axis] += (.12 if end == 0 else -.12) * length
                extent = max(extent, .20 * length)
            feature = Vector(center) - collection.instance_offset, extent
        elif name == "procedural:cloth":
            for obj, transform in transforms:
                anchor = obj.get("seam_anchor_m")
                if anchor is not None:
                    center = transform @ Vector(anchor) - collection.instance_offset
                    feature = center, min((upper - lower).xy)
                    break
        return Model(collection, lower, upper, str(index), meshes, tuple(contacts), feature)

    def tile(self, name, fallback=(.1, .1)):
        return self.paths[name].get("tile_m", fallback)

    def material(self, name):
        if name in self.materials:
            return self.materials[name]
        material = bpy.data.materials.new(name)
        material.use_nodes = True
        graph = material.node_tree
        bsdf = graph.nodes.get("Principled BSDF")
        self.surface_shader(name, graph, bsdf)
        self.materials[name] = material
        return material

    def surface_shader(self, name, graph, bsdf, coordinates=None):
        entry = self.paths[name]
        category = entry.get("category", "")
        textile = category.startswith("Textiles")
        finished_wood = category.startswith("Wood/") and not category.startswith("Wood/Bark/")
        if textile:
            bsdf.inputs["Sheen Weight"].default_value = .35
        if category.startswith("Metal"):
            bsdf.inputs["Metallic"].default_value = .8
        normal = graph.nodes.new("ShaderNodeNormalMap")
        normal.inputs["Strength"].default_value = .47 if finished_wood else (.68 if textile else .85)
        graph.links.new(normal.outputs["Normal"], bsdf.inputs["Normal"])
        for role, socket in (("color", bsdf.inputs["Base Color"]),
                             ("roughness", bsdf.inputs["Roughness"]), ("normal", normal.inputs["Color"])):
            texture = graph.nodes.new("ShaderNodeTexImage")
            texture.image = bpy.data.images.load(entry[role], check_existing=True)
            if role != "color":
                texture.image.colorspace_settings.name = "Non-Color"
            if coordinates is not None:
                graph.links.new(coordinates, texture.inputs["Vector"])
            graph.links.new(texture.outputs["Color"], socket)
        if finished_wood:
            minimum_roughness(graph, bsdf.inputs["Roughness"], .34)
        if "height" in entry:
            texture = graph.nodes.new("ShaderNodeTexImage")
            texture.image = bpy.data.images.load(entry["height"], check_existing=True)
            texture.image.colorspace_settings.name = "Non-Color"
            if coordinates is not None:
                graph.links.new(coordinates, texture.inputs["Vector"])
            bump = graph.nodes.new("ShaderNodeBump")
            bump.inputs["Distance"].default_value = .00020 if textile or finished_wood else .001
            graph.links.new(normal.outputs["Normal"], bump.inputs["Normal"])
            graph.links.new(texture.outputs["Color"], bump.inputs["Height"])
            graph.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])

    def terrain_material(self, name, foreground, scale):
        material = self.material(name).copy()
        material.name = f"{name} with {foreground} foreground"
        graph = material.node_tree
        position = graph.nodes.new("ShaderNodeNewGeometry").outputs["Position"]
        xy = graph.nodes.new("ShaderNodeVectorMath")
        xy.operation = "MULTIPLY"
        graph.links.new(position, xy.inputs[0])
        xy.inputs[1].default_value = (1, 1, 0)
        radius = graph.nodes.new("ShaderNodeVectorMath")
        radius.operation = "LENGTH"
        graph.links.new(xy.outputs["Vector"], radius.inputs[0])
        blend = graph.nodes.new("ShaderNodeMapRange")
        blend.interpolation_type = "SMOOTHERSTEP"
        blend.inputs["From Min"].default_value = 1.6 * scale
        blend.inputs["From Max"].default_value = 5.4 * scale
        graph.links.new(radius.outputs["Value"], blend.inputs["Value"])
        mapping = graph.nodes.new("ShaderNodeVectorMath")
        mapping.operation = "MULTIPLY"
        tile = self.tile(foreground)
        mapping.inputs[1].default_value = (1 / tile[0], 1 / tile[1], 0)
        graph.links.new(xy.outputs["Vector"], mapping.inputs[0])
        close = graph.nodes.new("ShaderNodeBsdfPrincipled")
        self.surface_shader(foreground, graph, close, mapping.outputs["Vector"])
        mix = graph.nodes.new("ShaderNodeMixShader")
        graph.links.new(blend.outputs["Result"], mix.inputs[0])
        graph.links.new(close.outputs[0], mix.inputs[1])
        graph.links.new(graph.nodes.get("Principled BSDF").outputs[0], mix.inputs[2])
        graph.links.new(mix.outputs[0], graph.nodes.get("Material Output").inputs["Surface"])
        return material

    def relief(self, name):
        if "height" not in self.paths[name]:
            return None
        if name not in self.relief_maps:
            image = bpy.data.images.load(self.paths[name]["height"], check_existing=True)
            image.colorspace_settings.name = "Non-Color"
            width, height = image.size
            rgba = np.empty(width * height * 4, np.float32)
            image.pixels.foreach_get(rgba)
            self.relief_maps[name] = rgba.reshape(height, width, 4)[::max(1,height//512), ::max(1,width//512), 0].copy()
        return self.relief_maps[name]

    def environment(self, name):
        if name not in self.environments:
            image = bpy.data.images.load(self.paths[name]["asset"], check_existing=True)
            width, height = image.size
            rgba = np.empty(width * height * 4, dtype=np.float32)
            image.pixels.foreach_get(rgba)
            # Sample the light probe at uniform angular spacing. Limit the
            # influence of tiny emitting pixels when estimating exposure.
            pixels = rgba.reshape(height, width, 4)[::8, ::8, :3]
            light = pixels @ np.array([0.2126, 0.7152, 0.0722], dtype=np.float32)
            mean = float(np.minimum(light, np.quantile(light, 0.99)).mean())
            self.environments[name] = image, min(8.0, 0.45 / max(0.025, mean))
        return self.environments[name]


class Layout:
    def __init__(self, scene, assets, rng, scale, style):
        self.scene, self.assets, self.rng = scene, assets, rng
        self.scale, self.space, self.stage = scale, style["space"], style["stage"]
        self.theme = style["theme"]
        self.fabric = style["fabric"]
        self.placed = []
        self.models = {}
        self.variation = rng.uniform(-20, 20)
        material = style["surface"]
        self.tile = assets.tile(material, (max(.12, scale),) * 2)
        if self.stage == "woodland":
            # The scanned bark and soil dress a small twig or patch of ground.
            # Keep texture variation visible at the size of the specimen.
            factor = min(1.0, max(.035, scale * 2.8) / max(self.tile))
            self.tile = tuple(factor * length for length in self.tile)
        relief_surface = style["foreground"] or material
        self.relief_tile = assets.tile(relief_surface, self.tile) if style["foreground"] else self.tile
        self.relief = assets.relief(relief_surface) if self.stage == "woodland" or self.space == "outdoors" else None
        self.pad = None

    def ground_relief(self, x, y):
        if self.relief is None:
            return 0.0
        rows, cols = self.relief.shape
        u, v = ((x / self.relief_tile[0]) * cols) % cols, ((y / self.relief_tile[1]) * rows) % rows
        i, j = int(u), int(v)
        a, b = u-i, v-j
        grid = self.relief
        return float((1-b)*((1-a)*grid[j, i]+a*grid[j, (i+1)%cols])
                     + b*((1-a)*grid[(j+1)%rows, i]+a*grid[(j+1)%rows, (i+1)%cols])) - .5

    def elevation(self, x, y):
        if self.space in {"outdoors", "ground"}:
            size = self.scale
            noise = fractal(Vector((x / size, y / size, self.variation)), .95, 2, 4)
            if self.stage == "woodland":
                # The visible top of the log or soil stays level around
                # the specimen. Scanned relief adds texture beyond its feet.
                strength = min(1.0, (x*x+y*y) / (size*size))
                noise += self.ground_relief(x, y)
                return size * .05 * strength * noise
            if self.space == "outdoors":
                distance = (x*x + y*y)**.5 / size
                slope = min(1, max(0, (distance - 2.2) / 4))
                hills = fractal(Vector((x / (4*size), y / (4*size), self.variation + 8)), .95, 2, 3)
                relief = self.ground_relief(x, y) * min(.055, .024 * size) * (1 - slope)
                return size * (.09 * noise + slope * .60 * hills) + relief
            return size * .07 * noise
        if self.pad is not None:
            half_x, half_y, top = self.pad
            if abs(x) < half_x and abs(y) < half_y:
                return top
        return 0

    def model(self, name):
        if name not in self.models:
            self.models[name] = self.assets.model(name, self.rng, self.fabric)
        return self.models[name]

    def place(self, name, x, y, scale, angle, *, hero=False, support=None, model=None):
        model = self.model(name) if model is None else model
        if not hero and self.space == "ground" and self.stage is None and name.startswith(("moss_", "grass_")):
            # Keep low cover below the stems, including assets exported as
            # broad clumps. The plant's width is a poor proxy for its height.
            maximum = max(.045, .57 * self.placed[0].dimensions.z)
            scale = min(scale, maximum / max(.001, model.dimensions.z))
        dimensions = model.dimensions * scale
        radius = 0.5 * Vector((dimensions.x, dimensions.y)).length
        if not hero and support is None and any(
            other.overlaps(x, y, dimensions, radius, angle)
            for other in self.placed
        ):
            return False
        if self.pad is not None and not hero:
            half_x, half_y, _ = self.pad
            on_pad = abs(x) < half_x - radius and abs(y) < half_y - radius
            beside_pad = abs(x) > half_x + radius or abs(y) > half_y + radius
            if not on_pad and not beside_pad:
                return False
        obj = bpy.data.objects.new(name, None)
        obj.instance_type = "COLLECTION"
        obj.instance_collection = model.collection
        self.scene.collection.objects.link(obj)
        obj.location = x, y, self.elevation(x, y)
        if support is not None:
            obj.location.z = support
        elif model.contacts and (self.stage == "woodland" or self.space == "outdoors"):
            rotation = Matrix.Rotation(angle, 3, "Z")
            points = [rotation @ point * scale for point in model.contacts]
            # The stem and legs can be offset from the bounding-box centre.
            # Match the actual contact patch to the relief under this pose.
            contacts = [self.elevation(x + p.x, y + p.y) - p.z for p in points]
            if self.space == "outdoors":
                obj.location.z = float(np.median(contacts)) - .12 * dimensions.z
            else:
                obj.location.z = max(contacts) - (.105 if name in FUNGI_SCANS else .035) * dimensions.z
        elif self.space in {"outdoors", "ground"} and self.stage != "woodland":
            burial = .25 * dimensions.z if name == "moss_01" else min(.13 * dimensions.z, .05 * dimensions.xy.length)
            obj.location.z -= burial
        obj.scale = (scale,) * 3
        obj.rotation_euler.z = angle
        self.placed.append(Placement(name, obj.location.copy(), dimensions, radius, angle, scale, model.variant))
        return True

    def distribute(self, props, right, front, count, *, keep_prop_scale=False):
        width = self.scale
        hero_height = self.placed[-1].dimensions.z
        pool = self.rng.sample(props, k=min(len(props), count))
        if self.space == "outdoors":
            pool.extend(self.rng.choices(props, k=count - len(pool)))
        for i, name in enumerate(pool):
            dims = self.model(name).dimensions
            multiplier = self.rng.uniform(0.83, 1.17)
            if not keep_prop_scale:
                lateral_bound = width * (1.4 if self.space == "outdoors" else 0.85)
                multiplier = min(multiplier, lateral_bound / max(dims))
            near_prop = i < 3 and (not keep_prop_scale or dims.z * multiplier < .66 * hero_height)
            for attempt in range(18):
                side = self.rng.choice((-1, 1)) * self.rng.uniform(0.25, 1.12)
                depth = self.rng.uniform(-0.70, -0.25) if near_prop and attempt < 10 else self.rng.uniform(0.28, 1.8)
                point = width * (right * side + front * depth)
                angle = self.rng.uniform(-0.65, 0.65) if self.space == "room" else self.rng.uniform(-3.14, 3.14)
                if self.place(name, point.x, point.y, multiplier, angle):
                    break

    def scatter_ground(self, color, vegetation, litter, right, front):
        """Place patches of smaller scans around the subject and behind it."""
        rng, width = self.rng, self.scale
        sand = "sand" in color or "rocky" in color
        for i in range(rng.randint(7, 12) if self.stage else rng.randint(10, 16)):
            lateral = rng.choice((-1, 1)) * rng.uniform(0.40, 1.9)
            center = width * (right * lateral + front * rng.uniform(.12 if self.stage else -.55, 3.3))
            pool = litter if sand or i % 4 == 0 else vegetation
            for _ in range(rng.randint(5, 9)):
                name = rng.choice(pool)
                extent = max(self.model(name).dimensions)
                point = center + width * Vector((rng.gauss(0, 0.29), rng.gauss(0, 0.32), 0))
                size = min(extent * rng.uniform(0.45, 1.1), width * rng.uniform(0.14, 0.43))
                self.place(name, point.x, point.y, size / extent, rng.uniform(-pi, pi))


def surface(scene, name, vertices, faces, material, tile, axes=(0, 1)):
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(vertices, [], faces)
    uv = mesh.uv_layers.new()
    spacing = (tile, tile) if isinstance(tile, (float, int)) else tile
    for loop in mesh.loops:
        point = vertices[loop.vertex_index]
        uv.data[loop.index].uv = tuple(point[axis] / scale for axis, scale in zip(axes, spacing, strict=True))
    obj = bpy.data.objects.new(name, mesh)
    scene.collection.objects.link(obj)
    mesh.materials.append(material)
    return obj


def ground(layout, material, tile):
    width = layout.scale
    if layout.space in {"outdoors", "ground"}:
        if layout.space == "outdoors":
            axis = [*range(-48, -6, 3), *[.051 * index for index in range(-102, 137)], *range(8, 64, 3)]
        else:
            step = .04 if layout.stage == "woodland" else .069
            axis = [-45, *[step * index for index in range(-75, 101)], 65]
        n = len(axis)
        vertices = [(x * width, y * width, layout.elevation(x * width, y * width)) for y in axis for x in axis]
        faces = [(j * n + i, j * n + i + 1, (j + 1) * n + i + 1, (j + 1) * n + i)
                 for j in range(n - 1) for i in range(n - 1)]
        obj = surface(layout.scene, "Textured terrain", vertices, faces, material, tile)
        obj.data.polygons.foreach_set("use_smooth", np.ones(len(faces), dtype=np.bool_))
    else:
        extent = width * 24
        surface(layout.scene, "Scanned surface", [(-extent, -extent, 0), (extent, -extent, 0),
                                                  (extent, extent, 0), (-extent, extent, 0)],
                [(0, 1, 2, 3)], material, tile)


def prepare_stage(layout):
    if layout.stage not in {"display", "workbench"}:
        return
    rng, size = layout.rng, layout.scale
    x, y, z = size * rng.uniform(.96, 1.35), size * rng.uniform(.72, 1.04), size * .034
    if layout.stage == "display":
        material = layout.assets.material(layout.fabric)
        tile = layout.assets.tile(layout.fabric)
        label = "Fabric display pad"
    else:
        material = finish("Anti-static rubber", rng.choice(((.035,.069,.052), (.063,.065,.061), (.033,.055,.068))), .69)
        graph = material.node_tree
        position = graph.nodes.new("ShaderNodeNewGeometry")
        noise = graph.nodes.new("ShaderNodeTexNoise")
        noise.inputs["Scale"].default_value = 2700
        noise.inputs["Detail"].default_value = 2
        bump = graph.nodes.new("ShaderNodeBump")
        bump.inputs["Distance"].default_value = .000035
        bump.inputs["Strength"].default_value = .36
        graph.links.new(position.outputs["Position"], noise.inputs["Vector"])
        graph.links.new(noise.outputs["Fac"], bump.inputs["Height"])
        graph.links.new(bump.outputs["Normal"], graph.nodes.get("Principled BSDF").inputs["Normal"])
        tile = (.12,.12)
        label = "Bench mat"
        z *= .25
    vertices = [(-x,-y,0), (x,-y,0), (x,y,0), (-x,y,0), (-x,-y,z), (x,-y,z), (x,y,z), (-x,y,z)]
    faces = [(3,2,1,0), (4,5,6,7), (0,1,5,4), (1,2,6,5), (2,3,7,6), (3,0,4,7)]
    obj = surface(layout.scene, label, vertices, faces, material, tile)
    bevel = obj.modifiers.new("Soft edge", "BEVEL")
    bevel.width, bevel.segments = z*.45, 6
    layout.pad = (x, y, z)


def studio_table(layout, material, yaw):
    size = max(layout.scale, .14)
    span, rear = 5.5 * size, 2.55 * size
    top = surface(layout.scene, "Studio table top", [(-span, -14*size, 0), (span, -14*size, 0),
                  (span, rear, 0), (-span, rear, 0)], [(0, 1, 2, 3)], material, layout.tile)
    top.rotation_euler.z = yaw
    thickness = top.modifiers.new("Table edge", "SOLIDIFY")
    thickness.thickness = min(.055, max(.022, .09*size))
    bevel = top.modifiers.new("Rounded tabletop edge", "BEVEL")
    bevel.width, bevel.segments = .18 * thickness.thickness, 4
    return -max(.49, .81*size)


def build_backdrop(layout, yaw, wall, studio_floor=None):
    size = max(layout.scale, .14)
    half = size * 13
    distance = size * 2.65
    if layout.space == "table" and wall:
        plaster = layout.assets.material(wall)
        obj = surface(layout.scene, "Wall behind table", [(-half, distance, 0), (half, distance, 0),
                      (half, distance, size*8), (-half, distance, size*8)], [(0, 1, 2, 3)],
                      plaster, layout.assets.tile(wall, (1, 1)), (0, 2))
    elif layout.space == "studio" and not layout.stage:
        palettes = ((.18,.19,.20), (.32,.27,.22), (.21,.24,.22), (.45,.43,.40))
        seamless = finish("Studio backdrop", palettes[int(abs(layout.variation)) % len(palettes)], .84)
        r = .82*size
        base = .002*size if studio_floor is None else studio_floor
        curve = [(distance + r*sin(t*pi/32), base + r*(1-cos(t*pi/32))) for t in range(17)]
        if studio_floor is not None:
            curve.insert(0, (-32*size, base))
        curve.append((distance+r, size*8))
        vertices = [(x, y, z) for y,z in curve for x in (-half,half)]
        faces = [(i, i+1, i+3, i+2) for i in range(0, len(vertices)-2, 2)]
        obj = surface(layout.scene, "Seamless background sweep", vertices, faces, seamless, 1)
        obj.data.polygons.foreach_set("use_smooth", np.ones(len(faces), dtype=np.bool_))
    else:
        return
    obj.rotation_euler.z = yaw


def landscape_backdrop(layout, names, yaw, right, front, coastal):
    rng = layout.rng
    if coastal:
        # Each bluff scan has a finite back and sides. Use it once as part of
        # an oblique, partially buried ridge with a clear sightline beside it.
        side = rng.choice((-1, 1))
        width = layout.scale
        for index, name in enumerate(names):
            model = layout.model(name)
            scale = min(rng.uniform(.76, 1.05), max(9.0, 6*width) / max(model.dimensions.xy))
            distance = max(width * rng.uniform(5.5, 6.8), 7.0) * (1 + .56 * index)
            point = distance * (front + side * right * rng.uniform(.37, .68))
            base = layout.elevation(point.x, point.y) - model.dimensions.z * scale * rng.uniform(.30, .48)
            layout.place(name, point.x, point.y, scale, yaw - side * rng.uniform(.28, .59), support=base, model=model)
        return
    for tier in (.85, 1.02, 1.15, 1.44, 1.72, 2.05, 2.48):
        backdrop = rng.choice(names)
        model = layout.assets.model(backdrop, rng)
        distance = max(layout.scale * 3.2, model.dimensions.x * .66, 2.1) * tier
        point = distance * (front + right*rng.uniform(-1.45, 1.45))
        layout.place(backdrop, point.x, point.y, rng.uniform(.73, 1.30), yaw + rng.uniform(-.65, .65), model=model)


def plate_cake(layout, cake, cake_scale, angle):
    plate_name = "carved_wooden_plate"
    plate = layout.model(plate_name)
    plate_scale = max(cake.dimensions.xy) * cake_scale / (.73 * max(plate.dimensions.xy))
    layout.place(plate_name, 0, 0, plate_scale, angle, hero=True)
    top = plate.dimensions.z * plate_scale
    bpy.context.view_layer.update()
    depsgraph = bpy.context.evaluated_depsgraph_get()
    rotation = Matrix.Rotation(angle, 3, "Z")
    supports = []
    # A centre ray can find the low part of a concave plate while the cake's
    # wider base still intersects its sides. Check the actual contact patch.
    for local in cake.contacts:
        point = rotation @ local * cake_scale
        hit, location, _, _, obj, _ = layout.scene.ray_cast(depsgraph, (point.x, point.y, top+.005), (0, 0, -1))
        if hit and obj.original in plate.meshes:
            supports.append(location.z - point.z)
    return max(supports, default=top) + .0003


def area(scene, name, position, target, watts, size, color, *, rectangle=False):
    light = bpy.data.lights.new(name, "AREA")
    light.energy, light.size, light.color = watts, size, color
    if rectangle:
        light.shape, light.size_y = "RECTANGLE", size * 0.64
    obj = bpy.data.objects.new(name, light)
    scene.collection.objects.link(obj)
    obj.location = position
    obj.rotation_euler = (Vector(target) - obj.location).to_track_quat("-Z", "Y").to_euler()


def room(layout, hero, wall_material, floor_material, rng):
    """Construct an enclosing room with a real opening for a window key."""
    width = max(layout.scale, 0.85)
    span = max(1.65, width * rng.uniform(1.04, 1.23) + .58)
    depth = (abs(sin(hero.rotation)) * hero.dimensions.x + abs(cos(hero.rotation)) * hero.dimensions.y) / 2
    back = depth + rng.uniform(.58, .86)
    ceiling = max(hero.dimensions.z + 0.34, rng.uniform(2.55, 3.20))
    faces = [(0, 1, 2, 3)]
    surface(layout.scene, "Room floor", [(-span, -width * 4.2, 0), (span, -width * 4.2, 0),
                                         (span, back, 0), (-span, back, 0)], faces, floor_material, layout.tile)
    surface(layout.scene, "Back wall", [(-span, back, 0), (span, back, 0),
                                         (span, back, ceiling), (-span, back, ceiling)],
            faces, wall_material, 2.0, (0, 2))
    surface(layout.scene, "Ceiling", [(-span, back, ceiling), (span, back, ceiling),
                                      (span, -width * 4.2, ceiling), (-span, -width * 4.2, ceiling)],
            faces, wall_material, 2.5)
    if layout.fabric:
        rug_x, rug_y = min(span*.74, width*1.55), width*1.1
        rug = [(-rug_x, -rug_y, .005), (rug_x, -rug_y, .005),
               (rug_x, rug_y*.68, .005), (-rug_x, rug_y*.68, .005)]
        textile = surface(layout.scene, "Woven room rug", rug, faces, layout.assets.material(layout.fabric),
                          layout.assets.tile(layout.fabric, (.7,.7)))
        textile.rotation_euler.z = .06 * sin(layout.variation)
        edge = textile.modifiers.new("Woven edge", "SOLIDIFY")
        edge.thickness = .007
        bevel = textile.modifiers.new("Rounded binding", "BEVEL")
        bevel.width, bevel.segments = .0028, 3
    # The active side depends on the window orientation chosen for this room.
    side = rng.choice((-1, 1)) * span
    left, right = -width * 3.9, back
    surface(layout.scene, "Side wall", [(-side, left, 0), (-side, right, 0),
                                       (-side, right, ceiling), (-side, left, ceiling)],
            faces, wall_material, 2.0, (1, 2))
    y0, y1 = -width * 1.45, min(width * .65, back - .25)
    sill, top = rng.uniform(0.50, 0.82), ceiling - rng.uniform(0.24, 0.42)
    for start, end, low, high in (
        (left, y0, 0, ceiling), (y1, right, 0, ceiling), (y0, y1, 0, sill), (y0, y1, top, ceiling),
    ):
        surface(layout.scene, "Window wall", [(side, start, low), (side, end, low),
                                               (side, end, high), (side, start, high)],
                faces, wall_material, 2, (1, 2))
    finish = bpy.data.materials.new("Painted trim")
    finish.diffuse_color = rng.choice(((0.62, 0.58, 0.50, 1), (0.84, 0.82, 0.74, 1), (0.28, 0.22, 0.16, 1)))
    toward_room = -side / span
    trim_x = side + 0.018 * toward_room
    height = rng.uniform(0.085, 0.13)
    surface(layout.scene, "Back skirting", [(-span, back - 0.016, 0), (span, back - 0.016, 0),
                                             (span, back - 0.016, height), (-span, back - 0.016, height)],
            faces, finish, 1, (0, 2))
    for x in (-trim_x, trim_x):
        surface(layout.scene, "Side skirting", [(x, left, 0), (x, back, 0),
                                                 (x, back, height), (x, left, height)], faces, finish, 1, (1, 2))
    rim = 0.055
    for y_low, y_high, z_low, z_high in (
        (y0 - rim, y0 + rim, sill - rim, top + rim), (y1 - rim, y1 + rim, sill - rim, top + rim),
        (y0 + rim, y1 - rim, sill - rim, sill + rim), (y0 + rim, y1 - rim, top - rim, top + rim),
        ((y0 + y1 - rim) / 2, (y0 + y1 + rim) / 2, sill + rim, top - rim),
    ):
        surface(layout.scene, "Window frame", [(trim_x, y_low, z_low), (trim_x, y_high, z_low),
                                                 (trim_x, y_high, z_high), (trim_x, y_low, z_high)],
                faces, finish, 1, (1, 2))
    aperture = (side * 0.99, (y0 + y1) / 2, (sill + top) / 2)
    area(layout.scene, "Daylight through window", aperture, (0, 0, 0.7),
         rng.uniform(240, 480) * width, min(y1 - y0, (top - sill) * 1.5),
         rng.choice(((0.83, 0.90, 1.0), (1.0, 0.89, 0.74))), rectangle=True)
    area(layout.scene, "Light bounced from the room", (0, -width*2.2, ceiling*.74), (0, 0, .77),
         26*width**2, width*1.7, (.94,.96,1), rectangle=True)
    return back


def support_top(layout, model, point, distance):
    bpy.context.view_layer.update()
    depsgraph = bpy.context.evaluated_depsgraph_get()
    hit, location, normal, _, obj, _ = layout.scene.ray_cast(depsgraph, point, (0, 0, -1), distance=distance)
    return location if hit and obj.original in model.meshes and normal.z > .7 else None


def furnish_room(layout, hero, props, details, wall_decor, back):
    """Place named furnishings relative to the seat, floor and wall."""
    rng = layout.rng
    sofa = "sofa" in hero.name
    side = rng.choice((-1, 1))
    half_span = (abs(cos(hero.rotation)) * hero.dimensions.x + abs(sin(hero.rotation)) * hero.dimensions.y) / 2
    table = rng.choice([name for name in props if name.startswith("side_table_")])
    model = layout.model(table)
    scale = min(1, .64 / model.dimensions.z)
    x = side * (half_span + model.dimensions.x * scale / 2 + rng.uniform(.10, .18))
    y = rng.uniform(-.32, -.16)
    if layout.place(table, x, y, scale, .08 * side):
        top = model.dimensions.z * scale
        point = Vector((x, y, top + .02))
        support = support_top(layout, model, point, .14)
        if support is not None:
            detail = rng.choice([name for name in details if name != "throw_pillows_01"])
            footprint = max(layout.model(detail).dimensions.xy)
            factor = min(1, .73 * scale * min(model.dimensions.xy) / footprint)
            layout.place(detail, support.x, support.y, factor, rng.uniform(-.37, .37), support=support.z)

    plant = rng.choice([name for name in props if name.startswith("potted_plant_")])
    model = layout.model(plant)
    scale = min(1.18, rng.uniform(.68, .99) / model.dimensions.z)
    x = -side * (half_span + model.dimensions.x * scale / 2 + rng.uniform(.16, .24))
    y = back - model.dimensions.y * scale / 2 - rng.uniform(.18, .26)
    layout.place(plant, x, y, scale, rng.uniform(-.25, .25))

    art, = wall_decor
    model = layout.model(art)
    scale = min(1.22, rng.uniform(.48, .71) / max(model.dimensions.x, model.dimensions.z))
    x = side * rng.uniform(.12, .28) if sofa else side * (half_span + rng.uniform(.10, .28))
    center = min(1.82, max(1.39, hero.dimensions.z + rng.uniform(.30, .43)))
    bottom = center - model.dimensions.z * scale / 2
    layout.place(art, x, back - model.dimensions.y * scale / 2 - .005, scale, 0, support=bottom)

    if sofa:
        turn = Matrix.Rotation(hero.rotation, 3, "Z")
        model = layout.model(hero.name)
        for x in (-.27, .23):
            point = hero.position + turn @ Vector((x * hero.dimensions.x, -.13 * hero.dimensions.y, .70*hero.dimensions.z))
            seat = support_top(layout, model, point, .52 * hero.dimensions.z)
            if seat is not None:
                cushion = layout.assets.model("throw_pillows_01", rng)
                size = min(rng.uniform(.30, .39), .49*hero.dimensions.y, .30*hero.dimensions.x)
                layout.place("throw_pillows_01", seat.x, seat.y, size / max(cushion.dimensions),
                             hero.rotation + rng.uniform(-.38, .38), support=seat.z, model=cushion)


def furnish_shelves(layout, shelf, names):
    bpy.context.view_layer.update()
    depsgraph = bpy.context.evaluated_depsgraph_get()
    meshes = layout.model(shelf.name).meshes
    rotation = Matrix.Rotation(shelf.rotation, 3, "Z")
    w, d, h = shelf.dimensions
    for index, start in enumerate((.31, .53, .75, .96)):
        name = "decorative_book_set_01" if index % 2 == 0 else names[index % len(names)]
        x = (-.18 if index % 2 == 0 else .17) * w
        point = shelf.position + rotation @ Vector((x, -.06*d, start*h))
        hit, where, normal, _, obj, _ = layout.scene.ray_cast(depsgraph, point, (0, 0, -1), distance=.28*h)
        if hit and obj.original in meshes and normal.z > .8:
            dims = layout.model(name).dimensions
            scale = min(.40*w/dims.x, .66*d/dims.y, .16*h/dims.z)
            layout.place(name, where.x, where.y, scale, shelf.rotation + .09*sin(index), support=where.z)


def illumination(scene, assets, name, layout, target, right, front, rng):
    image, exposure = assets.environment(name)
    world = bpy.data.worlds.new("Photographed environment")
    world.use_nodes = True
    scene.world = world
    graph = world.node_tree
    coordinates = graph.nodes.new("ShaderNodeTexCoord")
    rotation = graph.nodes.new("ShaderNodeVectorRotate")
    rotation.rotation_type = "Z_AXIS"
    angle = rng.uniform(-3.14, 3.14)
    rotation.inputs["Angle"].default_value = angle
    graph.links.new(coordinates.outputs["Generated"], rotation.inputs["Vector"])
    environment = graph.nodes.new("ShaderNodeTexEnvironment")
    environment.image = image
    graph.links.new(rotation.outputs["Vector"], environment.inputs["Vector"])
    background = graph.nodes.get("Background")
    graph.links.new(environment.outputs["Color"], background.inputs["Color"])
    background.inputs["Strength"].default_value = exposure * rng.uniform(0.82, 1.12)
    width = layout.scale
    if layout.space in {"table", "studio"}:
        key = target - front * width * rng.uniform(0.9, 1.9) + right * width * rng.choice((-1.4, 1.8))
        key.z += width * rng.uniform(1.8, 2.9)
        area(scene, "Studio key", key, target, width**2 * rng.uniform(20, 55), width * rng.uniform(1.4, 2.8),
             rng.choice(((1, 0.91, 0.83), (0.85, 0.92, 1), (1, 1, 1))), rectangle=True)
        if layout.stage:
            rim = target + front * width * 1.8 - (key - target).dot(right) * right
            rim.z += width * 1.4
            area(scene, "Fill card", rim, target, width**2 * rng.uniform(6, 15), width * rng.uniform(1.3, 2.2),
                 (0.88, 0.94, 1.0), rectangle=True)
            if layout.stage == "display":
                reflector = target - front*width*1.15 + right*width*.32
                reflector.z += width*1.6
                area(scene, "Diffuse jewelry fill", reflector, target, 8*width**2, width*2.8, (1, .98, .93),
                     rectangle=True)
        elif layout.space == "table" or layout.theme == "studio-product":
            bounce = target - front*width*1.55
            bounce.z += width*1.7
            area(scene, "Tabletop bounce", bounce, target, width**2 * 13, width*2.1, (.96,.93,.88),
                 rectangle=True)
    return angle


def visible_subject(scene, position, rotation, optics, model, hero, aspect):
    bpy.context.view_layer.update()
    depsgraph = bpy.context.evaluated_depsgraph_get()
    half_width = optics.sensor_width / (2 * optics.lens)
    half_height = half_width / aspect
    inverse = Matrix.Rotation(-hero.rotation, 3, "Z")
    half_x, half_y = hero.dimensions.xy / 2
    epsilon = max(hero.dimensions) * .002
    hits = 0
    for x in np.linspace(-0.86, 0.86, 15):
        for y in np.linspace(-0.83, 0.83, 11):
            ray = (rotation @ Vector((x * half_width, y * half_height, -1))).normalized()
            hit, location, _, _, obj, _ = scene.ray_cast(depsgraph, position, ray, distance=optics.clip_end)
            if hit and obj.original in model.meshes:
                local = inverse @ (location - hero.position)
                if (abs(local.x) <= half_x + epsilon and abs(local.y) <= half_y + epsilon
                        and -epsilon <= local.z <= hero.dimensions.z + epsilon):
                    hits += 1
    return hits


def subject_clearance(hero, target, backward):
    """Measure the distance from the framing target to the outside of the subject."""
    rotation = Matrix.Rotation(-hero.rotation, 3, "Z")
    origin = rotation @ (target - hero.position)
    direction = rotation @ backward
    lower = (-hero.dimensions.x / 2, -hero.dimensions.y / 2, 0)
    upper = (hero.dimensions.x / 2, hero.dimensions.y / 2, hero.dimensions.z)
    enter, leave = 0.0, float("inf")
    for point, axis, lo, hi in zip(origin, direction, lower, upper, strict=True):
        if abs(axis) < 1e-8:
            if not lo <= point <= hi:
                return 0.0
            continue
        a, b = sorted(((lo - point) / axis, (hi - point) / axis))
        enter, leave = max(enter, a), min(leave, b)
    return leave if leave >= enter else 0.0


def projected_extent(hero, right, up, aspect):
    """Estimate the sensor width needed to frame an oriented subject."""
    axes = (Vector((cos(hero.rotation), sin(hero.rotation), 0)),
            Vector((-sin(hero.rotation), cos(hero.rotation), 0)), Vector((0, 0, 1)))
    horizontal = sum(abs(right.dot(axis)) * length for axis, length in zip(axes, hero.dimensions, strict=True))
    vertical = sum(abs(up.dot(axis)) * length for axis, length in zip(axes, hero.dimensions, strict=True))
    return max(horizontal, vertical * aspect)


def fit_subject(hero, aim, backward, right, focal, sensor, aspect):
    """Fit the support-aligned subject bounds with a margin in camera space."""
    rotation = Matrix.Rotation(hero.rotation, 3, "Z")
    up = backward.cross(right)
    scale = 2 * focal / (.92 * sensor)
    offsets = (hero.position + rotation @ Vector((i * hero.dimensions.x / 2,
                                                   j * hero.dimensions.y / 2,
                                                   k * hero.dimensions.z)) - aim
               for i in (-1, 1) for j in (-1, 1) for k in (0, 1))
    return max(offset.dot(backward) + scale * max(abs(offset.dot(right)), aspect * abs(offset.dot(up)))
               for offset in offsets)


def visible_pose(scene, optics, model, hero, aspect, target, backward, distance):
    position = target + backward * distance
    rotation = (-backward).to_track_quat("-Z", "Y")
    return visible_subject(scene, position, rotation, optics, model, hero, aspect), position, rotation


def compose(scene, assets, style, rng, width, height):
    """Assemble the selected ingredients and frame the supported subject."""
    space, subject, material = style["space"], style["subject"], style["surface"]
    meta = assets.paths.get(subject, {})
    model = assets.model(subject, rng, style["fabric"])
    hero_scale = 1
    if "extent_m" in meta:
        hero_scale = rng.uniform(*meta["extent_m"]) / max(model.dimensions)
    elif subject in BOTANICAL_HEIGHTS or meta.get("category", "").startswith("Nature/Plants/"):
        height_scale = rng.uniform(*BOTANICAL_HEIGHTS.get(subject, (.13, .35))) / model.dimensions.z
        hero_scale = min(height_scale, rng.uniform(.24,.53) / max(model.dimensions))
    size = max(model.dimensions) * hero_scale
    tabletop = style["theme"] == "tabletop"
    minimum_space = .65 if space == "outdoors" else (.21 if tabletop else 0)
    layout = Layout(scene, assets, rng, max(minimum_space, size), style)
    layout.models[subject] = model
    yaw = rng.uniform(-.40, .40) if space == "room" else rng.uniform(-1.25, 1.25)
    right, front = Vector((cos(yaw), sin(yaw), 0)), Vector((-sin(yaw), cos(yaw), 0))
    if space != "room":
        terrain = (assets.terrain_material(material, style["foreground"], layout.scale)
                   if style["foreground"] else assets.material(material))
        if style["theme"] == "studio-product":
            floor = studio_table(layout, terrain, yaw)
            build_backdrop(layout, yaw, style["wall"], studio_floor=floor)
        else:
            ground(layout, terrain, layout.tile)
            build_backdrop(layout, yaw, style["wall"])
    prepare_stage(layout)
    props = style["props"]
    angle = rng.uniform(-.61, .61)
    support = None
    if subject in CAKES and "carved_wooden_plate" in props:
        support = plate_cake(layout, model, hero_scale, angle)
        props = [name for name in props if name != "carved_wooden_plate"]
    layout.place(subject, 0, 0, hero_scale, angle, hero=True, support=support)
    hero = layout.placed[-1]

    count = rng.randrange(12, 22) if space == "outdoors" else rng.randrange(3, 6)
    if style["cluster"]:
        for side in (-1,1):
            lateral = side * rng.uniform(.46, .74)
            longitudinal = rng.uniform(.30, .76) + side * .36
            place = size * (lateral * right + longitudinal * front)
            layout.place(subject, place.x, place.y, hero_scale * rng.uniform(.40, .68), rng.uniform(-pi, pi))
    if space != "room":
        layout.distribute(props, right, front, count, keep_prop_scale=tabletop)
    if space == "outdoors":
        landscape_backdrop(layout, style["backdrops"], yaw, right, front, style["theme"] == "Coastal boulders")
    if space in {"outdoors", "ground"}:
        layout.scatter_ground(material, style["vegetation"], style["litter"], right, front)
    if space == "room":
        back = room(layout, hero, assets.material(style["wall"]), assets.material(material), rng)
        if subject == "wooden_bookshelf_worn":
            furnish_shelves(layout, hero, style["details"])
        furnish_room(layout, hero, props, style["details"], style["wall_decor"], back)

    camera_name = rng.choice(style["cameras"])
    profile = CAMERAS[camera_name]
    focal, aperture = rng.choice(profile.lenses_mm), rng.choice(profile.apertures)
    pitch = rng.uniform(*profile.pitches_deg)
    if layout.stage in {"textile", "display", "natural-history", "workbench"}:
        pitch = min(73, pitch + 19)
    elif style["cluster"] and layout.stage == "woodland":
        pitch = max(13, pitch * .64)
    pitch = radians(pitch)
    backward = -cos(pitch) * front + Vector((0, 0, sin(pitch)))
    up = backward.cross(right)
    fill = rng.uniform(*profile.fill)
    height_fraction = rng.uniform(.44,.62)
    if space == "ground" and not layout.stage:
        height_fraction = rng.uniform(.60,.75)
    aim = hero.position + Vector((0, 0, hero.dimensions.z * height_fraction))
    aim += size * (right * rng.uniform(-.08,.08) + front * rng.uniform(-.08,.11))
    aspect = width / height
    extent = projected_extent(hero, right, up, aspect)
    distance = max(.05, extent * focal / (profile.sensor_mm * fill))
    if layout.stage == "textile" and model.detail_feature is not None:
        center, _ = model.detail_feature
        aim = hero.position + Matrix.Rotation(hero.rotation, 3, "Z") @ center * hero.scale
        distance *= rng.uniform(.64,.82)
    elif layout.stage == "natural-history":
        distance *= rng.uniform(.56,.79)
    elif layout.stage == "display":
        distance *= rng.uniform(.76,.91)
    elif space == "ground" and not layout.stage:
        distance *= rng.uniform(.65,.83)
    elif space == "room" or style["theme"] in {"workshop", "studio-product"} or subject == "vintage_electric_kettle":
        distance *= .83
    if profile.close_focus or (layout.stage == "workbench" and subject != "vintage_video_camera"):
        working = focal / (1000 * rng.uniform(.36, .65))
        if layout.stage == "textile" and model.detail_feature is not None:
            _, span = model.detail_feature
            working = max(working, .63 * span * hero.scale * focal / profile.sensor_mm)
        if layout.stage == "workbench" and subject in {"classic_laptop", "circuit_board"}:
            # Retain a recognizable section of the entire keyboard or PCB
            # while letting the lens and sensor vary the tightness of the view.
            fraction = .74 if subject == "classic_laptop" else .61
            working = max(working, fraction * max(hero.dimensions.xy) * focal / profile.sensor_mm)
        if working < distance:
            if subject == "classic_laptop":
                aim = hero.position - front * hero.dimensions.y * .16
                aim.z += hero.dimensions.z * .15
            else:
                aim += right * min(hero.dimensions.x*.12, working*.08) * rng.choice((-1,1))
            distance = min(distance, working + subject_clearance(hero, aim, backward))
    if style["theme"] == "detail-macro" and subject in ELONGATED_DETAILS and model.detail_feature is not None:
        center, extent = model.detail_feature
        aim = hero.position + Matrix.Rotation(hero.rotation, 3, "Z") @ center * hero.scale
        distance = max(distance, extent * hero.scale * focal / (profile.sensor_mm * .57))
    whole_subject = (space == "ground" or layout.stage in {"display", "natural-history"}
                     or subject == "vintage_video_camera")
    if whole_subject:
        distance = max(distance, fit_subject(hero, aim, backward, right, focal, profile.sensor_mm, aspect))
    distance = max(distance, subject_clearance(hero, aim, backward) + .025)
    position = aim + distance * backward
    if space == "room":
        position.z = min(1.85, max(.49, position.z))
    camera_data = bpy.data.cameras.new("Capture camera")
    rotation = (aim - position).to_track_quat("-Z", "Y")
    camera_data.sensor_fit, camera_data.sensor_width, camera_data.lens = "HORIZONTAL", profile.sensor_mm, focal
    camera_data.clip_end = 1500
    camera_data.dof.aperture_blades = rng.choice((0, 7, 9))
    camera_data.dof.aperture_ratio = rng.choice((1.0, 1.0, 1.12, 1.2))
    group = profile.close_focus or layout.stage or space == "ground"
    subject_hits = visible_subject(scene, position, rotation, camera_data, model, hero, aspect) if group else None
    if group and subject_hits < 9:
        # Compare a steeper view through the subject's footprint before
        # creating the capture camera.
        angle = radians(28 if style["cluster"] and layout.stage == "woodland" else 49)
        direction = -cos(angle) * front + Vector((0, 0, sin(angle)))
        target = hero.position + Vector((0, 0, hero.dimensions.z * .55))
        extent = projected_extent(hero, right, direction.cross(right), aspect)
        working = max(.05, extent * focal / (.72 * profile.sensor_mm), subject_clearance(hero, target, direction) + .03)
        if whole_subject:
            working = max(working, fit_subject(hero, target, direction, right, focal, profile.sensor_mm, aspect))
        hits, location, orientation = visible_pose(scene, camera_data, model, hero, aspect, target, direction, working)
        if hits > subject_hits:
            subject_hits, aim, position, rotation = hits, target, location, orientation
    if space == "ground" and not layout.stage and model.detail_feature is not None and subject_hits < 20:
        # The plant's full bounds may be mostly stem and empty space. Frame
        # the upper mesh instead and keep the candidate with more visible plant.
        center, extent = model.detail_feature
        target = hero.position + Matrix.Rotation(hero.rotation, 3, "Z") @ center * hero.scale
        minimum_working_distance = focal / (1000 * .36)
        for angle, fill in ((34, .72), (53, .87)):
            steepness = radians(angle)
            direction = -cos(steepness) * front + Vector((0, 0, sin(steepness)))
            working = max(minimum_working_distance, extent * hero.scale * focal / (profile.sensor_mm * fill),
                          subject_clearance(hero, target, direction) + .030)
            hits, location, orientation = visible_pose(scene, camera_data, model, hero, aspect, target, direction, working)
            if hits > subject_hits:
                subject_hits, aim, position, rotation = hits, target, location, orientation
                whole_subject = False
    elif style["theme"] == "detail-macro" and subject != "circuit_board" and subject_hits > 125:
        # Leave some of the subject's outline and supporting surface visible.
        original_aim = aim
        span = projected_extent(hero, right, up, 1)
        offset = right * span * (.24 if hero.rotation > 0 else -.24)
        for pullback in (1.15, 1.5, 1.9):
            target = original_aim + offset
            working = max(distance * pullback, subject_clearance(hero, target, backward) + .025)
            hits, location, orientation = visible_pose(scene, camera_data, model, hero, aspect, target, backward, working)
            if abs(hits - 104) < abs(subject_hits - 104):
                subject_hits, aim, position, rotation = hits, target, location, orientation
    camera_data.clip_start = min(.035, (aim - position).length * .05)
    camera = bpy.data.objects.new("Capture camera", camera_data)
    camera.location = position
    camera.rotation_mode = "QUATERNION"
    camera.rotation_quaternion = rotation
    scene.collection.objects.link(camera)
    scene.camera = camera
    light = style["light"]
    light_angle = illumination(scene, assets, light, layout, aim, right, front, rng)
    capture = {
        "subject": subject, "theme": style["theme"], "stage": layout.stage, "fabric": style["fabric"],
        "assets": [{"name": item.name, "variant": item.variant, "location_m": list(item.position),
                    "yaw_rad": item.rotation, "scale": item.scale} for item in layout.placed],
        "asset_sources": {name: assets.paths[name]["source"] for name in
                          sorted({item.name for item in layout.placed}
                                 | {material, light, style["foreground"], style["fabric"], style["wall"]} - {None})
                          if name in assets.paths},
        "surface": material, "lighting": light, "lighting_yaw_rad": light_angle, "camera_profile": camera_name,
        "sensor_width_mm": profile.sensor_mm, "focal_length_mm": focal, "subject_ray_hits": subject_hits,
        "framing": "whole subject" if whole_subject else "detail or environmental",
        "camera_location_m": list(position), "camera_target_m": list(aim),
    }
    if style["foreground"] is not None:
        capture["foreground_surface"] = style["foreground"]
    return camera, profile, aperture, capture
