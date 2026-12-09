"""Metric close-up details assembled in Blender for the specimen stages."""

from math import cos, pi, sin, tau

import bpy
from mathutils import Vector
import numpy as np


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


def strands(name, paths, material, *, sides=6, capped=False):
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
        if capped:
            faces.append(tuple(range(start + sides - 1, start - 1, -1)))
            faces.append(tuple(range(len(vertices) - sides, len(vertices))))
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


def weave(material, tile, rng):
    """Layer thread-scale relief over the scanned dye and fabric maps."""
    name = material.name.casefold()
    if any(kind in name for kind in ("velvet", "velour", "satin")):
        return material
    fabric = material.copy()
    spacing = rng.uniform(.00029, .00040) if "denim" in name else rng.uniform(.00019, .00031)
    repeat = 4
    size = 256
    u, v = np.meshgrid(np.arange(size) * repeat / size, np.arange(size) * repeat / size)
    u, v = u + .035*np.sin(tau*v/repeat), v + .050*np.sin(tau*u/repeat + .6)
    i, j = np.floor(u + .5), np.floor(v + .5)
    crest_u = np.sqrt(np.maximum(0, 1 - ((u - i) / .49)**2))
    crest_v = np.sqrt(np.maximum(0, 1 - ((v - j) / .49)**2))
    twill = .5 if "denim" in name else 1
    warp = crest_u * (.66 + .30 * np.cos(pi * twill * (v - i)))
    weft = crest_v * (.66 - .30 * np.cos(pi * twill * (j - u)))
    ridges = .020 * np.sin(tau * (7*u + .25*v)) * np.sin(tau * (7*v - .25*u))
    height = np.maximum(warp, weft) + ridges
    pixels = np.ones((size, size, 4), dtype=np.float32)
    pixels[:, :, :3] = np.clip(height, 0, 1)[:, :, None]
    image = bpy.data.images.new("Yarn-scale weave", size, size, alpha=False)
    image.colorspace_settings.name = "Non-Color"
    image.pixels.foreach_set(pixels.ravel())
    image.update()

    graph = fabric.node_tree
    shader = graph.nodes.get("Principled BSDF")
    shader.inputs["Sheen Weight"].default_value *= .67
    normal = shader.inputs["Normal"]
    coords = graph.nodes.new("ShaderNodeTexCoord")
    scale = graph.nodes.new("ShaderNodeVectorMath")
    scale.operation = "MULTIPLY"
    scale.inputs[1].default_value = (tile[0] / (spacing * repeat), tile[1] / (spacing * repeat), 1)
    yarn = graph.nodes.new("ShaderNodeTexImage")
    yarn.image = image
    relief = graph.nodes.new("ShaderNodeBump")
    relief.inputs["Strength"].default_value = .28
    relief.inputs["Distance"].default_value = spacing * .22
    if normal.is_linked:
        graph.links.new(normal.links[0].from_socket, relief.inputs["Normal"])
    graph.links.new(coords.outputs["UV"], scale.inputs[0])
    graph.links.new(scale.outputs["Vector"], yarn.inputs["Vector"])
    graph.links.new(yarn.outputs["Color"], relief.inputs["Height"])
    graph.links.new(relief.outputs["Normal"], normal)
    return fabric


def cloth(rng, material, tile):
    length, breadth = rng.uniform(0.075, 0.125), rng.uniform(0.05, 0.095)
    wave, phase = rng.uniform(0.002, 0.007), rng.uniform(-1, 1)
    skew = rng.uniform(-0.1, 0.12)
    fold_center = rng.uniform(-.30, .26)
    seam_center = -.44 if rng.random() < .55 else rng.uniform(-.22, .16)
    curl_side, curl_height = rng.choice((-1, 1)), rng.uniform(.001, .0035)

    def point(u, v):
        x = u * length * (1 + .052*sin(tau*(v + phase)))
        y = v * breadth * (1 + .041*sin(tau*(u - phase)))
        fold = max(0, 1 - ((u - fold_center + skew*v) * 3.0)**2)
        hem = max(0, 1 - ((u - seam_center) * 12.5)**2)**2
        z = wave * (0.50 + 0.48 * sin(tau * (v * 0.85 + u * 0.28) + phase)) + 1.15 * wave * fold**3
        z += hem * (.00067 + .00019*sin(tau*v*17))
        z += curl_height * max(0, 2*curl_side*v)**5 * (.64 + .36*sin(pi*u))
        return x + skew * y, y, z

    columns, rows = 81, 61
    grid = [(i / (columns - 1) - .5, j / (rows - 1) - .5) for j in range(rows) for i in range(columns)]
    faces = [(j * columns + i, j * columns + i + 1, (j + 1) * columns + i + 1, (j + 1) * columns + i)
             for j in range(rows - 1) for i in range(columns - 1)]
    vertices = [point(u, v) for u, v in grid]
    uv = [(u * length / tile[0] + .5, v * breadth / tile[1] + .5) for u, v in grid]
    swatch = mesh("Draped swatch", vertices, faces, weave(material, tile, rng), uv=uv, smooth=True)
    swatch["seam_anchor_m"] = point(seam_center, rng.uniform(-.12, .12))
    thickness = swatch.modifiers.new("Cloth thickness", "SOLIDIFY")
    thickness.thickness = .00036
    thread = finish("Cotton thread", rng.choice(((.29, .20, .11), (.55, .48, .34), (.14, .10, .075))), .68, sheen=.42)
    stitches = []
    for seam in (seam_center - .016, seam_center + .016):
        for j in range(31):
            u = seam + rng.uniform(-.0025, .0025)
            start = -.46 + .029 * j + rng.uniform(-.001, .001)
            run, gauge = rng.uniform(.017, .022), rng.uniform(.000066, .000095)
            for ply in range(3):
                points = []
                for step in range(15):
                    t = step / 14
                    x, y, z = point(u, start + run*t)
                    angle = tau * (ply / 3 + t * 2.4)
                    points.append((x + gauge*.68*cos(angle), y,
                                   z + gauge*(3.9*sin(pi*t) - 1.1 + .68*sin(angle))))
                stitches.append((points, [gauge*.73] * len(points)))
    for _ in range(130):
        u = rng.uniform(-.497, .497)
        v = rng.choice((-.5, .5))
        x, y, z = point(u, v)
        side = rng.uniform(-.0013, .0013)
        reach = v * rng.uniform(.0007, .0048)
        middle = (x + .31*side, y + .61*reach, z + rng.uniform(-.00018, .00039))
        tip = (x + side, y + reach, z - rng.uniform(.00017, .00081))
        radius = rng.uniform(.000023, .000047)
        stitches.append(([(x, y, z), middle, tip], [radius, .68*radius, .19*radius]))
    return swatch, strands("Stitch plies and frayed yarn", stitches, thread, sides=8)


def _feather_albedo(objects, materials, scan, length, bend, spread, widening, first_barb):
    image = bpy.data.images.load(scan["feather_albedo"], check_existing=True)
    for material in materials:
        graph = material.node_tree
        color = graph.nodes.new("ShaderNodeTexImage")
        color.label = "Calibrated feather scan"
        color.image = image
        color.extension = "EXTEND"
        graph.links.new(color.outputs["Color"], graph.nodes.get("Principled BSDF").inputs["Base Color"])
    for obj in objects:
        data = obj.data
        xyz = np.empty(len(data.vertices)*3, dtype=np.float32)
        data.vertices.foreach_get("co", xyz)
        x, y, _ = xyz.reshape(-1, 3).T
        s = np.clip(y/length + .5, first_barb, 1)
        v = (s - first_barb)/(1 - first_barb)
        profile = np.maximum(0, np.sin(pi*v))**.57
        vane_width = np.maximum(.018, profile)*spread*length
        across = x - bend*s*s*length
        u = .5 + .5*across / (vane_width*np.where(across < 0, widening, 1))
        indices = np.empty(len(data.loops), dtype=np.int32)
        data.loops.foreach_get("vertex_index", indices)
        uv = np.stack((np.clip(u, 0, 1), v), axis=1)[indices]
        data.uv_layers.new(name="Feather scan chart").data.foreach_set("uv", uv.astype(np.float32).ravel())


def feather(rng, *, contour=False, scan=None):
    length = rng.uniform(.046, .090) if contour else rng.uniform(.082, .152)
    if scan:
        length = scan["feather_length_m"]
    bend = rng.uniform(-.09, .09)
    spread = rng.uniform(.18, .25) if contour else rng.uniform(.12, .21)
    widening = rng.uniform(.89, 1.02) if contour else rng.uniform(.63, .78)
    palettes = (
        ((.25, .13, .054), (.087, .045, .024), (.50, .37, .20)),
        ((.052, .102, .128), (.018, .030, .048), (.16, .24, .24)),
        ((.29, .27, .23), (.105, .088, .075), (.47, .40, .29)),
    )
    if contour:
        palettes += (((.40, .19, .073), (.18, .082, .034), (.67, .44, .23)),
                     ((.42, .37, .30), (.21, .18, .14), (.67, .61, .50)))
    palette = rng.choice(palettes)
    arch = rng.uniform(.047, .089) if contour else rng.uniform(.039, .066)

    def shaft(t):
        return Vector((bend * t**2 * length, (t - 0.50) * length, length * (.018 + arch * sin(pi * t))))

    def barb(start, end, width, u):
        return start + u * end + Vector((0, u * (1-u) * width * -.43, .13 * sin(pi * u) * width))

    shaft_steps = [i / 55 for i in range(56)]
    quill = strands("Tapered feather rachis", [([shaft(t) for t in shaft_steps],
                    [length * (.0005 + .006 * (1 - t)**1.4) for t in shaft_steps])],
                    finish("Quill keratin", palette[2], .57, sheen=.11), sides=10)
    materials = [finish(f"Barb keratin {i}", color, .66, sheen=.19) for i, color in enumerate(palette)]
    for material in materials:
        material.node_tree.nodes.get("Principled BSDF").inputs["Specular IOR Level"].default_value = .22
    vanes = [[], [], []]
    hooklets = [[], [], []]
    web_vertices, web_faces, web_colors = [], [], []
    first_barb = .066 if contour else .105
    band_frequency, band_phase = rng.uniform(26, 52), rng.uniform(-pi, pi)
    count = rng.randrange(170, 216) if contour else rng.randrange(231, 283)
    for side in (-1, 1):
        start_index = len(web_vertices)
        spacing = length * (.99 - first_barb) / count
        for i in range(count):
            t = first_barb + (.99 - first_barb) * (i + rng.uniform(.04, .24)) / count
            profile = sin(pi * ((t - first_barb) / (1 - first_barb)))**.57
            fullness = widening if side < 0 else 1
            width = length * spread * profile * fullness * rng.uniform(.89, 1.06)
            end = Vector((side * width, (.038 + spread * .27) * profile * length, -.12 * width))
            start = shaft(t)
            points = [barb(start, end, width, u) for u in (0, .14, .28, .42, .56, .70, .84, 1)]
            band = sin(t * band_frequency + band_phase + side * .65 + rng.uniform(-.32, .32))
            index = 1 if band > .55 else (2 if t < .23 and rng.random() < .50 else 0)
            radius = length * rng.uniform(.00039, .00068)
            vanes[index].append((points, [radius * value for value in (1, 1, .93, .87, .75, .61, .4, .08)]))
            if contour and t < .26:
                web_edge = .48 + .12*sin(t*37)
            else:
                web_edge = .83 + .025*sin(t*73) if t > .24 else .64 + .1*sin(t*37)
            web_vertices.extend(barb(start, end, width, u) - Vector((0, 0, radius*1.9))
                                for u in (0, web_edge*.36, web_edge*.68, web_edge))
            if i:
                a = start_index + i*4
                faces = [(a+j-4, a+j+1-4, a+j+1, a+j) for j in range(3)]
                web_faces.extend(faces if side > 0 else [face[::-1] for face in faces])
                web_colors.extend([index]*3)
            if width > 5*spacing:
                for number in range(1, 16):
                    u = .07 + number / 18
                    base = barb(start, end, width, u)
                    reach = spacing * rng.uniform(.8, 1.45) * (1 - .36*u)
                    for along in (-1, 1):
                        elbow = base + Vector((side*reach*.60, along*reach*.66, radius*.31))
                        tip = elbow + Vector((side*reach*.49, along*reach*.51, -radius*.20))
                        hooklets[index].append(([base, elbow, tip], [radius*.26, radius*.17, radius*.05]))
    web = mesh("Interlocked vane", web_vertices, web_faces, materials[0], smooth=True)
    for material in materials[1:]:
        web.data.materials.append(material)
    web.data.polygons.foreach_set("material_index", web_colors)
    barbs = [strands(f"Feather barbs {i}", paths, materials[i], sides=7)
             for i, paths in enumerate(vanes) if paths]
    barbules = [strands(f"Interlocking barbules {i}", paths, materials[i], sides=4)
                for i, paths in enumerate(hooklets) if paths]
    pieces = (quill, web, *barbs, *barbules)
    if scan:
        _feather_albedo(pieces, (*quill.data.materials, *materials), scan,
                        length, bend, spread, widening, first_barb)
    return pieces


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
    facets, sides, gauge = 120, 14, .00125
    vertices = [((size + gauge*cos(b))*cos(a), (size + gauge*cos(b))*sin(a), gauge*sin(b))
                for a in (tau*i/facets for i in range(facets)) for b in (tau*j/sides for j in range(sides))]
    faces = [(i*sides+j, ((i+1) % facets)*sides+j, ((i+1) % facets)*sides+(j+1) % sides, i*sides+(j+1) % sides)
             for i in range(facets) for j in range(sides)]
    band = mesh("Comfort-fit band", vertices, faces, metal, smooth=True)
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


def build(name, rng, material=None, tile=None, measured=None):
    if name == "cloth":
        return cloth(rng, material, tile)
    if name in {"feather", "contour-feather"}:
        return feather(rng, contour=name == "contour-feather", scan=measured)
    if name in {"ring", "stud"}:
        return jewelry(name, rng)
    if name in {"button", "thread"}:
        return haberdashery(name, rng)
    if name in {"screw", "wire"}:
        return electronics(name, rng)
    raise ValueError(f"Unknown authored specimen {name}")
