"""Metric cuticle, membranes and setae for mounted arthropod scans."""

import numpy as np
from mathutils import Vector

from _macro_models import finish, strands
from _nature_geometry import ellipsoid, link, organic


WING_ATTRIBUTE = 'specimen_wing_membrane'


def cuticle_relief(graph, shader):
    """Relight the native atlas with micron-scale normals and local gloss."""
    position = graph.nodes.new('ShaderNodeNewGeometry').outputs['Position']
    grain = graph.nodes.new('ShaderNodeTexNoise')
    grain.label = 'Fine cuticle relief'
    grain.inputs['Scale'].default_value = 54000
    grain.inputs['Detail'].default_value = 1.4
    graph.links.new(position, grain.inputs['Vector'])
    normal = shader.inputs['Normal']
    bump = graph.nodes.new('ShaderNodeBump')
    bump.inputs['Strength'].default_value = .36
    bump.inputs['Distance'].default_value = .0000026
    graph.links.new(grain.outputs['Fac'], bump.inputs['Height'])
    if normal.is_linked:
        graph.links.new(normal.links[0].from_socket, bump.inputs['Normal'])
    graph.links.new(bump.outputs['Normal'], normal)

    # An RGB scan supplies pigmentation. It does not supply relightable
    # surface roughness, so use the authored finish where the asset has one.
    roughness = shader.inputs['Roughness']
    if not roughness.is_linked:
        color = shader.inputs['Base Color']
        gray = graph.nodes.new('ShaderNodeRGBToBW')
        gray.inputs['Color'].default_value = color.default_value
        if color.is_linked:
            graph.links.new(color.links[0].from_socket, gray.inputs['Color'])
        finish_map = graph.nodes.new('ShaderNodeMapRange')
        finish_map.label = 'Dark cuticle and diffuse pigment'
        finish_map.inputs['From Min'].default_value = .035
        finish_map.inputs['From Max'].default_value = .24
        finish_map.inputs['To Min'].default_value = .29
        finish_map.inputs['To Max'].default_value = .58
        graph.links.new(gray.outputs[0], finish_map.inputs['Value'])
        rough = graph.nodes.new('ShaderNodeMath')
        rough.operation = 'MULTIPLY_ADD'
        rough.inputs[1].default_value = .15
        graph.links.new(grain.outputs['Fac'], rough.inputs[0])
        graph.links.new(finish_map.outputs['Result'], rough.inputs[2])
        graph.links.new(rough.outputs[0], roughness)
        shader.inputs['Coat Weight'].default_value = .14
        shader.inputs['Coat Roughness'].default_value = .24
        graph.links.new(bump.outputs['Normal'], shader.inputs['Coat Normal'])
    shader.inputs['Specular IOR Level'].default_value = .46


def wing_membrane(graph, shader, tint):
    """Use a thin dielectric reflection over the vein-bearing atlas."""
    output = next(node for node in graph.nodes if node.type == 'OUTPUT_MATERIAL' and node.is_active_output)
    color = shader.inputs['Base Color']
    pigment = graph.nodes.new('ShaderNodeMixRGB')
    pigment.inputs[0].default_value = .26
    pigment.inputs[1].default_value = (*tint, 1)
    pigment.inputs[2].default_value = color.default_value
    if color.is_linked:
        graph.links.new(color.links[0].from_socket, pigment.inputs[2])
    transparent = graph.nodes.new('ShaderNodeBsdfTransparent')
    graph.links.new(pigment.outputs[0], transparent.inputs['Color'])
    reflection = graph.nodes.new('ShaderNodeBsdfGlossy')
    reflection.inputs['Roughness'].default_value = .20
    reflection.inputs['Color'].default_value = (.95, .98, 1, 1)
    fresnel = graph.nodes.new('ShaderNodeFresnel')
    fresnel.inputs['IOR'].default_value = 1.49
    normal = shader.inputs['Normal']
    if normal.is_linked:
        graph.links.new(normal.links[0].from_socket, reflection.inputs['Normal'])
    sheet = graph.nodes.new('ShaderNodeMath')
    sheet.operation = 'MULTIPLY'
    sheet.inputs[1].default_value = .53
    graph.links.new(fresnel.outputs['Fac'], sheet.inputs[0])
    film = graph.nodes.new('ShaderNodeMixShader')
    graph.links.new(sheet.outputs[0], film.inputs[0])
    graph.links.new(transparent.outputs[0], film.inputs[1])
    graph.links.new(reflection.outputs[0], film.inputs[2])
    wing = graph.nodes.new('ShaderNodeAttribute')
    wing.attribute_name = WING_ATTRIBUTE
    combined = graph.nodes.new('ShaderNodeMixShader')
    graph.links.new(wing.outputs['Fac'], combined.inputs[0])
    graph.links.new(shader.outputs[0], combined.inputs[1])
    graph.links.new(film.outputs[0], combined.inputs[2])
    graph.links.new(combined.outputs[0], output.inputs['Surface'])


def _surface_triangles(objects):
    for obj in objects:
        data = obj.data
        data.calc_loop_triangles()
        local = np.empty(len(data.vertices) * 3, dtype=np.float32)
        data.vertices.foreach_get('co', local)
        indices = np.empty(len(data.loop_triangles) * 3, dtype=np.int32)
        data.loop_triangles.foreach_get('vertices', indices)
        matrix = np.asarray(obj.matrix_world, dtype=np.float32)
        points = local.reshape((-1, 3)) @ matrix[:3, :3].T + matrix[:3, 3]
        yield points[indices.reshape((-1, 3))]


def setae(scene, objects, rng, profile, *, eyes=(), wings=None, floor=.000055):
    """Grow tapered filaments on the metric scan at an area-based density."""
    triangles = np.concatenate(list(_surface_triangles(objects)))
    cross = np.cross(triangles[:, 1] - triangles[:, 0], triangles[:, 2] - triangles[:, 0])
    areas = np.linalg.norm(cross, axis=1)
    cumulative_area = np.cumsum(areas, dtype=np.float64)
    total = float(cumulative_area[-1])
    count = min(32000, round(.5e6 * total * profile['density_per_mm2']))
    generator = np.random.default_rng(rng.randrange(1 << 63))
    chosen = np.searchsorted(cumulative_area, generator.random(count) * total, side='right')
    a, b, c = triangles[chosen].transpose(1, 0, 2)
    s = np.sqrt(generator.random((count, 1)))
    t = generator.random((count, 1))
    roots = (1 - s)*a + s*(1 - t)*b + s*t*c
    normals = cross[chosen] / areas[chosen, None]
    min_length, max_length = (value * 1e-6 for value in profile['length_um'])
    colors = profile['colors']
    materials = [finish(f'Arthropod setae {i + 1}', color, .44, ior=1.54) for i, color in enumerate(colors)]
    paths = [[] for _ in colors]
    enabled = np.ones(len(roots), dtype=bool) if wings is None else wings(roots) <= .3
    for p, n in zip(roots[enabled], normals[enabled], strict=True):
        if p[2] < floor or any(np.linalg.norm(p - center) < radius for center, radius in eyes):
            continue
        normal = Vector(n)
        root = Vector(p)
        length = min_length + (max_length - min_length) * rng.random()**1.4
        lay = Vector((-1, .10*rng.uniform(-1, 1), -.13))
        lay -= normal*lay.dot(normal)
        if lay.length > .05:
            lay.normalize()
        tilt = rng.uniform(.32, 1.24)
        radius = max(.0000013, length * rng.uniform(.016, .036))
        points = [root - normal * radius, root + (.38*normal + .10*lay)*length,
                  root + (.69*normal + tilt*.48*lay)*length, root + (.79*normal + tilt*lay)*length]
        paths[rng.randrange(len(paths))].append((points, [radius, radius*.82, radius*.44, radius*.11]))
    return [link(scene, strands(material.name, segment, material, sides=5))
            for material, segment in zip(materials, paths, strict=True) if segment]


def salticid_legs(scene, transform):
    """Reconstruct the folded specimen's eight legs in a supported stance."""
    shell = organic('Mottled salticid leg cuticle', ((.054, .029, .013), (.32, .176, .077)), .49, .00038,
                    relief_m=.000004, scattering_m=.000028, ior=1.53)
    shape = [
        # Coxa, femur tip, tibia tip and distal contact in the scan's coordinates.
        ((1.08,.32,1.22),(2.24,1.48,2.15),(3.54,2.08,.62),(4.09,2.38)),
        ((.82,.40,1.10),(1.35,1.68,1.52),(1.95,2.43,.44),(2.15,2.80)),
        ((.51,.39,1.03),(.28,1.76,1.38),(.20,2.55,.39),(.00,2.83)),
        ((.31,.34,1.06),(-.47,1.37,1.50),(-.92,2.13,.48),(-1.36,2.42)),
    ]
    legs = []
    for index, (coxa, thigh, shin, tip) in enumerate(shape):
        for side in (-1, 1):
            def point(coord):
                x, y, z = coord
                return transform @ Vector((x + (.12 if side < 0 else 0), side*y - .09, z))

            a, b, c = map(point, (coxa, thigh, shin))
            d = point((*tip, 0))
            d.z = .000018
            upper_leg = a.lerp(b, .34) + Vector((-.00012, side*.00008, .00018))
            lower_leg = b.lerp(c, .48) + Vector((.00015, side*.00017, .00012))
            ankle = c.lerp(d, .74) + Vector((.00001, -side*.00011, .00007))
            knee = b.lerp(c, .055) + Vector((.000028, side*.000035, 0))
            points = [a, upper_leg, a.lerp(b, .79), b, knee, lower_leg, c, ankle, d]
            width = (.00031, .000255, .000225, .00025)[index]
            radii = [width*f for f in (.76, 1.17, .92, .65, .78, .59, .45, .28, .13)]
            legs.append((points, radii))
    return link(scene, strands('Supported salticid legs with articulated joints', legs, shell, sides=12, capped=True))


def salticid_eyes(scene, transform):
    """Rebuild the specular corneal domes at the scan's visible anterior eyes."""
    iris = finish('Layered salticid cornea', (.017, .024, .014), .095, ior=1.52)
    shader = iris.node_tree.nodes.get('Principled BSDF')
    shader.inputs['Coat Weight'].default_value = .36
    shader.inputs['Coat Roughness'].default_value = .083
    shader.inputs['Coat Tint'].default_value = (.72, .82, .66, 1)
    lens = ellipsoid('Salticid corneal dome', iris, rings=23, sides=40)
    for vertex in lens.data.vertices:
        vertex.co.x *= 1.12
    detail = []
    for y, z, x, radius in ((-.235,1.94,1.57,.00033),(.234,1.89,1.57,.00034),
                            (-.54,1.84,1.49,.00015),(.50,1.82,1.47,.00015)):
        center = transform @ Vector((x, y, z))
        obj = link(scene, lens.copy())
        obj.location = center
        obj.scale = (radius*.86, radius, radius*.91)
        detail.append((obj, np.asarray(center), radius*1.13))
    return detail
