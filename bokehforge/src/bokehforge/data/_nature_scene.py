"""Construct one nature scene and physical capture from a seed."""

from dataclasses import dataclass
from math import asin, atan2, cos, pi, sin, sqrt, tan, tau
from random import Random

import bmesh
import bpy
import numpy as np
from mathutils import Euler, Matrix, Vector
from mathutils.bvhtree import BVHTree

from _macro_models import finish, mesh, strands
from _nature_geometry import (
    bark_material, bracket_pores, compound_lens, corolla, ellipsoid, gilled_cap, instance, leaf_patch, link,
    organic, stl_mesh, wing_scales,
)
from _photo_scene import area
from _procedural_models import extreme_subject, reflected_subject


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


def world(scene, color, energy):
    environment = bpy.data.worlds.new("Diffuse natural environment")
    environment.use_nodes = True
    background = environment.node_tree.nodes.get("Background")
    background.inputs["Color"].default_value = (*color, 1)
    background.inputs["Strength"].default_value = energy
    scene.world = environment


def plane(scene, name, z, extent, material):
    vertices = [(x, y, z) for x, y in ((-extent, -extent), (extent, -extent), (extent, extent), (-extent, extent))]
    return link(scene, mesh(name, vertices, [(0, 1, 2, 3)], material))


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
                   min(1.13, .72 * .036 / (2 * radius)), 36, "meadow")


def wooded(scene, rng, bark_record):
    bark = bark_material(bark_record, rng.uniform(.03,.72))
    moss = organic("Shaded moss", ((.020,.039,.007), (.14,.21,.045)), .63, .0025, relief_m=.00010)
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
    for face in log.data.polygons:
        angles = [turns[index] for index in face.vertices]
        crosses_seam = max(angles) - min(angles) > .5
        for loop, index, turn in zip(face.loop_indices, face.vertices, angles, strict=True):
            turn += int(crosses_seam and turn < .5)
            uv.data[loop].uv = (2*turn + texture_phase, log.data.vertices[index].co.x / .11)
    log.data.update()
    paths = []
    for i in range(74):
        index = i // 2
        x = -(1 if i % 2 else -1) * rng.uniform(.016, .067)
        y = rng.uniform(-.006,.021)
        z = -.013 + .019 * sqrt(max(.04, 1 - (x / .080)**2 - ((y-.008)/.026)**2))
        reach = rng.uniform(.0014,.0061)
        scale = rng.uniform(.00013,.00031)
        paths.append(([(x,y,z),(x+.15*reach,y+.17*reach,z+.56*reach),
                       (x+.50*reach,y+.30*reach,z+reach)], [scale,scale*.71,scale*.20]))
        if index % 3 == 0:
            paths.append(([(x,y,z),(x-.11*reach,y-.27*reach,z+.30*reach),(x-.38*reach,y-.41*reach,z+.45*reach)],
                          [scale*.74,scale*.46,scale*.12]))
    link(scene, strands("Living moss on the wood surface", paths, moss, sides=6))


def fungi(scene, rng, bark_record):
    # Keep morphology independent of the ingredients of the host.
    form = rng.randrange(3)
    wooded(scene, rng, bark_record)
    if form == 0:
        tissue = organic("Pore walls and young margin", ((.40,.31,.21), (.82,.72,.53)), .62, .00084,
                         relief_m=.000013, scattering_m=.00025)
        cap = organic("Weathered shelf fungus", ((.045,.018,.007), (.32,.141,.049)), .43, .0019,
                      relief_m=.000038, scattering_m=.00010)
        width, depth = rng.uniform(.017,.023), rng.uniform(.008,.012)
        # Compute the local log surface at the shared rear shelf margin.
        contact_y = -.0125
        log_top = -.013 + .019 * sqrt(1 - ((contact_y - .008) / .026)**2)
        center = (0, contact_y - depth/2, log_top - .0039)
        plates = bracket_pores(scene, center, width, depth, rng.uniform(.00024,.00037), rng, tissue, cap)
        # The rear upper margin grows into the face of the log.
        aim = (0, center[1] - .25*depth, center[2])
        return Subject("bracket fungus with open pore tubes", plates, aim, (-.34,-1,-.42),
                       .73 * .0235 / width, 23.5, "woodland", key_lift=-.21)

    color = rng.choice([((.12,.048,.022),(.55,.27,.10)), ((.26,.10,.079),(.70,.37,.24)),
                        ((.30,.23,.17),(.76,.64,.45))])
    cap = organic("Pileus cuticle", color, rng.uniform(.32,.48), .0031,
                  relief_m=.000041, scattering_m=.00028)
    tissue = organic("Gill tissue and stipe", ((.33,.23,.16),(.71,.58,.42)), .60, .0017,
                     relief_m=.000013, scattering_m=.00051)
    radius = rng.uniform(.010,.015)
    height = rng.uniform(.014,.022)
    objects = gilled_cap(scene, (0,.008,.0053), radius, height, rng, cap, tissue)
    knot = organic("Weathered wood knot", ((.048,.027,.018),(.19,.12,.061)), .58, .0031, relief_m=.00015)
    socket = ellipsoid("Small attached wood knot", knot)
    for side in (-1, 1):
        x = radius * side * rng.uniform(1.33,1.65)
        y = rng.uniform(.013,.019) + (side + 1) * .0035
        z = -.013 + .019 * sqrt(1 - (x / .080)**2 - ((y-.008)/.026)**2)
        instance(scene, socket, (x,y,z), (.0024,.0020,.0011))
        gilled_cap(scene, (x,y,z), radius * rng.uniform(.45,.63), height * rng.uniform(.40,.71), rng, cap, tissue)
    aim = (0,.008,.0058 + height * .71)
    return Subject("gilled mushroom cluster on wood", objects, aim, (-.28,-1,-.12),
                   .70 * .036 / (2 * radius), 36, "woodland")


def mounted_insect(scene, record, name, rng):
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
    mat = organic("Matte specimen board", ((.016,.018,.013),(.065,.072,.053)), .79, .0012,
                  relief_m=.000014)
    plane(scene, "Specimen stage", pin_base.z, .16, mat)
    aim = rotation @ (Vector(target) * .001)
    direction = rotation @ Vector(direction)
    return Subject(f"{label} on an entomology pin", [obj], tuple(aim), tuple(direction), magnification, sensor, "studio")


FLY_MOUNTS_MM = {
    "fly-head": (0,0,0),
    "fly-left-eye": (.232068007, .000000090, .089209992),
    "fly-right-eye": (.232068065, .000000090, .089209876),
    "fly-left-antenna": (.432702538, .066900697, .139512704),
    "fly-right-antenna": (.432682631, -.068003618, .139041222),
    "fly-thorax": (-.017156039, .000000079, -.000000116),
}


def fly_head(scene, assets, rng):
    cuticle = organic("Fruit fly cuticle", ((.087,.039,.018),(.37,.19,.074)), .35, .00016,
                      relief_m=.0000017, scattering_m=.000016, ior=1.54)
    pigment = organic("Pigmented ommatidial interior", ((.10,.008,.001),(.38,.047,.004)), .28, .000083,
                      scattering_m=.000010, ior=1.54)
    cornea = finish("Clear corneal lenslets", (1,1,1), .09, transmission=1, ior=1.49)
    hair = finish("Setal cuticle", (.091,.045,.022), .42, ior=1.54)
    objects = {}
    for kind, shift in FLY_MOUNTS_MM.items():
        material = pigment if kind.endswith("eye") else cuticle
        obj = stl_mesh(scene, kind, assets.paths[kind], material)
        obj.location = Vector(shift) / 1000
        objects[kind] = obj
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
                if (x / .000193)**2 + ((z + .000022) / .000243)**2 > 1:
                    continue
                location, normal, _, _ = bvh.ray_cast((x, side * .001, z), (0, -side, 0))
                if location is None:
                    continue
                position = location + eye.location
                rotation = normal.to_track_quat("Z", "Y").to_euler()
                lenslets.append(instance(scene, facet, position + normal * .0000012, (1,1,1), rotation))
                if rng.random() < .76:
                    tangent = normal.cross(Vector((0,0,1))).normalized()
                    root = position + tangent * .0000062 - normal * .0000007
                    height = rng.uniform(.000012,.000024)
                    hairs.append(([root,root + normal*.55*height, root + normal*height + tangent*.21*height],
                                  [.0000014,.00000088,.00000020]))
    setae = link(scene, strands("Interommatidial setae", hairs, hair, sides=8, capped=True))
    plane(scene, "Dark matte relief stage", -.0017, .016, finish("Matte stage", (.028,.019,.014), .87))
    head = [obj for name, obj in objects.items() if name != "fly-thorax"]
    return Subject("micro-CT fruit fly head and eye", head + lenslets + [setae], (.00033,-.00019,.000065),
                   (.68,-1,.20), rng.uniform(4.15,4.95), 6.4, "studio")


def measured_pollen(scene, assets, name, rng):
    material = organic("Pollen exine", ((.21,.10,.024),(.67,.40,.13)), .43, 3.8e-6,
                       scattering_m=2.2e-6, transmission=.10, relief_m=.12e-6)
    grain = stl_mesh(scene, name, assets.paths[name], material)
    points = [vertex.co.copy() for vertex in grain.data.vertices]
    center = Vector([(min(p[i] for p in points) + max(p[i] for p in points)) / 2 for i in range(3)])
    for vertex in grain.data.vertices:
        vertex.co -= center
    grain.data.update()
    vertices = np.array([p - center for p in points], dtype=np.float32)

    def seat(x, y, scale, angles):
        rotation = Euler(angles)
        up = np.asarray(rotation.to_matrix()[2])
        z = -scale*float(np.min(vertices @ up))
        return instance(scene, grain, (x,y,z), (scale,)*3, angles)

    # The golden-angle layout with up to 23 points has unit minimum spacing.
    # Bound jitter against a sphere enclosing the largest rotated specimen.
    spacing = 2.45 * 1.14 * float(np.linalg.norm(vertices, axis=1).max())
    phase = rng.uniform(0, tau)
    objects = [seat(0,0,1,(.12,-.14,0))]
    support = organic("Matte reflected-light mount", ((.033,.034,.029),(.078,.071,.057)), .79, 24e-6, relief_m=.21e-6)
    plane(scene, "Dry microscope stage", 0, .003, support)
    for i in range(1, rng.randrange(14, 24)):
        r = spacing * sqrt(i)
        a = 2.399963229728653 * i + phase
        jitter = rng.uniform(0, .08 * spacing)
        angle = rng.uniform(0, tau)
        x, y = r*cos(a) + jitter*cos(angle), r*sin(a) + jitter*sin(angle)
        scale = rng.uniform(.82,1.14)
        objects.append(seat(x,y,scale,(rng.uniform(-.64,.64),rng.uniform(-.64,.64),rng.uniform(0,tau))))
    bpy.data.objects.remove(grain)
    return Subject(name + " grains on a dry reflected-light mount", objects, (0,0,11e-6), (.033,-.046,1),
                   20, 4.8, "objective")


def scale_subject(scene, rng, objective):
    if objective:
        width, length = .00072, .00058
        magnification, sensor = 10, 8.8
    else:
        width, length = .0031, .0023
        magnification, sensor = rng.uniform(3.8,4.8), 13.2
    objects = wing_scales(scene, width, length, rng)
    plane(scene, "Dark card beneath the mounted wing", -.00018, .04, finish("Matte card", (.032,.029,.023), .80))
    return Subject("layered butterfly wing scales on membrane", objects, (0,0,.000013),
                   (.14,-.16,1), magnification, sensor, "objective" if objective else "studio")


def backdrop(scene, kind, rng):
    leaf = organic("Distant understory foliage", ((.014,.033,.004),(.16,.29,.050)), .61, .037)
    floor = organic("Background soil and cover", ((.033,.021,.009),(.14,.103,.041)), .78, .068)
    base = -.10 if kind == "meadow" else -.034
    if kind == "meadow":
        plane(scene, "Background ground", base, 4, floor)
    else:
        bank_ground = [(-4, .035, base), (4, .035, base), (4, 4, base), (-4, 4, base)]
        link(scene, mesh("Ground behind the log", bank_ground, [(0, 1, 2, 3)], floor))
    # Build a partly shaded rising bank behind the subject. This puts
    # separable, illuminated foliage into the defocused field above ground.
    bank_vertices = []
    for y, z in ((.12,base),(.34,base+.05),(.56,base+.16),(.91,base+.36),(1.45,base+.61),(2.2,base+1.3)):
        for i in range(13):
            x = i*.31 - 1.86
            bank_vertices.append((x,y,z + .046*sin(i*.71+y*8)*min(y*2,1)))
    bank_faces = [(a,a+1,a+14,a+13) for j in range(5) for i in range(12) for a in (13*j+i,)]
    link(scene, mesh("Rising understory bank", bank_vertices, bank_faces, floor, smooth=True))
    for i in range(33):
        y = rng.uniform(.21,1.22)
        x = rng.uniform(-1.1,1.1)
        z = base + (.32*y) + rng.uniform(.02,.27)
        leaf_patch(scene, (x,y,z), rng.uniform(0,tau),
                   rng.uniform(.057,.26), rng.uniform(.031,.13), rng.uniform(-.052,.14), rng, leaf)


def axial_extent(objects, origin, forward):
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
        normal = np.asarray(transform.to_3x3().transposed() @ forward, dtype=np.float32)
        distances = coordinates[data] @ normal
        base = forward.dot(transform.translation - origin)
        # Plane surfaces such as petals have analytic shell thickness in metres.
        thickness = sum(modifier.thickness for modifier in obj.modifiers if modifier.type == "SOLIDIFY")
        near = min(near, base + float(distances.min()) - thickness/2)
        far = max(far, base + float(distances.max()) + thickness/2)
    return near, far


def compose_nature(scene, assets, style, spec):
    seed, scenario = spec["seed"], spec["scenario"]
    rng = Random(f"BokehForge subject geometry {seed} {scenario}")
    if scenario == "field-macro":
        subject = plants(scene, rng, foliage_only=bool(rng.randrange(2)))
    elif scenario == "fungi":
        subject = fungi(scene, rng, assets.paths["bark"])
    elif scenario == "insects":
        name, = style["specimens"]
        subject = mounted_insect(scene, assets.paths[name], name, rng)
    elif scenario == "extreme-macro":
        subject = fly_head(scene, assets, rng) if extreme_subject(seed) == "fly-head" else scale_subject(scene, rng, False)
    elif reflected_subject(seed) == "pollen":
        subject = measured_pollen(scene, assets, style["specimens"][0], rng)
    else:
        subject = scale_subject(scene, rng, True)
    if subject.habitat in {"meadow", "woodland"}:
        backdrop(scene, subject.habitat, Random(f"BokehForge background {seed}"))

    capture_rng = Random(f"BokehForge camera and light {seed}")
    target = Vector(subject.aim)
    direction = Vector(subject.direction).normalized()
    direction.rotate(Matrix.Rotation(capture_rng.uniform(-.16,.16), 3, "Z"))
    camera_data = bpy.data.cameras.new("Physical capture camera")
    camera = link(scene, bpy.data.objects.new("Physical capture camera", camera_data))
    camera.rotation_mode = "QUATERNION"
    camera.rotation_quaternion = (-direction).to_track_quat("-Z", "Y")
    m, sensor = subject.magnification, subject.sensor_mm
    field = sensor / (1000*m)
    projection = {}
    if subject.habitat == "objective":
        distance = .020 if m == 20 else .034
        na = .40 if m == 20 else .28
        tangent = tan(asin(na))
        camera_data.type = "ORTHO"
        camera_data.ortho_scale = field
        # Cycles uses r = 1 / (2 * fstop) for an orthographic camera.
        camera_data.dof.aperture_fstop = 1 / (2 * distance * tangent)
        projection = {"cone_tangent": tangent, "objective_na": na, "working_distance_m": distance,
                      "travel_at_m": distance, "capture_mode": "objective stage",
                      "blur_m": .305 * 460e-9 / na}
    else:
        focal = 65 if m >= 2 else 90
        if m >= 3:
            nominal = capture_rng.choice((3.5,4.0,5.6))
        else:
            nominal = capture_rng.choice((5.6,7.1,8.0))
        distance = focal * (1 + 1 / m) / 1000
        camera_data.lens = focal * (1+m)
        camera_data.dof.aperture_fstop = nominal * (1+m)
        camera_data.dof.aperture_blades = capture_rng.choice((0, 7, 9))
        projection = {"physical_focal_length_mm": focal, "nominal_f_number": nominal,
                      "capture_mode": "axial rail" if m >= 2 else "fixed camera"}
        if m >= 2:
            projection["travel_at_m"] = distance
            projection["rail_runout_slope"] = [capture_rng.uniform(-.0016, .0016) for _ in range(2)]
    camera_data.sensor_fit, camera_data.sensor_width = "HORIZONTAL", sensor
    camera_data.clip_start = .00008 if subject.habitat == "objective" else .002
    camera_data.clip_end = 12
    camera.location = target + direction * distance
    scene.camera = camera
    bpy.context.view_layer.update()
    near, far = axial_extent(subject.objects, camera.location, -direction)
    depth_range = [max(camera_data.clip_start, near), far]
    world(scene, (.68,.77,.91) if subject.habitat != "studio" else (.80,.86,.96),
          .42 if subject.habitat in {"meadow","woodland"} else .14)
    right = camera.rotation_quaternion @ Vector((1,0,0))
    up = camera.rotation_quaternion @ Vector((0,1,0))
    light_distance = max(distance * .52, field * 2.6)
    color = capture_rng.choice(((1,.91,.76),(.82,.92,1),(1,.98,.91)))
    key = target + direction * light_distance + light_distance * (right * .54 + up * subject.key_lift)
    area(scene, "Main diffused source", key, target, light_distance**2 * 20, light_distance * .89, color,
         rectangle=True)
    rim = target - direction * light_distance * .53 - right * light_distance * .74 + up * light_distance * .54
    area(scene, "Quiet backlight", rim, target, light_distance**2 * capture_rng.uniform(3,10),
         light_distance * .83, (1,.87,.58))
    metadata = {
        **projection, "subject": subject.name, "habitat": subject.habitat, "magnification": m,
        "object_field_width_m": field, "target_depth_m": depth_range, "camera_location_m": list(camera.location),
        "camera_target_m": list(target),
        "specimen_sources": [{key: value for key, value in assets.paths[name].items()
                              if key not in {"asset", "path", "size", "color", "height", "roughness"}}
                             for name in style["specimens"]],
    }
    return camera, metadata
