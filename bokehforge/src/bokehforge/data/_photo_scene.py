"""Compose photographs from scanned objects using support and clearance constraints.

This module runs in Blender's Python. All model transforms, material setup,
camera selection, and visibility tests use the Blender scene.
"""

from dataclasses import dataclass
from math import cos, pi, radians, sin
from pathlib import Path

import bpy
from mathutils import Matrix, Vector
from mathutils.noise import fractal
import numpy as np


@dataclass(frozen=True)
class CameraProfile:
    sensor_mm: float
    lenses_mm: tuple
    apertures: tuple
    pitches_deg: tuple
    fill: tuple
    rail: bool = False


CAMERAS = {
    "wide": CameraProfile(36, (20, 24, 28), (4, 5.6, 8), (5, 20), (0.36, 0.61)),
    "wide-crop": CameraProfile(23.5, (16, 18, 23), (3.5, 4, 5.6), (9, 27), (0.35, 0.61)),
    "normal": CameraProfile(36, (35, 45, 50), (2.8, 4, 5.6), (15, 38), (0.40, 0.62)),
    "crop-normal": CameraProfile(17.3, (20, 25, 30), (2.8, 4, 5.6), (19, 42), (0.38, 0.65)),
    "phone": CameraProfile(7.6, (5.2, 5.9, 6.8), (1.8, 2.2), (17, 48), (0.36, 0.54)),
    "short-tele": CameraProfile(36, (60, 70, 85), (4, 5.6, 8), (14, 38), (0.43, 0.63)),
    "crop-tele": CameraProfile(23.5, (50, 60, 70), (4, 5.6, 8), (14, 34), (0.43, 0.69)),
    "macro": CameraProfile(36, (70, 90, 105), (5.6, 8, 11), (15, 42), (0.54, 0.76)),
    "rail": CameraProfile(36, (75, 90, 100), (8, 11, 13), (22, 55), (0.61, 0.82), rail=True),
    "rail-crop": CameraProfile(17.3, (45, 60, 65), (6.3, 8, 11), (20, 49), (0.62, 0.80), rail=True),
}
VARIANT_MODELS = {
    "anthurium_botany_01", "bark_debris_01", "calathea_orbifolia_01", "celandine_01", "decorative_book_set_01",
    "fern_02", "flower_empodium", "flower_gazania", "flower_heliophila", "flower_stinkkruid", "flower_ursinia",
    "food_pears_asian_01", "grass_bermuda_01", "grass_medium_01", "grass_medium_02", "moss_01", "rock_moss_set_02",
    "tree_small_02", "wine_bottles_01",
}
REST_FLAT = {"adjustable_wrench", "flathead_screwdriver", "magnifying_glass_01", "sweet_potato", "wooden_hammer_01"}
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


def world_transform(obj):
    # Linked objects can be outside the active scene until their collection
    # is instanced. Their evaluated matrix_world is unavailable at that point.
    if obj.parent is None:
        return obj.matrix_basis
    return world_transform(obj.parent) @ obj.matrix_parent_inverse @ obj.matrix_basis


class Assets:
    def __init__(self, paths):
        self.paths = paths
        self.models = {}
        self.materials = {}
        self.environments = {}

    def model(self, name, rng):
        if name in self.models:
            return rng.choice(self.models[name])
        path = Path(self.paths[name]["asset"])
        if path.suffix == ".blend":
            with bpy.data.libraries.load(str(path), link=True) as (source, imported):
                collection_name = next((label for label in (f"{name}_LOD0", name) if label in source.collections), None)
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
            raise ValueError(f"Poly Haven model {name} has no usable variants")
        return rng.choice(self.models[name])

    @staticmethod
    def _model(name, objects, index):
        collection = bpy.data.collections.new(f"{name} variant {index}")
        meshes = frozenset(obj for obj in objects if obj.type == "MESH")
        vertices = [world_transform(obj) @ Vector(corner)
                    for obj in objects if obj in meshes for corner in obj.bound_box]
        if not vertices:
            raise ValueError(f"Poly Haven model {name} has no mesh bounds")
        for obj in objects:
            if obj.type in {"ARMATURE", "EMPTY", "MESH", "CURVE"}:
                collection.objects.link(obj)
        if name in REST_FLAT:
            # These tool scans ship with the long axis vertical for display.
            # They rest on their thin side when placed on a bench.
            rotation = Matrix.Rotation(pi / 2, 3, "X")
            vertices = [rotation @ point for point in vertices]
            wrapper = bpy.data.collections.new(f"{name} on its side")
            instance = bpy.data.objects.new(name, None)
            instance.instance_type, instance.instance_collection = "COLLECTION", collection
            instance.rotation_euler = rotation.to_euler()
            wrapper.objects.link(instance)
            collection = wrapper
        lower = Vector(tuple(min(point[axis] for point in vertices) for axis in range(3)))
        upper = Vector(tuple(max(point[axis] for point in vertices) for axis in range(3)))
        if name == "food_pears_asian_01":
            # The individual scans come tilted. The rotated box can extend
            # below the fruit, so use the actual mesh to seat it on the table.
            pear, = meshes
            xyz = np.empty(len(pear.data.vertices) * 3, np.float32)
            pear.data.vertices.foreach_get("co", xyz)
            transform = np.asarray(world_transform(pear), dtype=np.float32)
            heights = xyz.reshape(-1, 3) @ transform[2, :3] + transform[2, 3]
            lower.z, upper.z = heights.min(), heights.max()
        collection.instance_offset = ((lower.x + upper.x) / 2, (lower.y + upper.y) / 2, lower.z)
        return Model(collection, lower, upper, str(index), meshes)

    def material(self, name):
        if name in self.materials:
            return self.materials[name]
        material = bpy.data.materials.new(name)
        material.use_nodes = True
        graph = material.node_tree
        bsdf = graph.nodes.get("Principled BSDF")
        normal = graph.nodes.new("ShaderNodeNormalMap")
        normal.inputs["Strength"].default_value = 0.85
        graph.links.new(normal.outputs["Normal"], bsdf.inputs["Normal"])
        for role, socket in (("color", bsdf.inputs["Base Color"]),
                             ("roughness", bsdf.inputs["Roughness"]), ("normal", normal.inputs["Color"])):
            texture = graph.nodes.new("ShaderNodeTexImage")
            texture.image = bpy.data.images.load(self.paths[name][role], check_existing=True)
            if role != "color":
                texture.image.colorspace_settings.name = "Non-Color"
            graph.links.new(texture.outputs["Color"], socket)
        self.materials[name] = material
        return material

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
    def __init__(self, scene, assets, rng, scale, space):
        self.scene, self.assets, self.rng = scene, assets, rng
        self.scale, self.space = scale, space
        self.placed = []
        self.models = {}
        self.variation = rng.uniform(-20, 20)

    def elevation(self, x, y):
        if self.space in {"outdoors", "ground"}:
            return self.scale * (0.125 if self.space == "outdoors" else 0.07) * fractal(
                Vector((x / self.scale, y / self.scale, self.variation)), 0.95, 2, 4,
            )
        return 0

    def model(self, name):
        if name not in self.models:
            self.models[name] = self.assets.model(name, self.rng)
        return self.models[name]

    def place(self, name, x, y, scale, angle, *, hero=False, support=None):
        model = self.model(name)
        dimensions = model.dimensions * scale
        radius = 0.5 * Vector((dimensions.x, dimensions.y)).length
        if not hero and support is None and any(
            (Vector((x, y)) - other.position.xy).length < 0.76 * (radius + other.radius)
            for other in self.placed
        ):
            return False
        obj = bpy.data.objects.new(name, None)
        obj.instance_type = "COLLECTION"
        obj.instance_collection = model.collection
        self.scene.collection.objects.link(obj)
        obj.location = x, y, self.elevation(x, y)
        if support is not None:
            obj.location.z = support
        # A slight embed on rough ground keeps rocks and sprouts seated on a slope.
        if self.space in {"outdoors", "ground"}:
            obj.location.z -= min(dimensions.z * 0.13, dimensions.xy.length * 0.05)
        obj.scale = (scale,) * 3
        obj.rotation_euler.z = angle
        self.placed.append(Placement(name, obj.location.copy(), dimensions, radius, angle, scale, model.variant))
        return True

    def distribute(self, props, right, front, count):
        width = self.scale
        pool = self.rng.sample(props, k=min(len(props), count))
        if self.space == "outdoors":
            pool.extend(self.rng.choices(props, k=count - len(pool)))
        for i, name in enumerate(pool):
            dims = self.model(name).dimensions
            multiplier = self.rng.uniform(0.83, 1.17)
            if self.space != "room":
                lateral_bound = width * (1.4 if self.space == "outdoors" else 0.85)
                multiplier = min(multiplier, lateral_bound / max(dims))
            for attempt in range(18):
                side = self.rng.choice((-1, 1)) * self.rng.uniform(0.25, 1.12)
                depth = self.rng.uniform(-0.70, -0.25) if i < 3 and attempt < 10 else self.rng.uniform(0.28, 1.8)
                point = width * (right * side + front * depth)
                angle = self.rng.uniform(-0.65, 0.65) if self.space == "room" else self.rng.uniform(-3.14, 3.14)
                if self.place(name, point.x, point.y, multiplier, angle):
                    break

    def scatter_ground(self, color, vegetation, litter, right, front):
        """Place patches of smaller scans around the subject and behind it."""
        rng, width = self.rng, self.scale
        sand = "sand" in color or "rocky" in color
        for i in range(rng.randint(10, 16)):
            lateral = rng.choice((-1, 1)) * rng.uniform(0.40, 1.9)
            center = width * (right * lateral + front * rng.uniform(-0.55, 3.3))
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
    for loop in mesh.loops:
        point = vertices[loop.vertex_index]
        uv.data[loop.index].uv = tuple(point[axis] / tile for axis in axes)
    obj = bpy.data.objects.new(name, mesh)
    scene.collection.objects.link(obj)
    mesh.materials.append(material)
    return obj


def ground(layout, material, tile):
    width = layout.scale
    if layout.space in {"outdoors", "ground"}:
        axis = [-45, *[0.069 * index for index in range(-75, 101)], 65]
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


def area(scene, name, position, target, watts, size, color, *, rectangle=False):
    light = bpy.data.lights.new(name, "AREA")
    light.energy, light.size, light.color = watts, size, color
    if rectangle:
        light.shape, light.size_y = "RECTANGLE", size * 0.64
    obj = bpy.data.objects.new(name, light)
    scene.collection.objects.link(obj)
    obj.location = position
    obj.rotation_euler = (Vector(target) - obj.location).to_track_quat("-Z", "Y").to_euler()


def walls(layout, material, rng):
    """Construct an enclosing room with a real opening for a window key."""
    width = max(layout.scale, 0.85)
    span, back = width * rng.uniform(1.9, 2.5), width * rng.uniform(1.65, 2.10)
    ceiling = max(layout.placed[0].dimensions.z + 0.34, rng.uniform(2.55, 3.20))
    faces = [(0, 1, 2, 3)]
    surface(layout.scene, "Back wall", [(-span, back, 0), (span, back, 0),
                                         (span, back, ceiling), (-span, back, ceiling)], faces, material, 2.0, (0, 2))
    surface(layout.scene, "Ceiling", [(-span, back, ceiling), (span, back, ceiling),
                                      (span, -width * 4.2, ceiling), (-span, -width * 4.2, ceiling)],
            faces, material, 2.5)
    # The active side depends on the window orientation chosen for this room.
    side = rng.choice((-1, 1)) * span
    left, right = -width * 3.9, back
    surface(layout.scene, "Side wall", [(-side, left, 0), (-side, right, 0),
                                       (-side, right, ceiling), (-side, left, ceiling)],
            faces, material, 2.0, (1, 2))
    y0, y1 = -width * 1.45, width * 0.65
    sill, top = rng.uniform(0.50, 0.82), ceiling - rng.uniform(0.24, 0.42)
    for start, end, low, high in (
        (left, y0, 0, ceiling), (y1, right, 0, ceiling), (y0, y1, 0, sill), (y0, y1, top, ceiling),
    ):
        surface(layout.scene, "Window wall", [(side, start, low), (side, end, low),
                                               (side, end, high), (side, start, high)],
                faces, material, 2, (1, 2))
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
         rng.uniform(320, 690) * width, min(y1 - y0, (top - sill) * 1.5),
         rng.choice(((0.83, 0.90, 1.0), (1.0, 0.89, 0.74))), rectangle=True)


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
    return angle


def visible_depths(scene, camera, model, width, height):
    bpy.context.view_layer.update()
    depsgraph = bpy.context.evaluated_depsgraph_get()
    rotation = camera.matrix_world.to_quaternion()
    forward = rotation @ Vector((0, 0, -1))
    half_width = camera.data.sensor_width / (2 * camera.data.lens)
    half_height = half_width * height / width
    depths, subject_depths = [], []
    for x in np.linspace(-0.86, 0.86, 15):
        for y in np.linspace(-0.83, 0.83, 11):
            ray = (rotation @ Vector((x * half_width, y * half_height, -1))).normalized()
            hit, point, _, _, obj, _ = scene.ray_cast(depsgraph, camera.location, ray, distance=camera.data.clip_end)
            if hit:
                depth = (point - camera.location).dot(forward)
                depths.append(depth)
                if obj.original in model.meshes:
                    subject_depths.append(depth)
    return depths, subject_depths, forward


def depth_range(depths, anchor_depth, scale, layout):
    if depths:
        near, far = np.quantile(depths, [0.07, 0.91])
    else:
        near = far = anchor_depth
    near = max(anchor_depth * 0.38, min(near, anchor_depth - scale * 0.30))
    far = max(far, anchor_depth + scale * 0.32)
    if layout.space == "outdoors":
        far = max(far, anchor_depth * 18, 25)
    else:
        far = min(far, anchor_depth * 2.7)
    return float(near), float(far)


def rail_clearance(hero, target, backward):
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


def compose(scene, assets, style, rng, width, height):
    """Sample a subject, compatible environment, layout, and capture setup."""
    space = style["space"]
    subject = rng.choice(style["subjects"])
    model = assets.model(subject, rng)
    hero_scale = rng.uniform(*BOTANICAL_HEIGHTS[subject]) / model.dimensions.z if subject in BOTANICAL_HEIGHTS else 1
    dimensions = model.dimensions * hero_scale
    size = max(dimensions)
    layout = Layout(scene, assets, rng, max(0.65, size) if space == "outdoors" else size, space)
    layout.models[subject] = model
    yaw = rng.uniform(-0.38, 0.38) if space == "room" else rng.uniform(-0.94, 0.94)
    right, front = Vector((cos(yaw), sin(yaw), 0)), Vector((-sin(yaw), cos(yaw), 0))
    layout.place(subject, 0, 0, hero_scale, rng.uniform(-0.52, 0.52), hero=True)
    count = rng.randrange(14, 26) if space == "outdoors" else rng.randrange(4, 8)
    props = next((group["props"] for group in style.get("prop_groups", ()) if subject in group["subjects"]),
                 style["props"])
    layout.distribute([name for name in props if name != subject], right, front, count)
    material = rng.choice(style["surfaces"])
    if space == "outdoors":
        pool = style["backdrops"][:2] if "sand" in material or "rocky" in material else style["backdrops"][2:]
        for relative in (-1.35, -0.65, 0.02, 0.72, 1.40):
            backdrop = rng.choice(pool)
            dims = layout.model(backdrop).dimensions
            backdrop_distance = max(layout.scale * 3.2, dims.x * rng.uniform(0.48, 0.75), 2.1)
            point = backdrop_distance * (front * rng.uniform(0.70, 1.22) + right * relative)
            layout.place(backdrop, point.x, point.y, rng.uniform(0.83, 1.13), yaw + rng.uniform(-0.55, 0.55))
    if space in {"outdoors", "ground"}:
        layout.scatter_ground(material, style["vegetation"], style["litter"], right, front)
    tile = 2.0 if space == "room" else max(0.12, layout.scale * rng.uniform(0.72, 1.32))
    ground(layout, assets.material(material), tile)
    if space == "room":
        walls(layout, assets.material(rng.choice(style["walls"])), rng)
        for support in list(layout.placed):
            if "table" in support.name:
                detail = rng.choice(style["details"])
                layout.place(detail, support.position.x, support.position.y, rng.uniform(0.70, 1.0),
                             support.rotation + rng.uniform(-0.65, 0.65), support=support.dimensions.z)

    camera_name = rng.choice(style["cameras"])
    profile = CAMERAS[camera_name]
    focal, aperture = rng.choice(profile.lenses_mm), rng.choice(profile.apertures)
    pitch = radians(rng.uniform(*profile.pitches_deg))
    height_fraction = rng.uniform(0.65, 0.81) if space == "ground" else rng.uniform(0.42, 0.59)
    aim = Vector((0, 0, layout.placed[0].position.z + dimensions.z * height_fraction))
    aim += right * size * rng.uniform(-0.17, 0.17) + front * size * rng.uniform(-0.02, 0.23)
    fill = rng.uniform(*profile.fill)
    visible_extent = max(dimensions.x, dimensions.y * 0.76, dimensions.z * width / height * 0.86)
    if space == "ground":
        visible_extent *= 0.78
    distance = max(0.075 if camera_name == "phone" else 0.045,
                   visible_extent * focal / (profile.sensor_mm * fill))
    backward = -cos(pitch) * front + Vector((0, 0, sin(pitch)))
    if profile.rail:
        magnification = rng.uniform(0.47, 0.81)
        detail_distance = focal / (1000 * magnification)
        if detail_distance < distance:
            # Put an edge in the field when photographing a detail of a
            # large object. Small specimens use its whole footprint.
            lateral = min(dimensions.x, dimensions.y) * rng.uniform(0.15, 0.31)
            aim += rng.choice((-1, 1)) * right * lateral
            distance = detail_distance
        aim.z = layout.placed[0].position.z + dimensions.z * rng.uniform(0.52, 0.71)
        distance += rail_clearance(layout.placed[0], aim, backward)
    position = aim - distance * cos(pitch) * front + Vector((0, 0, distance * sin(pitch)))
    # Interior cameras remain above the floor even for low subjects.
    position.z = min(1.79, max(0.49, position.z)) if space == "room" else max(position.z, aim.z + 0.01)
    camera_data = bpy.data.cameras.new("Capture camera")
    camera = bpy.data.objects.new("Capture camera", camera_data)
    scene.collection.objects.link(camera)
    scene.camera = camera
    camera.location = position
    camera.rotation_euler = (aim - position).to_track_quat("-Z", "Y").to_euler()
    camera_data.sensor_fit, camera_data.sensor_width, camera_data.lens = "HORIZONTAL", profile.sensor_mm, focal
    camera_data.clip_start, camera_data.clip_end = min(0.04, distance * 0.06), 1500
    camera_data.dof.aperture_blades = rng.choice((0, 7, 9))
    camera_data.dof.aperture_ratio = rng.choice((1.0, 1.0, 1.12, 1.2))
    depths, subject_depths, forward = visible_depths(scene, camera, model, width, height)
    if profile.rail and len(subject_depths) < 8:
        # A requested detail can miss a narrow specimen. Recenter the lens
        # while maintaining a working distance outside the specimen bounds.
        hero = layout.placed[0]
        aim = hero.position + Vector((0, 0, dimensions.z * 0.5))
        distance = focal / 510 + rail_clearance(hero, aim, backward)
        position = aim + distance * backward
        camera.location = position
        camera.rotation_euler = (aim - position).to_track_quat("-Z", "Y").to_euler()
        camera_data.clip_start = min(0.04, distance * 0.06)
        depths, subject_depths, forward = visible_depths(scene, camera, model, width, height)
    light = rng.choice(style["lights"])
    light_angle = illumination(scene, assets, light, layout, aim, right, front, rng)
    anchor_depth = (aim - position).dot(forward)
    if profile.rail and subject_depths:
        # Axial captures bracket the specimen, including its tips and edges,
        # without moving the lens through it to focus on the background.
        near, far = np.quantile(subject_depths, (0.01, 0.99))
        margin = min(0.008, max(0.001, (far - near) * 0.12))
        near, far = float(near - margin), float(far + margin)
    else:
        depth_scale = min(size, profile.sensor_mm * distance / focal) if profile.rail else size
        near, far = depth_range(depths, anchor_depth, depth_scale, layout)
    capture = {
        "subject": subject,
        "assets": [{"name": obj.name, "variant": obj.variant, "location_m": list(obj.position), "yaw_rad": obj.rotation,
                    "scale": obj.scale} for obj in layout.placed],
        "surface": material, "lighting": light, "lighting_yaw_rad": light_angle, "camera_profile": camera_name,
        "sensor_width_mm": profile.sensor_mm, "focal_length_mm": focal,
        "camera_location_m": list(position), "camera_target_m": list(aim),
    }
    if profile.rail:
        capture["specimen_ray_hits"] = len(subject_depths)
    return camera, profile, aperture, near, far, capture
