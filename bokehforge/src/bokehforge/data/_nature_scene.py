"""Construct one nature scene and physical capture from a seed."""

from dataclasses import dataclass
from math import atan2, cos, sin, tau
from random import Random

import bmesh
import bpy
import numpy as np
from mathutils import Matrix, Vector
from mathutils.bvhtree import BVHTree

from _captured_assets import mount_splats, splat_depth_range
from _macro_camera import configure_camera, feature_target, framed_depths
from _macro_models import finish, mesh, strands
from _nature_geometry import (
    bracket_pores, compound_lens, corolla, ellipsoid, gilled_cap, grid, instance, leaf_patch, link,
    organic, scanned_petals, scanned_surface, shell, stl_mesh,
)
from _photo_scene import area, configure_environment, surface
from _synth_models import extreme_subject
from _wing_models import wing_scales


@dataclass(frozen=True)
class Subject:
    name: str
    objects: list
    aim: tuple
    direction: tuple
    magnification: float
    sensor_mm: float
    habitat: str
    key_lift: float = .61
    focus_min_z: float | None = None
    resolve_feature: bool = False
    feature: tuple | None = None
    key_gain: float = 1
    reflecting_normal: tuple | None = None


def plane(scene, name, z, extent, material, tile=None):
    vertices = [(x, y, z) for x, y in ((-extent, -extent), (extent, -extent), (extent, extent), (-extent, extent))]
    if tile is None:
        return link(scene, mesh(name, vertices, [(0, 1, 2, 3)], material))
    return surface(scene, name, vertices, [(0, 1, 2, 3)], material, tile)


def stage(scene, name, z, extent, record):
    if record is None:
        material = organic("Matte specimen support", ((.011, .010, .008), (.052, .046, .034)),
                           .78, .0012, relief_m=.000014)
        return plane(scene, name, z, extent, material)
    return plane(scene, name, z, extent, scanned_surface(record), record.get("tile_m", (.1, .1)))


def plants(scene, rng, *, foliage_only=False):
    leaf = organic("Lamina with mesophyll scatter", ((.028, .105, .014), (.17, .31, .04)), .41, .0020,
                   relief_m=.000012, scattering_m=.00036)
    vein = organic("Pale raised veins", ((.066, .153, .027), (.24, .36, .075)), .49, .00046,
                   scattering_m=.00022)
    if foliage_only:
        hair = organic("Translucent branched trichomes", ((.22, .29, .12), (.65, .70, .43)), .31, .00012,
                       relief_m=.0000012, transmission=.48, ior=1.42)
        length, width = rng.uniform(.017, .024), rng.uniform(.011, .017)
        heading = rng.uniform(-.53,.53)
        leaves, point = leaf_patch(scene, (-length * .45, 0, .019), heading, length, width, .006,
                                    rng, leaf, vein, hair)
        link(scene, strands("Petiole and stem", [([(-length*.55, 0, .009), (-length*.45,0,.019),
                                                 point(.20, 0)], [.00095, .00052, .00021])],
                            vein, sides=10, capped=True))
        dew = ellipsoid("Clear dew at the leaf margin", finish("Water", (.96,.98,1), .026,
                         transmission=1, ior=1.333), rings=18, sides=28)
        drops = []
        for i in range(rng.randrange(4, 9)):
            spot = point(.15 + i * .086, rng.uniform(-.90, .90))
            size = rng.uniform(.00021, .00062)
            spot.z += .45 * size
            drops.append(instance(scene, dew, spot, (size, .90 * size, .60 * size)))
        aim = point(.58, .04)
        return Subject("dew on a hairy leaf", leaves + drops, tuple(aim), (-.34, -.81, .91),
                       rng.uniform(1.0, 1.24), 23.5, "meadow")

    palettes = [((.51,.093,.006), (.98,.47,.017)), ((.34,.031,.16), (.80,.23,.49)),
                ((.34,.16,.46), (.66,.42,.73)), ((.76,.70,.58), (.95,.91,.83))]
    petal = organic("Petal epidermis and internal scatter", rng.choice(palettes), .41, .00064,
                     relief_m=.0000022, scattering_m=.00032, transmission=.10)
    pollen = organic("Anther and granular pollen", ((.39,.12,.008), (.95,.66,.048)), .59, .00014,
                      relief_m=.000009, scattering_m=.00007)
    disk = organic("Immature florets and filament bases", ((.16,.105,.014), (.49,.29,.022)), .57, .0008,
                    relief_m=.000012, scattering_m=.00019)
    h = rng.uniform(.042,.077)
    head = Vector((rng.uniform(-.006,.006), rng.uniform(-.004,.008), h))
    foliage, _ = leaf_patch(scene, head * .44, rng.uniform(-.72,.48), rng.uniform(.038,.055),
                            rng.uniform(.012,.020), .013, rng, leaf, vein)
    link(scene, strands("Rooted flowering stem", [([(0,0,0), head*.35, head*.66, head],
                                                  [.0015,.0013,.00105,.00085])],
                        vein, sides=12, capped=True))
    radius = rng.uniform(.011,.017)
    flowers = corolla(scene, head, radius, rng, petal, pollen, disk)
    return Subject("radial flower with visible anthers", flowers, tuple(head), (-.33,-.77,.85),
                   rng.uniform(1.22, 1.65), 23.5, "meadow", resolve_feature=True)


def wooded(scene, rng, bark_record):
    bark = scanned_surface(bark_record, rng.uniform(.23, .78))
    moss = organic("Moss shoots", ((.011, .035, .005), (.10, .24, .021)), .51, .00083,
                   relief_m=.000005, scattering_m=.00013, transmission=.15)
    log = link(scene, ellipsoid("Grooved host log with scanned bark", bark, rings=56, sides=112))
    phase, texture_phase = rng.uniform(0,tau), rng.random()
    turns = []
    for vertex in log.data.vertices:
        y, z, x = vertex.co
        angle = atan2(z,y)
        turn = (angle / tau) % 1
        relief = .00032*sin(21*angle + phase + 1.2*sin(7*x)) + .00016*sin(51*angle - 4*x)
        vertex.co = (.080*x, .008 + (.026 + relief)*y, -.013 + (.019 + relief)*z)
        turns.append(turn)
    uv = log.data.uv_layers.new()
    tile_width, tile_length = bark_record.get("tile_m", (.071, .11))
    wraps = tau * .0225 / tile_width
    # Align the UV seam with the rear of the log. Split crossing faces
    # there without changing the physical scale of the texture.
    for face in log.data.polygons:
        angles = [turns[index] for index in face.vertices]
        crosses_seam = max(angles) - min(angles) > .5
        for loop, index, turn in zip(face.loop_indices, face.vertices, angles, strict=True):
            turn += int(crosses_seam and turn < .5)
            uv.data[loop].uv = (wraps*turn + texture_phase, log.data.vertices[index].co.x/tile_length)
    log.data.update()
    host = BVHTree.FromPolygons([v.co for v in log.data.vertices], [f.vertices for f in log.data.polygons])

    def contact(x, y):
        position, _, _, _ = host.ray_cast((x, y, .04), (0, 0, -1))
        return position.z

    paths, vertices, faces = [], [], []
    clusters = [(side * rng.uniform(.015, .052), rng.uniform(-.005, .014))
                for side in (-1, 1) for _ in range(7)]
    for cx, cy in clusters:
        for shoot in range(rng.randrange(9, 22)):
            x, y = cx + rng.uniform(-.005, .005), cy + rng.uniform(-.003, .003)
            reach = rng.uniform(.0012, .0048)
            direction = rng.uniform(0, tau)
            root = Vector((x, y, contact(x, y) - .00008))
            up = Vector((cos(direction)*.35, sin(direction)*.35, 1)) * reach
            paths.append(([root, root + .55*up, root + up], [.00007, .000048, .000018]))
            for j in range(7):
                angle = direction + j*2.399963
                radial = Vector((cos(angle), sin(angle), .35))
                across = Vector((-sin(angle), cos(angle), 0))
                stem = root + up * (.22 + .109*j)
                tip = stem + radial * reach * rng.uniform(.19, .43)
                mid = stem.lerp(tip, .47) + Vector((0, 0, .08*reach))
                width = reach * rng.uniform(.048, .105)
                f = len(vertices)
                vertices.extend((stem, mid + width*across, tip, mid - width*across, mid))
                faces.extend(((f, f+1, f+4), (f+1, f+2, f+4), (f+2, f+3, f+4), (f+3, f, f+4)))
    link(scene, strands("Moss stems", paths, moss, sides=6))
    link(scene, shell(mesh("Individual moss leaves", vertices, faces, moss, smooth=True), .000035))
    return contact


def fungi(scene, rng, bark_record):
    # Keep morphology independent of the ingredients of the host.
    form = rng.randrange(3)
    contact = wooded(scene, rng, bark_record)
    if form == 0:
        tissue = organic("Pore walls and young margin", ((.40,.31,.21), (.82,.72,.53)), .62, .00084,
                         relief_m=.000013, scattering_m=.00025)
        cap = organic("Weathered shelf fungus", ((.045,.018,.007), (.32,.141,.049)), .43, .0019,
                      relief_m=.000038, scattering_m=.00010)
        width, depth = rng.uniform(.017,.023), rng.uniform(.008,.012)
        # Compute the local log surface at the shared rear shelf margin.
        contact_y = -.0125
        log_top = contact(0, contact_y)
        center = (0, contact_y - depth/2, log_top - .0039)
        plates = bracket_pores(scene, center, width, depth, rng.uniform(.00024,.00037), rng, tissue, cap)
        # The rear upper margin grows into the face of the log.
        aim = (0, center[1] - .25*depth, center[2])
        return Subject("bracket fungus with open pore tubes", plates, aim, (-.34,-1,-.42),
                       rng.uniform(1.48, 2.10), 23.5, "woodland", key_lift=-.21)

    color = rng.choice([((.12,.048,.022),(.55,.27,.10)), ((.26,.10,.079),(.70,.37,.24)),
                        ((.30,.23,.17),(.76,.64,.45))])
    cap = organic("Pileus cuticle", color, rng.uniform(.32,.48), .0031,
                  relief_m=.000041, scattering_m=.00028)
    tissue = organic("Gill tissue and stipe", ((.33,.23,.16),(.71,.58,.42)), .60, .0017,
                     relief_m=.000013, scattering_m=.00051)
    radius = rng.uniform(.010,.015)
    height = rng.uniform(.014,.022)
    base = contact(0, .008) - .00055
    objects = gilled_cap(scene, (0, .008, base), radius, height, rng, cap, tissue)
    knot = organic("Weathered wood knot", ((.048,.027,.018),(.19,.12,.061)), .58, .0031, relief_m=.00015)
    socket = ellipsoid("Small attached wood knot", knot)
    for side in (-1, 1):
        x = radius * side * rng.uniform(1.33,1.65)
        y = rng.uniform(.013,.019) + (side + 1) * .0035
        z = contact(x, y)
        instance(scene, socket, (x,y,z), (.0024,.0020,.0011))
        gilled_cap(scene, (x,y,z), radius * rng.uniform(.45,.63), height * rng.uniform(.40,.71), rng, cap, tissue)
    aim = (rng.uniform(-.27, .27)*radius, .008 - .62*radius, base + height*.91)
    return Subject("gilled mushroom cluster on wood", objects, aim, (-.28,-1,-.24),
                   rng.uniform(1.40, 1.90), 23.5, "woodland", resolve_feature=True)


def mounted_insect(scene, record, name, rng, support=None):
    before = set(bpy.data.objects)
    bpy.ops.import_scene.gltf(filepath=record["asset"])
    imported = set(bpy.data.objects) - before
    obj, = (item for item in imported if item.type == "MESH")
    bpy.context.view_layer.update()
    matrix = obj.matrix_world.copy()
    obj.parent = None
    if name == "housefly":
        # Remove the detached scan fragment below the pinned housefly.
        topology = bmesh.new()
        topology.from_mesh(obj.data)
        bmesh.ops.delete(topology, geom=[v for v in topology.verts if (matrix @ v.co).z < -2],
                         context="VERTS")
        topology.to_mesh(obj.data)
        topology.free()
        label, pin, target = "Musca domestica", (.15,.79,.02), (1.20,.78,.78)
        direction, sensor, pin_length = (.57,-1,.42), 23.5, .011
        magnification = rng.uniform(2.04,2.47)
    else:
        label, pin, target = "Chorthippus biguttulus", (1.3,1.1,1.74), (2,.85,-.70)
        direction, sensor, pin_length = (.96,.25,.26), 36, .014
        magnification = rng.uniform(1.04,1.18)
    rotation = Matrix.Rotation(rng.uniform(-.28,.28), 4, "Z")
    obj.matrix_world = rotation @ (Matrix.Scale(record["units_m"], 4) @ matrix)
    # Contact and aim refer to millimetres in the pinned source import frame.
    origin = rotation @ (Vector(pin) * .001)
    pin_base = origin - Vector((0,0,pin_length))
    metal = finish("Darkened specimen pin", (.12,.09,.066), .31, metal=.78)
    link(scene, strands("Specimen mount pin", [([pin_base, origin], [.00015,.00011])],
                        metal, sides=12, capped=True))
    stage(scene, "Specimen stage", pin_base.z, .16, support)
    aim = rotation @ (Vector(target) * .001)
    direction = rotation @ Vector(direction)
    return Subject(f"{label} on an entomology pin", [obj], tuple(aim), tuple(direction), magnification, sensor, "studio")


def bounds(objects):
    bpy.context.view_layer.update()
    corners = [obj.matrix_world @ Vector(point) for obj in objects for point in obj.bound_box]
    return tuple(Vector(tuple(op(point[i] for point in corners) for i in range(3))) for op in (min, max))


def leaf_perch(scene, lower, upper, rng):
    """Grow a shallow leaf around the specimen's observed contact plane."""
    span = upper - lower
    half_length = max(1.12*span.x, .90*span.y)
    half_width = max(.61*span.x, .83*span.y)
    leaf = organic("Leaf cuticle and chlorophyll", ((.017, .052, .008), (.091, .19, .031)), .46, .00048,
                   relief_m=10e-6, scattering_m=.00028, transmission=.14)
    vein = organic("Leaf vascular ridges", ((.032, .084, .013), (.106, .265, .029)), .49, .00062,
                   relief_m=3e-6, scattering_m=.00019)
    ripple = rng.uniform(.016, .037)
    phase = rng.uniform(0, tau)

    def point(s, t):
        local_x = 2*s - 1
        envelope = max(.06, sin(tau*.5*s)**.60)
        scallop = 1 + .036*sin(72*s + phase) + .018*sin(131*s)
        x, y = half_length*local_x, half_width*t*envelope*(1 + (scallop - 1)*abs(t)**3)
        # The central surface supports the tarsi. Roll the margins away
        # from the specimen to show a continuous, thin blade in profile.
        margin = max(0, abs(y) - .58*span.y)
        tip = max(0, abs(x) - .57*span.x)
        z = lower.z + .000014 - .19*margin**2/half_width - .26*tip**2/half_length
        z += ripple*margin*sin(13*s + phase)
        return Vector((x, y, z))

    link(scene, shell(grid("Living leaf perch", point, 112, 41, leaf), .00012))
    midrib = [point(i/27, 0) for i in range(28)]
    paths = [(midrib, [max(.000012, .00017*sin(.5*tau*i/29 + .1)) for i in range(28)])]
    for i in range(1, 13):
        start = .07 + .065*i + rng.uniform(-.017, .017)
        for side in (-1, 1):
            reach = min(rng.uniform(.085, .139), .989 - start)
            portions = [point(start + reach*j/7, side*.92*j/7) for j in range(8)]
            paths.append((portions, [.000049*(1 - .86*j/7) for j in range(8)]))
            for j in (2, 4, 6):
                at = start + reach*j/7
                lateral = .92*j/7
                branch = [point(at + .022*k/5, side*(lateral + .14*k/5)) for k in range(6)]
                paths.append((branch, [.000017*(1 - .85*k/5) for k in range(6)]))
    link(scene, strands("Attached primary and secondary leaf veins", paths, vein, sides=7, capped=True))


def wood_perch(scene, lower, upper, record, rng):
    span = (upper - lower).length
    length, width = 2.18*span, 1.66*span
    phase = rng.uniform(0, tau)
    z = lower.z + .000004
    vertices = []
    for row in range(25):
        v = (2*row/24 - 1)
        for column in range(35):
            u = (2*column/34 - 1)
            x = length*u
            y = width*v*(1 - .12*u*u + .015*sin(19*u + phase))
            # Keep the top under the observed contact plane and curl the
            # edge into a solid weathered chip at the margins.
            margin = max(0, abs(v) - .53)
            taper = max(0, abs(u) - .56)
            depth = span * (.19*margin**1.55 + .31*taper**1.50)
            depth *= 1 + .15*sin(23*u + 1.4*v + phase)
            vertices.append((x, y, z - depth))
    faces = [(i, i+1, i+36, i+35) for row in range(24) for col in range(34) for i in (35*row + col,)]
    obj = surface(scene, "Weathered wood chip with a thick curved edge", vertices, faces,
                  scanned_surface(record, rng.uniform(.07, .40)), record["tile_m"])
    for face in obj.data.polygons:
        face.use_smooth = True
    wall = obj.modifiers.new("Solid wood below contact surface", "SOLIDIFY")
    wall.thickness, wall.offset = .105*span, -1


def packed_insect(scene, record, rng, board, bark, petals=None):
    from _arthropod_assets import _wing_weights, import_insect, projected_bounds
    from _arthropod_detail import setae

    objects, lower, upper, feature, lenses, transform = import_insect(scene, record)
    span = upper - lower
    long_side = max(span.x, span.y)
    label = record.get('title', record.get('name', record['id']))
    mount = record.get('mount', {})
    if bark is not None:
        wood_perch(scene, lower, upper, bark, rng)
        habitat, support = 'woodland', 'weathered wood'
    elif board is not None:
        stage(scene, 'Solid specimen stage', lower.z + .000004, max(.08, 3*long_side), board)
        habitat, support = 'studio', 'a specimen stage'
    elif mount.get('perch') == 'flower':
        petal_material = (scanned_petals(petals) if petals else
                          organic('Wildflower petal cuticle', ((.096,.028,.106),(.42,.19,.36)), .54, .0015,
                                  relief_m=.000007, scattering_m=.00016, transmission=.155))
        pollen = organic('Dry pollen', ((.29,.13,.021),(.67,.43,.118)), .62, .00015, relief_m=.000007)
        center = organic('Flower receptacle', ((.054,.041,.018),(.27,.17,.054)), .62, .00054,
                         relief_m=.000013)
        radius = max(.009, .64*long_side)
        corolla(scene, (0, 0, lower.z-.12*radius), radius, Random(rng.getrandbits(64)),
                petal_material, pollen, center, petal_charts=petals["petal_uv_charts"] if petals else ())
        habitat, support = 'meadow', 'a wildflower'
    else:
        leaf_perch(scene, lower, upper, rng)
        habitat, support = 'meadow', 'a veined leaf'

    side = rng.choice((-1, 1))
    direction = Vector(mount.get('view_direction', (.82, side*.72, .57))).normalized()
    rotation = (-direction).to_track_quat('-Z', 'Y')
    right = rotation @ Vector((1, 0, 0))
    up = rotation @ Vector((0, 1, 0))
    aspect = scene.render.resolution_x / scene.render.resolution_y
    projected_lo, projected_hi = projected_bounds(objects, (right, up, direction))
    middle = (projected_lo + projected_hi) / 2
    if 'focus_point' in mount:
        # Keep a protective margin around the projected limbs even when the
        # camera is composed toward an off-center head.
        projected_feature = np.array([feature.dot(axis) for axis in (right, up)])
        middle[:2] += .17*(projected_feature - middle[:2])
    aim = right*float(middle[0]) + up*float(middle[1]) + direction*float(middle[2])
    extents = np.maximum(middle - projected_lo, projected_hi - middle)
    field_mm = float(2000 * max(extents[0], aspect*extents[1]) / .87)
    sensor = 36 if field_mm > 21 else 23.5
    magnification = min(rng.uniform(2.12, 2.38), max(1, sensor / field_mm))
    detail = list(objects)
    if profile := mount.get('setae'):
        wings = mount.get('wing_membranes')
        if wings:
            inverse = np.asarray(transform.inverted())

            def wing_weights(points):
                return _wing_weights(points @ inverse[:3, :3].T + inverse[:3, 3], wings)
        else:
            wing_weights = None
        detail.extend(setae(scene, objects, rng, profile, eyes=[(center, radius) for _, center, radius in lenses],
                            wings=wing_weights))
    detail.extend(obj for obj, _, _ in lenses)
    return Subject(f'{label} on {support}', detail, tuple(aim), tuple(direction), magnification, sensor, habitat,
                   key_lift=.47, feature=tuple(feature), key_gain=.68)


def packed_flora(scene, record, rng, *, bark=None, ground=None):
    from _flora_assets import build

    objects = list(build(scene, record, rng))
    lower, upper = bounds(objects)
    span = upper - lower
    label = record.get("title", record.get("name", record["id"]))
    recipe = record.get("recipe") or {}
    fungus_form = recipe.get("form")
    shelf = record.get("attachment", recipe.get("attachment")) == "shelf"
    full_specimen = record.get("full_specimen_view", False)
    if bark is None:
        habitat = "meadow"
        camera_view = (-.30, -.89, .67)
        view = record.get("view", recipe.get("view", camera_view))
        if view[2] >= 0:
            stage(scene, "Soil supporting the plant", lower.z + .00006, max(.022, .72*max(span.x, span.y)), ground)
    elif full_specimen:
        habitat = "woodland"
        view = record.get("view", (-.38, -1, .48))
        stage(scene, "Ground beneath the complete fruiting body", lower.z + .035*span.z, .8, ground or bark)
    else:
        habitat = "woodland"
        contact = wooded(scene, rng, bark)
        if shelf:
            rear = -.0157
            position = Vector((0, rear - upper.y, contact(0, rear) - upper.z + .00048))
            camera_view = (-.32, -1, -.39)
        else:
            position = Vector((0, .002, contact(0, .002) - lower.z - .00031))
            camera_view = (-.31, -1, .13)
        view = record.get("view", recipe.get("view", camera_view))
        for obj in objects:
            if obj.parent not in objects:
                obj.location += position
        if fungus_form == "clubs":
            # Each stroma is a separate rooted form. Fit its own attachment
            # to the curved host surface instead of using a shared plane.
            bpy.context.view_layer.update()
            for obj in objects:
                points = (obj.matrix_world @ vertex.co for vertex in obj.data.vertices)
                base = min(points, key=lambda point: point.z)
                obj.location.z += contact(base.x, base.y) - base.z - .00024
        lower, upper = bounds(objects)
        span = upper - lower
    fraction = record.get("aim_fraction", recipe.get("aim_fraction", .66 if bark is None else .52))
    aim = lower.lerp(upper, .5)
    aim.z = lower.z + fraction*span.z
    if shelf:
        aim.y = lower.y + .30 * span.y
    fertile = [obj for obj in objects if obj.name.startswith(("Pore mouths", "Oyster lamellae", "Lamellae"))]
    context_view = full_specimen or record.get("context_view", False)
    underside = not context_view and bark is not None and (fungus_form in {"shelf", "oyster"} or
                                      fungus_form == "gilled" and rng.random() < .55)
    if underside and fertile:
        # Frame the first outward tier from below. Aim into its fertile
        # face to see between lamellae or into the actual open pore mouths.
        near, far = bounds(fertile[:1])
        aim = near.lerp(far, .5)
        aim.x += rng.uniform(-.13, .13)*(far.x - near.x)
        aim.y = near.y + .27*(far.y - near.y)
        aim.z = near.z + .16*(far.z - near.z)
        view = (view[0], view[1], rng.uniform(-1.48, -1.12))
    portrait = record.get("portrait", recipe.get("portrait", False))
    crop = record.get("crop_fraction", recipe.get("crop_fraction", .49 if portrait else 1))
    z_fraction = record.get("focus_z_fraction", recipe.get("focus_z_fraction", .54 if portrait else None))
    focus_min_z = lower.z + span.z*z_fraction if z_fraction is not None else None
    field = crop * max(span.x, span.y, .89*span.z)
    sensor = 36 if field > .026 else 23.5
    native_fungus = bark is not None and record['kind'] == 'mesh'
    if native_fungus and not shelf and not full_specimen:
        aim.z = max(aim.z, lower.z + .77*span.z)
    if record['id'] == 'poly-fern-02':
        aim.z = lower.z + .79*span.z
        view = (view[0], view[1], 1.22)
    aperture_view = rng.uniform(1.68, 2.16) if underside else rng.uniform(1.03, 1.27)
    m = min(3.05, max(aperture_view, rng.uniform(.68, .91)*sensor/(1000*field)))
    if context_view:
        # Keep the outer silhouette and its attachment in the composition.
        # The exact all-in-focus target still uses the same optical view.
        sensor = 36
        m = min(1.62, sensor/(1000*field*1.27))
        if not full_specimen:
            m = max(1., m)
    return Subject(label, objects, tuple(aim), tuple(view), m, sensor, habitat,
                   key_lift=-.21 if shelf else .61, focus_min_z=focus_min_z,
                   resolve_feature=not context_view,
                   key_gain=record.get('key_gain', .54 if bark is None else .83))


FLY_MOUNTS_MM = {
    "fly-head": (0,0,0),
    "fly-left-eye": (.232068007, .000000090, .089209992),
    "fly-right-eye": (.232068065, .000000090, .089209876),
    "fly-left-antenna": (.432702538, .066900697, .139512704),
    "fly-right-antenna": (.432682631, -.068003618, .139041222),
    "fly-thorax": (-.017156039, .000000079, -.000000116),
}


def fly_head(scene, assets, rng, support=None):
    from _arthropod_detail import setae as surface_setae

    cuticle = organic("Fruit fly cuticle", ((.046,.021,.009),(.33,.18,.075)), .49, .000060,
                      relief_m=.0000025, scattering_m=.000014, ior=1.54)
    pigment = organic("Pigmented ommatidial interior", ((.046,.0028,.0007),(.29,.022,.003)), .38, .000046,
                      scattering_m=.000009, ior=1.54)
    cornea = finish("Clear corneal lenslets", (.96,.88,.79), .16, transmission=1, ior=1.49)
    hair = finish("Setal cuticle", (.091,.045,.022), .42, ior=1.54)
    objects = {}
    for kind, shift in FLY_MOUNTS_MM.items():
        material = pigment if kind.endswith("eye") else cuticle
        obj = stl_mesh(scene, kind, assets.paths[kind], material)
        obj.location = Vector(shift) / 1000
        objects[kind] = obj
    bpy.context.view_layer.update()
    bristles = surface_setae(scene, [obj for name, obj in objects.items() if not name.endswith('eye')],
                            Random(rng.getrandbits(64)),
                            {'density_per_mm2': 14200, 'length_um': (7, 40),
                             'colors': ((.073,.037,.015),(.31,.19,.086),(.52,.38,.20))},
                            floor=-.0016)
    facet = compound_lens(cornea)
    lenslets, hairs = [], []
    for label, side in (("fly-left-eye", 1), ("fly-right-eye", -1)):
        eye = objects[label]
        coords = [vertex.co for vertex in eye.data.vertices]
        bvh = BVHTree.FromPolygons(coords, [poly.vertices for poly in eye.data.polygons], all_triangles=True)
        # In the upstream local mesh the outer compound-eye surface looks
        # laterally. Map each lattice position directly onto that surface.
        for i in range(-17, 18):
            for j in range(-20, 20):
                x = .0000132 * (i + (j % 2) * .5)
                z = .0000135 * j - .000022
                x += rng.uniform(-.00000062, .00000062)
                z += rng.uniform(-.00000075, .00000075)
                if (x / .000193)**2 + ((z + .000022) / .000243)**2 > 1:
                    continue
                location, normal, _, _ = bvh.ray_cast((x, side * .001, z), (0, -side, 0))
                if location is None:
                    continue
                position = location + eye.location
                rotation = normal.to_track_quat("Z", "Y").to_euler()
                size = rng.uniform(.94, 1.06)
                lenslets.append(instance(scene, facet, position + normal * .0000006,
                                         (size, size, rng.uniform(.68,.92)), rotation))
                if rng.random() < .76:
                    tangent = normal.cross(Vector((0,0,1))).normalized()
                    root = position + tangent * .0000062 - normal * .0000007
                    height = rng.uniform(.000012,.000024)
                    hairs.append(([root,root + normal*.55*height, root + normal*height + tangent*.21*height],
                                  [.0000014,.00000088,.00000020]))
    setae = link(scene, strands("Interommatidial setae", hairs, hair, sides=8, capped=True))
    stage(scene, "Specimen beneath the fruit fly", -.0017, .016, support)
    head = [obj for name, obj in objects.items() if name != "fly-thorax"]
    return Subject("micro-CT fruit fly head and eye", head + lenslets + [setae] + bristles,
                   (.00033,-.00019,.000065), (.68,-1,.20), rng.uniform(4.15,4.95), 6.4, "studio", key_gain=.68)


def wing_subject(scene, rng, support=None, cuticle=None):
    magnification = rng.uniform(5.1, 6.4)
    objects, target, normal = wing_scales(scene, .0046, .0037, rng, cuticle)
    stage(scene, "Support beneath the mounted wing", -.0011, .04, support)
    return Subject("overlapping butterfly wing scales along a vein", objects, target,
                   (rng.uniform(.23,.47), rng.uniform(-.47,-.24), 1), magnification, 13.2, "studio",
                   reflecting_normal=normal)


def captured_fly(scene, record, rng, support):
    obj, lower, upper = mount_splats(record, rng)
    span = upper - lower
    stage(scene, "Support beneath the reconstructed specimen", .00002, .15, support)
    aim = (span.x*rng.uniform(.14, .22), span.y*rng.uniform(-.08, .04), .55*span.z)
    view = (rng.uniform(.69, .94), -1, rng.uniform(.40, .62))
    sensor = 23.5
    field_mm = 1000*span.x*rng.uniform(.74, .90)
    return Subject(record["title"], [obj], aim, view, sensor/field_mm, sensor, "studio", key_gain=.54)


def backdrop(scene, kind, rng, floor_record=None, *, low_view=False):
    leaf = organic("Distant understory foliage", ((.014,.033,.004),(.16,.29,.050)), .61, .037)
    floor = (scanned_surface(floor_record, rng.uniform(.05, .40)) if floor_record else
             organic("Background soil and cover", ((.033,.021,.009),(.14,.103,.041)), .78, .068))
    tile = floor_record.get("tile_m", (.3, .3)) if floor_record else (.3, .3)
    base = -.15 if kind == "meadow" else -.095
    if not low_view:
        patch = [(-.26, -.025, base), (.22, -.035, base), (.28, .26, base), (-.24, .29, base)]
        surface(scene, "Local ground under the understory", patch, [(0, 1, 2, 3)], floor, tile)
    # Nearby leaves contribute real defocus and parallax against the
    # photographed canopy. Leave space for that environment between them.
    for _ in range(19):
        y = rng.uniform(.16,.76)
        x = rng.uniform(-.52,.52)
        z = base + rng.uniform(.02,.23)
        leaf_patch(scene, (x,y,z), rng.uniform(0,tau),
                   rng.uniform(.044,.14), rng.uniform(.027,.083), rng.uniform(-.035,.08), rng, leaf)


def axial_extent(objects, origin, forward, focus_min_z=None):
    """Project actual subject vertices into the declared camera coordinates."""
    coordinates = {}
    near, far = float("inf"), -float("inf")
    for obj in objects:
        data = obj.data
        if data not in coordinates:
            vertices = np.empty(len(data.vertices)*3, dtype=np.float32)
            data.vertices.foreach_get("co", vertices)
            coordinates[data] = vertices.reshape(-1, 3)
        transform = obj.matrix_world
        vertices = coordinates[data]
        if focus_min_z is not None:
            z_axis = np.asarray(transform[2][:3], dtype=np.float32)
            vertices = vertices[(vertices @ z_axis) + transform.translation.z >= focus_min_z]
            if not len(vertices):
                continue
        normal = np.asarray(transform.to_3x3().transposed() @ forward, dtype=np.float32)
        distances = vertices @ normal
        base = forward.dot(transform.translation - origin)
        # Plane surfaces such as petals have analytic shell thickness in metres.
        thickness = sum(modifier.thickness for modifier in obj.modifiers if modifier.type == "SOLIDIFY")
        near = min(near, base + float(distances.min()) - thickness/2)
        far = max(far, base + float(distances.max()) + thickness/2)
    return near, far


def wing_lighting(scene, camera, target, direction, distance, field, rng, assets, environment, normal):
    """Light the lamina with a grazing key and a smaller strip reflection."""
    right = camera.rotation_quaternion @ Vector((1, 0, 0))
    up = camera.rotation_quaternion @ Vector((0, 1, 0))
    light_distance = max(distance * .43, field * 1.8)
    side = rng.choice((-1, 1))
    key = .78*normal - .94*side*right + rng.uniform(.32, .47)*up
    key_position = target + light_distance * key.normalized()
    width = light_distance * rng.uniform(.44, .58)
    power = light_distance**2 * rng.uniform(25, 29)
    area(scene, "Raking macro diffuser", key_position, target, power, width, (1, .98, .94), rectangle=True)

    # Place the narrow strip off the mean reflection direction. Only the
    # scales that tilt into that lobe should catch its strongest reflection.
    reflected = 2 * normal.dot(direction) * normal - direction
    strip = reflected + side*rng.uniform(.19, .34)*right + rng.uniform(-.19, -.04)*up
    strip_position = target + light_distance * strip.normalized()
    strip_width = light_distance * rng.uniform(.18, .24)
    strip_power = light_distance**2 * rng.uniform(2.1, 3.7)
    area(scene, "Reflected strip", strip_position, target, strip_power, strip_width, (.96, .98, 1), rectangle=True)

    image, visible, background, lighting = assets.environment(environment, macro=True)
    ambient = lighting * rng.uniform(.13, .21)
    angle = rng.uniform(-tau/2, tau/2)
    configure_environment(scene, image, visible, angle, background * .67, ambient)
    return {
        "lighting_profile": "raking macro diffuser and reflected strip",
        "key_position_m": list(key_position), "key_diffuser_width_m": width,
        "key_radiant_power_w": power, "strip_position_m": list(strip_position),
        "strip_width_m": strip_width, "strip_radiant_power_w": strip_power,
        "ambient_strength": ambient, "background_hdri": environment, "lighting_yaw_rad": angle,
    }


def nature_lighting(scene, camera, subject, target, direction, distance, field, rng, assets, environment):
    if subject.reflecting_normal is not None:
        return wing_lighting(scene, camera, target, direction, distance, field, rng, assets,
                             environment, Vector(subject.reflecting_normal))

    studio = subject.habitat == "studio"
    profile = rng.choice(("diffused frontal flash", "oblique canopy lighting", "reflected sidelighting"))
    right = camera.rotation_quaternion @ Vector((1, 0, 0))
    up = camera.rotation_quaternion @ Vector((0, 1, 0))
    light_distance = max(distance * .43, field * 1.8)
    side = rng.choice((-1, 1))
    lateral, size, intensity = {
        "diffused frontal flash": (.39, .83, 28),
        "oblique canopy lighting": (.78, 1.29, 34),
        "reflected sidelighting": (.97, .94, 39),
    }[profile]
    lift = subject.key_lift + rng.uniform(-.09, .12)
    key_position = target + light_distance * (direction + side*lateral*right + lift*up)
    intensity *= subject.key_gain
    key_color = rng.choice(((1, .94, .86), (1, .99, .95), (.89, .94, 1)))
    area(scene, "Primary macro diffuser", key_position, target, light_distance**2 * intensity,
         light_distance * size, key_color, rectangle=True)
    image, visible, background, lighting = assets.environment(environment, macro=True)
    angle = rng.uniform(-tau/2, tau/2)
    fill = rng.uniform(.47, .67) if studio else rng.uniform(.40, .64)
    ambient = lighting * fill
    background_gain = rng.uniform(.62, .89)
    if subject.feature is not None:
        background_gain *= .62
    configure_environment(scene, image, visible, angle, background * background_gain, ambient)
    rim = target + light_distance * (-.74*direction - .78*side*right + .42*up)
    rim_power = rng.uniform(.8, 3.4) if studio else rng.uniform(1.3, 5.7)
    area(scene, "Subtle reflected edge light", rim, target, light_distance**2 * rim_power,
         light_distance *.68, (1, .86, .66))
    if not studio:
        # Light the background with a diffuse patch of transmitted canopy
        # light. Directional key spill and the environment set front fill.
        foliage = target + Vector((rng.uniform(-.32, .33), rng.uniform(.36, .62), .07))
        area(scene, "Light through a gap in the canopy", foliage + Vector((.16, .09, .37)), foliage,
             rng.uniform(.75, 3.8), rng.uniform(.34, .63), (.85, .92, .72))
    return {"lighting_profile": profile, "key_position_m": list(key_position),
            "key_radiant_power_w": light_distance**2 * intensity, "ambient_strength": ambient,
            "background_hdri": environment, "lighting_yaw_rad": angle}


def compose_nature(scene, assets, style, spec):
    seed, scenario = spec["seed"], spec["scenario"]
    rng = Random(f"BokehForge subject geometry {seed} {scenario}")
    ingredients = style.get("ingredients", {})

    def selected(role):
        name = ingredients.get(role)
        return assets.paths[name] if name else None

    ground = selected("meadow-ground") or selected("woodland-ground")
    bark = selected("macro-bark-support") or selected("woodland-bark") or selected("macro-wood-support")
    board = selected("studio-surface") or selected("aggregate-surface") or selected("rock-surface")
    if scenario == "field-macro":
        record = selected("field-plant")
        subject = (packed_flora(scene, record, rng, ground=ground) if record else
                   plants(scene, rng, foliage_only=bool(rng.randrange(2))))
    elif scenario == "fungi":
        record = selected("fungus-form") or selected("fungus-hero")
        bark = bark or assets.paths["bark"]
        subject = (packed_flora(scene, record, rng, bark=bark, ground=ground) if record else fungi(scene, rng, bark))
    elif scenario == "insects":
        record = selected("mounted-insect")
        if record:
            subject = packed_insect(scene, record, rng, board, bark, selected("insect-flower-petals"))
        else:
            name, = style["specimens"]
            subject = mounted_insect(scene, assets.paths[name], name, rng, board)
    elif extreme_subject(seed) == "fly-head":
        record = selected("captured-fly")
        subject = captured_fly(scene, record, rng, board) if record else fly_head(scene, assets, rng, board)
    else:
        subject = wing_subject(scene, rng, board, selected("wing-cuticle"))
    if subject.habitat in {"meadow", "woodland"} and subject.magnification >= 1:
        backdrop(scene, subject.habitat, Random(f"BokehForge background {seed}"), ground,
                 low_view=subject.direction[2] < 0 or subject.feature is not None)

    capture_rng = Random(f"BokehForge camera and light {seed}")
    target = Vector(subject.aim)
    direction = Vector(subject.direction).normalized()
    jitter = .065 if subject.feature is not None else .16
    direction.rotate(Matrix.Rotation(capture_rng.uniform(-jitter, jitter), 3, "Z"))
    bpy.context.view_layer.update()
    surfaces = [(obj, obj.matrix_world) for obj in subject.objects if obj.type == "MESH" and obj.data.polygons]
    if subject.resolve_feature:
        target = feature_target(surfaces, target, direction)
    camera_data = bpy.data.cameras.new("Physical capture camera")
    camera = link(scene, bpy.data.objects.new("Physical capture camera", camera_data))
    camera.rotation_mode = "QUATERNION"
    camera.rotation_quaternion = (-direction).to_track_quat("-Z", "Y")
    m, sensor = subject.magnification, subject.sensor_mm
    field = sensor / (1000*m)
    focal = 65 if m >= 2 else 90
    if m >= 3:
        nominal = capture_rng.choice((3.5,4.0,5.6))
    else:
        nominal = capture_rng.choice((5.6,7.1,8.0))
    distance = configure_camera(camera_data, focal, sensor, m, nominal)
    camera_data.dof.aperture_blades = capture_rng.choice((0, 7, 9))
    projection = {"physical_focal_length_mm": focal, "nominal_f_number": nominal,
                  "capture_mode": "axial rail" if m >= 2 else "fixed camera"}
    if m >= 2:
        projection["travel_at_m"] = distance
        projection["rail_runout_slope"] = [capture_rng.uniform(-.0016, .0016) for _ in range(2)]
    shift = .013 if subject.feature is not None else .041
    camera_data.shift_x = capture_rng.uniform(-shift, shift)
    camera_data.shift_y = capture_rng.uniform(-.029, .032) if subject.feature is None else capture_rng.uniform(-.009, .010)
    camera_data.clip_start = .002
    camera_data.clip_end = 12
    camera.location = target + direction * distance
    scene.camera = camera
    bpy.context.view_layer.update()
    cloud = next((obj for obj in subject.objects if obj.type == "POINTCLOUD"), None)
    if cloud is not None:
        near, far = splat_depth_range(scene, camera, cloud)
    else:
        near, far = framed_depths(scene, camera, surfaces, minimum_z=subject.focus_min_z)
        if near > far:
            near, far = axial_extent(subject.objects, camera.location, -direction)
    depth_range = [max(camera_data.clip_start, near), far]
    lighting = nature_lighting(scene, camera, subject, target, direction, distance, field, capture_rng, assets,
                               ingredients[f"{subject.habitat}-hdri"])
    records = dict.fromkeys((*style.get("specimens", ()), *ingredients.values()))
    provenance = ("id", "source", "license", "credit", "lineage", "revision", "units_m",
                  "extent_m", "kind", "format", "recipe")
    metadata = {
        **projection, **lighting, "subject": subject.name, "habitat": subject.habitat, "magnification": m,
        "object_field_width_m": field, "target_depth_m": depth_range, "camera_location_m": list(camera.location),
        "camera_target_m": list(target), "camera_shift": [camera_data.shift_x, camera_data.shift_y],
        "asset_roles": ingredients,
        "specimen_sources": [{key: assets.paths[name][key] for key in provenance if key in assets.paths[name]}
                             for name in records],
    }
    if subject.feature is not None:
        metadata["anatomical_target_m"] = list(subject.feature)
    if cloud is not None:
        metadata["subject_representation"] = "3D Gaussian splats"
        metadata["gaussian_count"] = len(cloud.data.points)
    if subject.focus_min_z is not None:
        metadata["target_min_world_z_m"] = subject.focus_min_z
    return camera, metadata
