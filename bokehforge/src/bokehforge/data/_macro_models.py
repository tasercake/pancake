"""Metric close-up details assembled in Blender for the specimen stages."""

from math import cos, pi, sin, tau

import bpy
from mathutils import Vector


def finish(name, color, roughness, *, metal=0, transmission=0, ior=1.46, sheen=0):
    material = bpy.data.materials.new(name)
    material.use_nodes = True
    shader = material.node_tree.nodes.get("Principled BSDF")
    for key, value in (("Base Color", (*color, 1)), ("Roughness", roughness), ("Metallic", metal),
                       ("Transmission Weight", transmission), ("IOR", ior), ("Sheen Weight", sheen)):
        shader.inputs[key].default_value = value
    return material


def mesh(name, vertices, faces, material, *, uv=None, smooth=False):
    data = bpy.data.meshes.new(name)
    data.from_pydata(vertices, [], faces)
    data.materials.append(material)
    if smooth:
        data.polygons.foreach_set("use_smooth", [True] * len(data.polygons))
    if uv is not None:
        uv_data = data.uv_layers.new().data
        for loop in data.loops:
            uv_data[loop.index].uv = uv[loop.vertex_index]
    return bpy.data.objects.new(name, data)


def strands(name, paths, material, *, sides=6):
    """Turn paths with per-vertex radius into smooth tapered filaments."""
    vertices, faces = [], []
    up = Vector((0, 0, 1))
    for points, radii in paths:
        points = [Vector(point) for point in points]
        start = len(vertices)
        for i, (point, radius) in enumerate(zip(points, radii, strict=True)):
            tangent = (points[min(i + 1, len(points) - 1)] - points[max(0, i - 1)]).normalized()
            axis = up if abs(tangent.dot(up)) < 0.96 else Vector((1, 0, 0))
            side = tangent.cross(axis).normalized()
            normal = tangent.cross(side)
            vertices.extend(point + radius * (side * cos(tau * j / sides) + normal * sin(tau * j / sides))
                            for j in range(sides))
        for j in range(len(points) - 1):
            a = start + j * sides
            faces.extend((a + i, a + (i + 1) % sides, a + sides + (i + 1) % sides, a + sides + i)
                         for i in range(sides))
    return mesh(name, vertices, faces, material, smooth=True)


def revolved(name, profile, material):
    segments = 64
    vertices = [(radius * cos(tau * j / segments), radius * sin(tau * j / segments), z)
                for radius, z in profile for j in range(segments)]
    faces = []
    for n in range(len(profile) - 1):
        a = n * segments
        faces.extend((a + j, a + (j + 1) % segments, a + segments + (j + 1) % segments, a + segments + j)
                     for j in range(segments))
    return mesh(name, vertices, faces, material, smooth=True)


def cloth(rng, material, tile):
    length, breadth = rng.uniform(0.075, 0.125), rng.uniform(0.05, 0.095)
    wave, phase = rng.uniform(0.002, 0.007), rng.uniform(-1, 1)
    skew = rng.uniform(-0.1, 0.12)

    def point(u, v):
        x, y = u * length, v * breadth
        fold = max(0, 1 - abs((u + 0.22 + skew * v) * 3.0))
        z = wave * (0.50 + 0.48 * sin(tau * (v * 0.85 + u * 0.28) + phase)) + 1.35 * wave * fold**2
        return x + skew * y, y, z

    columns, rows = 81, 61
    grid = [(i / (columns - 1) - .5, j / (rows - 1) - .5) for j in range(rows) for i in range(columns)]
    faces = [(j * columns + i, j * columns + i + 1, (j + 1) * columns + i + 1, (j + 1) * columns + i)
             for j in range(rows - 1) for i in range(columns - 1)]
    vertices = [point(u, v) for u, v in grid]
    uv = [(u * length / tile[0] + .5, v * breadth / tile[1] + .5) for u, v in grid]
    swatch = mesh("Draped swatch", vertices, faces, material, uv=uv, smooth=True)
    thickness = swatch.modifiers.new("Cloth thickness", "SOLIDIFY")
    thickness.thickness = .00036
    thread = finish("Cotton thread", rng.choice(((.29, .20, .11), (.55, .48, .34), (.14, .10, .075))), .68, sheen=.42)
    stitches = []
    for seam in (-.46, -.428):
        for j in range(31):
            v = -.46 + .029 * j
            points = [point(seam, v + f) for f in (0, .008, .017)]
            stitches.append(([(x, y, z + raise_by) for (x, y, z), raise_by in zip(points, (.00002, .00026, .00002))],
                             [.00011, .00016, .00011]))
    for j in range(130):
        u = rng.uniform(-.497, .497)
        v = rng.choice((-.5, .5))
        x, y, z = point(u, v)
        tip = (x + rng.uniform(-.001, .001), y + v * rng.uniform(.001, .006), z - rng.uniform(.0003, .001))
        stitches.append(([(x, y, z), tip], [.000065, .000021]))
    return swatch, strands("Stitches and frayed yarn", stitches, thread, sides=5)


def feather(rng):
    length = rng.uniform(.082, .152)
    bend, spread = rng.uniform(-.09, .09), rng.uniform(.12, .21)
    palette = rng.choice((
        ((.25, .13, .054), (.087, .045, .024), (.50, .37, .20)),
        ((.052, .102, .128), (.018, .030, .048), (.16, .24, .24)),
        ((.29, .27, .23), (.105, .088, .075), (.47, .40, .29)),
    ))

    def shaft(t):
        return Vector((bend * t**2 * length, (t - 0.50) * length, length * (.018 + .058 * sin(pi * t))))

    def barb(start, end, width, u):
        return start + u * end + Vector((0, u * (1-u) * width * -.43, .13 * sin(pi * u) * width))

    shaft_steps = [i / 55 for i in range(56)]
    quill = strands("Tapered feather rachis", [([shaft(t) for t in shaft_steps],
                    [length * (.0005 + .006 * (1 - t)**1.4) for t in shaft_steps])],
                    finish("Quill keratin", palette[2], .42, sheen=.15), sides=9)
    materials = [finish(f"Barb keratin {i}", color, .47, sheen=.50) for i, color in enumerate(palette)]
    vanes = [[], [], []]
    web_vertices, web_faces, web_colors = [], [], []
    for side in (-1, 1):
        start_index = len(web_vertices)
        for i in range(240):
            t = .105 + .888 * i / 240
            profile = sin(pi * ((t - .105) / .896))**.57
            fullness = .69 if side < 0 else 1
            width = length * spread * profile * fullness * rng.uniform(.94, 1.04)
            end = Vector((side * width, (.038 + spread * .27) * profile * length, -.12 * width))
            start = shaft(t)
            points = [barb(start, end, width, u) for u in (0, .23, .50, .76, 1)]
            band = sin(t * 41 + side * .65 + rng.uniform(-.30, .30))
            index = 1 if band > .55 else (2 if t < .23 and rng.random() < .50 else 0)
            radius = length * rng.uniform(.00074, .00103)
            vanes[index].append((points, [radius, radius, radius * .83, radius * .62, radius * .17]))
            web_edge = rng.uniform(.79, .91) if t > .24 else rng.uniform(.53, .77)
            web_vertices.extend(barb(start, end, width, u) - Vector((0, 0, radius*.56))
                                for u in (0, web_edge*.36, web_edge*.68, web_edge))
            if i:
                a = start_index + i*4
                faces = [(a+j-4, a+j+1-4, a+j+1, a+j) for j in range(3)]
                web_faces.extend(faces if side > 0 else [face[::-1] for face in faces])
                web_colors.extend([index]*3)
            if t < .23 or i % 9 == 0:
                middle, stop = points[2], points[3]
                tip = stop + Vector((side * width * .12, -.0014, rng.uniform(-.0004, .0014)))
                vanes[index].append(([middle, stop, tip], [radius*.63, radius*.41, radius*.12]))
    web = mesh("Interlocked vane", web_vertices, web_faces, materials[0], smooth=True)
    for material in materials[1:]:
        web.data.materials.append(material)
    web.data.polygons.foreach_set("material_index", web_colors)
    return quill, web, *(strands(f"Feather barbs {i}", paths, materials[i], sides=5)
                         for i, paths in enumerate(vanes) if paths)


def metal_finish(rng):
    return finish("Polished jewelry alloy", rng.choice(((.83, .86, .88), (.83, .58, .32), (.86, .71, .43))),
                  rng.uniform(.16, .27), metal=1)


def gem(radius, center, rng):
    shader = finish("Faceted stone", rng.choice(((.62, .90, .78), (.68, .80, .98), (.97, .93, .86))),
                    .018, transmission=1, ior=rng.choice((1.76, 2.17, 2.41)))
    rings = ((radius*.58, radius*.32), (radius*.92, radius*.13), (radius, 0), (radius*.22, -radius*.57))
    segments = 16
    vertices = [(center[0] + r*cos(tau*j/segments + (i%2)*pi/segments),
                 center[1] + r*sin(tau*j/segments + (i%2)*pi/segments), center[2]+z)
                for i, (r,z) in enumerate(rings) for j in range(segments)]
    faces = [tuple(range(segments))]
    for n in range(len(rings)-1):
        for j in range(segments):
            a,b = n * segments + j, n * segments + (j+1)%segments
            faces.extend(((a, a+segments, b), (b, a+segments, b+segments)))
    faces.append(tuple(reversed(range(3*segments, 4*segments))))
    return mesh("Crown and pavilion facets", vertices, faces, shader)


def jewelry(name, rng):
    metal = metal_finish(rng)
    if name == "stud":
        base = revolved("Stud basket", [(0,0), (.0019,0), (.0028,.0007), (.0028,.0014), (0,.0014)], metal)
        return base, gem(rng.uniform(.0023,.0032), (0,0,.0022), rng)
    size = rng.uniform(.0078,.0107)
    points = [(size*cos(tau*i/120), size*sin(tau*i/120), 0) for i in range(121)]
    band = strands("Comfort-fit band", [(points, [.00125] * len(points))], metal, sides=14)
    radius = size * rng.uniform(.27,.41)
    center = (0, size*.95, .0028)
    claws = []
    count = rng.choice((4, 6))
    for i in range(count):
        angle = tau * i / count
        x, y = cos(angle)*radius, sin(angle)*radius
        claws.append(([(x*.46, center[1]+y*.46, .0008), (x, center[1]+y, .0027),
                        (x*.8, center[1]+y*.8, .0042)], [.00036,.00032,.00023]))
    return band, gem(radius, center, rng), strands("Prong setting", claws, metal, sides=8)


def haberdashery(name, rng):
    if name == "button":
        material = finish("Antiqued brass eyelet", (.27,.16,.067), .33, metal=.9)
        return (revolved("Sewing eyelet", [(.0017,0), (.0043,0), (.0047,.00028), (.0047,.0006),
                                           (.00435,.0011), (.0021,.0011), (.0017,.00072), (.0017,0)], material),)
    material = finish("Cotton on spool", rng.choice(((.14,.074,.044),(.43,.34,.21),(.11,.13,.16))), .63, sheen=.40)
    spool = finish("Spool end caps", (.42,.32,.20), .54)
    bobbin = revolved("Bobbin", [(0,0),(.005,0),(.005,.001),(.0038,.001),(.0038,.014),(.005,.014),(.005,.015),(0,.015)], spool)
    points = [(.00425*cos(tau*i/12), .00425*sin(tau*i/12), .001 + .013*i/1100) for i in range(1101)]
    return bobbin, strands("Wound sewing thread", [(points, [.000115]*len(points))], material, sides=5)


def electronics(name, rng):
    metal = finish("Nickel-plated hardware", (.42,.44,.46), .30, metal=1)
    if name == "wire":
        length = rng.uniform(.021,.047)
        points = [((i/42 - .5)*length, .005*sin(i/42*tau), .0007*sin(i/42*pi)) for i in range(43)]
        outer = finish("Cable insulation", rng.choice(((.22,.037,.023),(.032,.043,.047),(.06,.11,.075))), .39)
        return (strands("Wire jacket", [(points[3:-3], [.00062]*37)], outer, sides=12),
                strands("Wire conductor", [(points, [.00037]*len(points))], metal, sides=10))
    profile = [(0,0),(.0013,0),(.002,.0005),(.002,.0015),(.00135,.00195),(.0009,.00195),(.0009,.006),(0,.006)]
    body = revolved("Machine screw", profile, metal)
    points = [(.00098*cos(tau*i/16),.00098*sin(tau*i/16),.0022+.0038*i/160) for i in range(161)]
    return body, strands("Screw threads", [(points, [.00021]*len(points))], metal)


def build(name, rng, material=None, tile=None):
    if name == "cloth":
        return cloth(rng, material, tile)
    if name == "feather":
        return feather(rng)
    if name in {"ring", "stud"}:
        return jewelry(name, rng)
    if name in {"button", "thread"}:
        return haberdashery(name, rng)
    if name in {"screw", "wire"}:
        return electronics(name, rng)
    raise ValueError(f"Unknown procedural specimen {name}")
