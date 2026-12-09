"""Metric geometry and materials for Bokehforge Synth's nature scenes in Blender."""

from math import cos, pi, sin, sqrt, tau
from pathlib import Path

import bpy
from mathutils import Matrix, Vector
import numpy as np

from _macro_models import finish, mesh, strands
from _surface_detail import detail_normal


def link(scene, obj):
    scene.collection.objects.link(obj)
    return obj


def organic(name, colors, roughness, texture_m, *, relief_m=0, scattering_m=0, transmission=0, ior=1.45):
    material = finish(name, colors[0], roughness, transmission=transmission, ior=ior)
    graph = material.node_tree
    shader = graph.nodes.get("Principled BSDF")
    shader.inputs["Subsurface Weight"].default_value = .24 if scattering_m else 0
    shader.inputs["Subsurface Scale"].default_value = scattering_m
    coordinates = graph.nodes.new("ShaderNodeNewGeometry")
    variation = graph.nodes.new("ShaderNodeTexNoise")
    variation.inputs["Scale"].default_value = 1 / texture_m
    variation.inputs["Detail"].default_value = 3
    graph.links.new(coordinates.outputs["Position"], variation.inputs["Vector"])
    color = graph.nodes.new("ShaderNodeValToRGB")
    color.color_ramp.elements[0].position = .20
    color.color_ramp.elements[0].color = (*colors[0], 1)
    color.color_ramp.elements[1].position = .82
    color.color_ramp.elements[1].color = (*colors[1], 1)
    graph.links.new(variation.outputs["Fac"], color.inputs["Fac"])
    graph.links.new(color.outputs["Color"], shader.inputs["Base Color"])
    if relief_m:
        microstructure = graph.nodes.new("ShaderNodeTexNoise")
        microstructure.inputs["Scale"].default_value = 1 / (relief_m * 11)
        microstructure.inputs["Detail"].default_value = 2
        graph.links.new(coordinates.outputs["Position"], microstructure.inputs["Vector"])
        bump = graph.nodes.new("ShaderNodeBump")
        bump.inputs["Distance"].default_value = relief_m
        bump.inputs["Strength"].default_value = .32
        graph.links.new(microstructure.outputs["Fac"], bump.inputs["Height"])
        graph.links.new(bump.outputs["Normal"], shader.inputs["Normal"])
    return material


def scanned_surface(record, wetness=0):
    """Relight a metric PBR tile using its UV chart and authored surface wetness."""
    material = finish(record.get("id", "Scanned substrate"), (.11, .067, .034), .62)
    graph = material.node_tree
    shader = graph.nodes.get("Principled BSDF")
    uv = graph.nodes.new("ShaderNodeTexCoord").outputs["UV"]
    textures = {}
    for role in ("color", "roughness", "normal", "height"):
        if role not in record:
            continue
        texture = graph.nodes.new("ShaderNodeTexImage")
        texture.image = bpy.data.images.load(record[role], check_existing=True)
        if role != "color":
            texture.image.colorspace_settings.name = "Non-Color"
        graph.links.new(uv, texture.inputs["Vector"])
        textures[role] = texture.outputs["Color"]
    gain = graph.nodes.new("ShaderNodeVectorMath")
    gain.operation = "SCALE"
    gain.inputs["Scale"].default_value = 1 - .36 * wetness
    graph.links.new(textures["color"], gain.inputs[0])
    graph.links.new(gain.outputs["Vector"], shader.inputs["Base Color"])
    if "roughness" in textures:
        gloss = graph.nodes.new("ShaderNodeMath")
        gloss.operation = "MULTIPLY"
        gloss.inputs[1].default_value = 1 - .36 * wetness
        graph.links.new(textures["roughness"], gloss.inputs[0])
        graph.links.new(gloss.outputs[0], shader.inputs["Roughness"])
    else:
        shader.inputs["Roughness"].default_value = record.get("roughness_value", .78) * (1 - .36 * wetness)
    shader.inputs["Coat Weight"].default_value = .28 * wetness
    shader.inputs["Coat Roughness"].default_value = .24
    shader.inputs["Coat IOR"].default_value = 1.333
    # A provider's normal and height frequently encode the same relief.
    normal = None
    if "normal" in textures:
        conversion = graph.nodes.new("ShaderNodeNormalMap")
        conversion.inputs["Strength"].default_value = .83
        graph.links.new(textures["normal"], conversion.inputs["Color"])
        normal = conversion.outputs["Normal"]
    elif "height" in textures:
        bump = graph.nodes.new("ShaderNodeBump")
        bump.inputs["Distance"].default_value = record.get("relief_m", .0011)
        graph.links.new(textures["height"], bump.inputs["Height"])
        normal = bump.outputs["Normal"]
    normal = detail_normal(graph, uv, record, normal, wetness=wetness)
    if normal is not None:
        graph.links.new(normal, shader.inputs["Normal"])
    return material


def shell(obj, thickness):
    modifier = obj.modifiers.new("Physical wall thickness", "SOLIDIFY")
    modifier.thickness = thickness
    modifier.offset = 0
    return obj


def grid(name, at, rows, columns, material, *, uv_at=None):
    vertices = [at(i / (rows - 1), 2 * j / (columns - 1) - 1)
                for i in range(rows) for j in range(columns)]
    faces = [(i * columns + j, (i + 1) * columns + j,
              (i + 1) * columns + j + 1, i * columns + j + 1)
             for i in range(rows - 1) for j in range(columns - 1)]
    uv = (None if uv_at is None else
          [uv_at(i / (rows - 1), j / (columns - 1)) for i in range(rows) for j in range(columns)])
    return mesh(name, vertices, faces, material, uv=uv, smooth=True)


def ellipsoid(name, material, *, rings=12, sides=20):
    # Unit geometry can be instanced for seeds, anthers and surface droplets.
    vertices = [(0, 0, 1)]
    for i in range(1, rings):
        pitch = pi * i / rings
        for j in range(sides):
            angle = tau * j / sides
            vertices.append((sin(pitch) * cos(angle), sin(pitch) * sin(angle), cos(pitch)))
    bottom = len(vertices)
    vertices.append((0, 0, -1))
    faces = [(0, 1 + i, 1 + (i + 1) % sides) for i in range(sides)]
    for j in range(rings - 2):
        start = 1 + j * sides
        for i in range(sides):
            a, b = start + i, start + (i + 1) % sides
            faces.append((a, a + sides, b + sides, b))
    faces.extend((bottom, bottom - sides + (i + 1) % sides, bottom - sides + i) for i in range(sides))
    return mesh(name, vertices, faces, material, smooth=True)


def compound_lens(material):
    # An 8 µm biconvex facet with 11 µm curvature radii, fitted to a
    # hexagonal aperture. The two caps meet at the supporting cuticle.
    curvature, apex, apothem = 11e-6, 4e-6, 6.55e-6

    def surface(s, t, sign):
        angle = pi * (t + 1)
        rim_m = apothem / cos((angle + pi/6) % (pi/3) - pi/6)
        r = s * rim_m
        z = apex - curvature + sqrt(curvature**2 - r*r)
        return Vector((r*cos(angle), r*sin(angle), sign*z))

    sides = 18
    profile = [(i/6, 1) for i in range(1, 7)] + [(i/6, -1) for i in range(6, 0, -1)]
    vertices = [surface(s, 2*j/sides - 1, sign) for s, sign in profile for j in range(sides)]
    faces = [(i*sides + j, (i+1)*sides + j, (i+1)*sides + (j+1) % sides, i*sides + (j+1) % sides)
             for i in range(len(profile)-1) for j in range(sides)]
    faces.extend((tuple(range(sides)), tuple(range(len(vertices)-1, len(vertices)-sides-1, -1))))
    return mesh("Spherical compound-eye lenslet", vertices, faces, material, smooth=True)


def instance(scene, prototype, location, scale, rotation=None):
    obj = bpy.data.objects.new(prototype.name, prototype.data)
    obj.location = location
    obj.scale = scale
    if rotation is not None:
        obj.rotation_euler = rotation
    return link(scene, obj)


def stl_mesh(scene, name, record, material):
    # The pinned sources are binary STL. Use their documented metric scale
    # directly and weld coincident vertices so the scan relights continuously.
    data = Path(record["asset"]).read_bytes()
    count = int.from_bytes(data[80:84], "little")
    triangle = np.dtype([("normal", "<f4", 3), ("vertices", "<f4", (3, 3)), ("flags", "<u2")])
    points = np.frombuffer(data, dtype=triangle, count=count, offset=84)["vertices"].reshape((-1, 3))
    vertices, indices = np.unique(points, axis=0, return_inverse=True)
    vertices *= record["units_m"]
    return link(scene, mesh(name, vertices.tolist(), indices.reshape((-1, 3)).tolist(), material, smooth=True))


def leaf_patch(scene, base, heading, length, width, rise, rng, material, veins=None, hairs=None):
    base = Vector(base)
    along = Vector((cos(heading), sin(heading), 0))
    across = Vector((-sin(heading), cos(heading), 0))
    curl = rng.uniform(-.16, .15) * width
    phase = rng.random() * tau

    def point(s, t):
        envelope = max(.004, sin(pi * s)) ** .70
        serration = (1 + .028 * sin(tau * 17 * s)) if veins else 1
        x = base + along * (length * s) + across * (width * .5 * t * envelope * serration)
        x.z += rise * s + curl * sin(pi * s) * t + width * .12 * t * t * envelope
        x.z += width * .035 * envelope * abs(t) * sin(tau * s * 3 + phase)
        return x

    blade = shell(grid("Curved leaf blade", point, 53 if veins else 13, 19 if veins else 7, material), .00021)
    objects = [link(scene, blade)]
    if veins is not None:
        paths = []
        center = [point(i / 19, 0) + Vector((0, 0, .00011)) for i in range(20)]
        paths.append((center, [max(.000015, width * .021 * (1 - i / 19)) for i in range(20)]))
        for i in range(1, 10):
            for side in (-1, 1):
                s = .07 + .083 * i
                points = [point(s + .10 * j / 6, side * .92 * j / 6) + Vector((0, 0, .00012))
                          for j in range(7)]
                radii = [width * .0075 * (1 - .87 * j / 6) for j in range(7)]
                paths.append((points, radii))
                for j in (2, 4):
                    for direction in (-1, 1):
                        origin = s + .10 * j / 6
                        t = side * .92 * j / 6
                        paths.append(([point(origin + direction * .024 * k / 3, t + side * .21 * k / 3)
                                       + Vector((0, 0, .00012)) for k in range(4)],
                                      [width * .0023 * (1 - .84 * k / 3) for k in range(4)]))
        objects.append(link(scene, strands("Primary and secondary vein network", paths, veins, sides=8)))
    if hairs is not None:
        paths = []
        count = rng.randrange(110, 165)
        for i in range(count):
            s = .075 + .85 * (i + rng.uniform(.08, .92)) / count
            side = (-1, 1)[i % 2]
            t = side * rng.uniform(.40, .98)
            root = point(s, t) + Vector((0, 0, .00004))
            height = rng.uniform(.00019, .00048)
            radius = rng.uniform(.000012, .000021)
            lean = across * side * height * rng.uniform(.15, .46) + along * height * .27
            shaft = [root + lean * (v**1.3) + Vector((0, 0, v * height)) for v in (0, .26, .60, 1)]
            paths.append((shaft, [radius, radius * .74, radius * .49, radius * .12]))
            for turn in (-1, 1):
                tip = shaft[2] + along * height * turn * rng.uniform(.27, .44) + Vector((0, 0, .33 * height))
                paths.append(([shaft[2], shaft[2].lerp(tip, .46) + Vector((0, 0, .042 * height)), tip],
                              [radius * .58, radius * .4, radius * .10]))
        objects.append(link(scene, strands("Branched leaf hairs with basal attachments", paths, hairs, sides=8, capped=True)))
    return objects, point


def scanned_petals(record):
    """Relight the captured pigment, surface normal and transmission maps."""
    material = scanned_surface(record)
    graph = material.node_tree
    shader = graph.nodes.get("Principled BSDF")
    shader.inputs["Specular IOR Level"].default_value = .28
    # The atlas normals include the broader curvature of the source petals.
    # Retain their surface variation over the curvature of this corolla.
    mapped = next(node for node in graph.nodes if node.type == "NORMAL_MAP")
    mapped.inputs["Strength"].default_value = .31
    tint = graph.nodes.new("ShaderNodeMixRGB")
    tint.blend_type = "MULTIPLY"
    tint.inputs[0].default_value = 1
    tint.inputs[2].default_value = (1, .70, .78, 1)
    base = shader.inputs["Base Color"]
    graph.links.new(base.links[0].from_socket, tint.inputs[1])
    graph.links.new(tint.outputs[0], base)
    uv = next(node for node in graph.nodes if node.type == "TEX_COORD").outputs["UV"]
    transmission = graph.nodes.new("ShaderNodeTexImage")
    transmission.image = bpy.data.images.load(record["translucency"], check_existing=True)
    transmission.image.colorspace_settings.name = "Non-Color"
    graph.links.new(uv, transmission.inputs["Vector"])
    forward = graph.nodes.new("ShaderNodeBsdfTranslucent")
    graph.links.new(shader.inputs["Base Color"].links[0].from_socket, forward.inputs["Color"])
    if shader.inputs["Normal"].is_linked:
        graph.links.new(shader.inputs["Normal"].links[0].from_socket, forward.inputs["Normal"])
    weight = graph.nodes.new("ShaderNodeMath")
    weight.operation = "MULTIPLY"
    weight.inputs[1].default_value = .39
    graph.links.new(transmission.outputs["Color"], weight.inputs[0])
    mix = graph.nodes.new("ShaderNodeMixShader")
    graph.links.new(weight.outputs[0], mix.inputs[0])
    graph.links.new(shader.outputs[0], mix.inputs[1])
    graph.links.new(forward.outputs[0], mix.inputs[2])
    graph.links.new(mix.outputs[0], graph.nodes.get("Material Output").inputs["Surface"])
    return material


def corolla(scene, center, radius, rng, petal, pollen, center_material, *, petal_charts=()):
    center = Vector(center)
    objects = []
    phase = rng.uniform(0, tau)
    count = rng.randrange(11, 18)
    for index in range(count):
        angle = phase + tau * index / count + rng.uniform(-.025, .025)
        radial = Vector((cos(angle), sin(angle), 0))
        across = Vector((-sin(angle), cos(angle), 0))
        reach = radius * rng.uniform(.86, 1.13)
        width = tau * radius / count * rng.uniform(.94, 1.28)
        tilt = radius * rng.uniform(-.16, .18)

        def point(s, t):
            spread = max(.025, sin(pi * s) ** .72)
            out = center + radial * (radius * .19 + reach * .81 * s) + across * (.52 * width * spread * t)
            out.z += tilt * s + .135 * radius * sin(pi * s) + .087 * width * spread * t * t
            out.z += width * .018 * sin(pi * s) * cos(16 * t)
            return out

        uv_at = None
        if petal_charts:
            chart = petal_charts[index % len(petal_charts)]

            def uv_at(s, t):
                row = s * (len(chart) - 1)
                i = min(int(row), len(chart) - 2)
                low = Vector(chart[i][0]).lerp(Vector(chart[i][1]), t)
                high = Vector(chart[i+1][0]).lerp(Vector(chart[i+1][1]), t)
                return low.lerp(high, row - i)

        surface = grid("Individual overlapping petal", point, 23, 11, petal, uv_at=uv_at)
        objects.append(link(scene, shell(surface, .000095)))
    seed = ellipsoid("Stamen anther", pollen, rings=9, sides=14)
    disk = ellipsoid("Receptacle", center_material, rings=16, sides=36)
    objects.append(instance(scene, disk, center, (radius * .27, radius * .27, radius * .10)))
    filaments = []
    for i in range(rng.randrange(75, 108)):
        angle = 2.399963 * i + phase
        fraction = (i + .5) / 108
        r = .27 * radius * sqrt(fraction)
        z = radius * (.10 * sqrt(1 - fraction) - .007)
        root = center + Vector((r * cos(angle), r * sin(angle), z))
        end = root + Vector((.016 * radius * cos(angle), .016 * radius * sin(angle),
                             radius * rng.uniform(.076, .16)))
        filaments.append(([root, root.lerp(end, .55), end], [.000040, .000030, .000018]))
        objects.append(instance(scene, seed, end, (radius * .018, radius * .011, radius * .022),
                                (rng.uniform(-.8, .8), rng.uniform(-.8, .8), angle)))
    objects.append(link(scene, strands("Individual anther filaments", filaments, center_material, sides=7)))
    return objects


def gilled_cap(scene, base, radius, stem_height, rng, cap_material, tissue):
    base = Vector(base)
    lean = Vector((radius * rng.uniform(-.24, .24), radius * rng.uniform(-.19, .19), 0))
    crown = base + lean + Vector((0, 0, stem_height))
    phase = rng.random() * tau

    def underside(r, angle):
        radius_wave = radius * r * (1 + .043 * sin(5 * angle + phase) + .025 * cos(3 * angle))
        point = crown + Vector((radius_wave * cos(angle), radius_wave * sin(angle), 0))
        point.z += radius * (-.16 * r * r + .065 * r * sin(3 * angle + phase))
        return point

    sectors = 100
    profile = [(i / 25, .34 * radius * (1 - (i / 25) ** 2) ** .68 + .00017)
               for i in range(1, 26)]
    profile.extend((i / 25, -.00014) for i in range(25, 0, -1))
    vertices = [underside(r, tau * j / sectors) + Vector((0, 0, z))
                for r, z in profile for j in range(sectors)]
    faces = [(i * sectors + j, (i + 1) * sectors + j,
              (i + 1) * sectors + (j + 1) % sectors, i * sectors + (j + 1) % sectors)
             for i in range(len(profile) - 1) for j in range(sectors)]
    faces.extend((tuple(range(sectors)), tuple(range(len(vertices) - 1, len(vertices) - sectors - 1, -1))))
    objects = [link(scene, mesh("Continuous pileus and rim", vertices, faces, cap_material, smooth=True))]
    stem = [base + lean * (s*s) + Vector((0, 0, s * stem_height)) for s in (0, .24, .53, .79, 1)]
    objects.append(link(scene, strands("Stipe growing from substrate", [(stem, [radius * f for f in
                        (.13, .10, .083, .082, .11)])], tissue, sides=30, capped=True)))

    vertices, faces = [], []
    gills = rng.randrange(27, 42)
    for order, r0 in ((0, .085), (.5, .43), (.25, .69), (.75, .73)):
        for j in range(gills):
            start = len(vertices)
            angle = tau * (j + order) / gills + phase
            reach = rng.uniform(.94, .995)
            for k in range(23):
                t = k / 22
                r = r0 + (reach - r0) * t
                point = underside(r, angle + .064 * r * r * sin(3 * angle))
                height = radius * (.19 * max(0, sin(pi * t))**.69 + .027 * (1 - t))
                point.z += .00006
                vertices.extend((point.copy(), point - Vector((0, 0, max(.000058, height)))))
                if k:
                    a = start + k * 2
                    faces.append((a - 2, a, a + 1, a - 1))
    objects.append(link(scene, shell(mesh("Lamellae and shorter lamellulae", vertices, faces, tissue,
                                       smooth=True), radius * .012)))
    return objects


def bracket_pores(scene, center, width, depth, pitch, rng, tissue, cap_material):
    # Each pore occupies a shared cell boundary and narrows into a closed tube.
    # The tube itself casts shadows and occludes objects behind the rim.
    center = Vector(center)
    vertices, faces, inner_wall = [], [], []
    boundary_vertices = {}
    columns, rows = max(3, round(width / pitch)), max(3, round(depth / pitch))
    dx, dy = width / columns, depth / rows
    corners = ((-1, 0), (-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1))
    phase = rng.uniform(0, tau)

    def curve(x, y):
        # Round the perimeter while retaining a shared underlying pore grid.
        u, v = 2*x/width, 2*y/depth
        interior = max(0, (1-u*u)*(1-v*v))
        x += dx*interior*(.26*sin(1.9*y/dy + .54*x/dx + phase) + .10*cos(3.8*y/dy + x/dx))
        y += dy*interior*(.23*sin(1.3*x/dx - .39*y/dy) + .085*sin(3.6*x/dx - 2.2*y/dy))
        return (x*sqrt(max(0, 1 - .48*v*v)), y*sqrt(max(0, 1 - .41*u*u)))

    def underside(x, y):
        z = -.057 * width * (x / width) ** 2 + .041 * depth * sin(pi * y / depth)
        return z + .000086*cos(32*x/width + 15*y/depth + phase) + .00016*sin(13*x/width - 8*y/depth)

    def wall_height(x, y):
        u, v = 2*x/width, 2*y/depth
        center = max(0, (1-u*u)*(1-v*v))
        return .00086 + .0033 * center**.62 + .00013*sin(17*u + 8*v + phase)

    for j in range(rows):
        for i in range(columns):
            x, y = (i + .5) * dx - width / 2, (j + .5) * dy - depth / 2
            mouth_x, mouth_y = x + rng.uniform(-.12,.12) * dx, y + rng.uniform(-.12,.12) * dy
            radius = min(dx, dy) * rng.uniform(.20, .42)
            asymmetry = rng.uniform(0,tau)
            aspect = rng.uniform(.72,1.14)
            tilt_x, tilt_y = rng.uniform(-.19,.19)*dx, rng.uniform(-.20,.20)*dy
            erosion = [rng.uniform(.85,1.14) for _ in range(8)]
            fraction = rng.uniform(.51, .73)
            # Match the outer corners and midpoints of adjacent pore cells.
            # The measured-looking variation belongs inside that shared rim.
            radius = min(radius, (.465*dx-abs(mouth_x-x))/1.25, (.465*dy-abs(mouth_y-y))/(1.25*aspect))
            boundary = []
            for u, v in corners:
                key = 2*i + 1 + u, 2*j + 1 + v
                if key not in boundary_vertices:
                    a, b = .5*key[0]*dx - width/2, .5*key[1]*dy - depth/2
                    boundary_vertices[key] = len(vertices)
                    vertices.append(center + Vector((*curve(a,b), underside(a, b))))
                boundary.append(boundary_vertices[key])
            rings = [boundary]
            for step, factor in ((0, 1), (.17, .86), (1, .68)):
                rings.append(list(range(len(vertices), len(vertices) + 8)))
                for k in range(8):
                    angle = pi + tau * k / 8
                    outline = factor*radius*erosion[k]*(1 + .095*sin(3*angle + asymmetry))
                    a = mouth_x + outline*cos(angle) + tilt_x*step
                    b = mouth_y + outline*aspect*sin(angle) + tilt_y*step
                    z = underside(a, b) + step*fraction*wall_height(a,b)
                    vertices.append(center + Vector((*curve(a,b), z)))
            for ring in range(len(rings) - 1):
                outer, inner = rings[ring:ring+2]
                for k in range(8):
                    following = (k + 1) % 8
                    faces.append((outer[following], outer[k], inner[k], inner[following]))
                    inner_wall.append(int(ring >= 2))
            faces.append(tuple(reversed(rings[-1])))
            inner_wall.append(1)
    pores = link(scene, mesh("Pore mouths and blind tubes", vertices, faces, tissue, smooth=True))
    throat = tissue.copy()
    throat.name = "Older compacted tissue in the pore tubes"
    graph = throat.node_tree
    shader = graph.nodes.get("Principled BSDF")
    shader.inputs["Subsurface Weight"].default_value *= .29
    shader.inputs["Subsurface Scale"].default_value *= .38
    color = shader.inputs["Base Color"]
    gain = graph.nodes.new("ShaderNodeVectorMath")
    gain.operation = "SCALE"
    gain.inputs["Scale"].default_value = .73
    graph.links.new(color.links[0].from_socket, gain.inputs[0])
    graph.links.new(gain.outputs["Vector"], color)
    pores.data.materials.append(throat)
    pores.data.polygons.foreach_set("material_index", inner_wall)

    def roof(x, y):
        radial = sqrt((1.03*x/width)**2 + ((y -.51*depth)/depth)**2)
        texture = .000064*sin(176*radial + .37*sin(10*x/width + phase))
        return underside(x,y) + wall_height(x,y) + texture

    top = grid("Rounded shelf cap", lambda s, t: center + Vector(
        (*curve(-t*width/2, (s-.5)*depth), roof(-t*width/2, (s-.5)*depth))),
        2*rows + 1, 2*columns + 1, cap_material)
    xs = [-width/2 + i*dx/2 for i in range(2*columns + 1)]
    ys = [-depth/2 + j*dy/2 for j in range(2*rows + 1)]
    walls = [
        [(width/2, y) for y in ys],
        [(-width/2, y) for y in reversed(ys)],
        [(x, -depth/2) for x in xs],
        [(x, depth/2) for x in reversed(xs)],
    ]
    vertices, faces, layers = [], [], []
    levels = (0, .18, .45, .68, .89, 1)
    n = len(levels)
    for edge in walls:
        start = len(vertices)
        for i,(x,y) in enumerate(edge):
            u, v = curve(x,y)
            for t in levels:
                bulge = 1 + .024*sin(pi*t)
                vertices.append(center + Vector((u*bulge, v*bulge, (1-t)*underside(x,y) + t*roof(x,y))))
            if i:
                a = start + n*i
                for row in range(n-1):
                    faces.append((a-n+row,a+row,a+row+1,a-n+row+1))
                    layers.append(int(levels[row] >= .68))
    skin = mesh("Continuous margin connecting cap and pore tissue", vertices, faces, tissue, smooth=True)
    skin.data.materials.append(cap_material)
    skin.data.polygons.foreach_set("material_index", layers)
    return [pores, link(scene, top), link(scene, skin)]
