"""Build a metric patch of overlapping butterfly wing scales in Blender.

The scale architecture follows the cover/ground arrangement and measured
cuticular cross sections in doi:10.1016/j.isci.2026.115374 and
doi:10.1038/s41467-025-62010-7. The structural reflection is an RGB thin-film
approximation. Dimensions vary across scale types and seeds.
"""

from math import atan, cos, exp, pi, sin, tau

import bpy
from mathutils import Matrix, Vector

from _macro_models import finish, mesh, strands
from _nature_geometry import grid, instance, link, shell


MICRON = 1e-6


def _cuticle(name, roughness, *, ridge=False, iridescent=False):
    material = finish(name, (.12, .05, .014), roughness, ior=1.546)
    graph = material.node_tree
    shader = graph.nodes.get("Principled BSDF")
    source = graph.nodes.new("ShaderNodeObjectInfo").outputs["Color"]
    local_coordinates = graph.nodes.new("ShaderNodeTexCoord").outputs["Generated"]
    long_axis = graph.nodes.new("ShaderNodeSeparateXYZ")
    graph.links.new(local_coordinates, long_axis.inputs["Vector"])
    pigment_gradient = graph.nodes.new("ShaderNodeMapRange")
    pigment_gradient.interpolation_type = "SMOOTHSTEP"
    pigment_gradient.inputs["From Min"].default_value = .24
    pigment_gradient.inputs["From Max"].default_value = .93
    pigment_gradient.inputs["To Min"].default_value = .73
    pigment_gradient.inputs["To Max"].default_value = 1.25 if ridge else 1.07
    graph.links.new(long_axis.outputs["Y"], pigment_gradient.inputs["Value"])
    gain = graph.nodes.new("ShaderNodeVectorMath")
    gain.operation = "SCALE"
    graph.links.new(pigment_gradient.outputs["Result"], gain.inputs["Scale"])
    graph.links.new(source, gain.inputs[0])
    graph.links.new(gain.outputs["Vector"], shader.inputs["Base Color"])
    tangent = graph.nodes.new("ShaderNodeVectorTransform")
    tangent.vector_type = "VECTOR"
    tangent.convert_from, tangent.convert_to = "OBJECT", "WORLD"
    tangent.inputs["Vector"].default_value = (0, 1, 0)
    graph.links.new(tangent.outputs["Vector"], shader.inputs["Tangent"])
    anisotropy = shader.inputs.get("Anisotropic") or shader.inputs["Anisotropic IOR Level"]
    anisotropy.default_value = .31 if ridge else .18
    shader.inputs["Specular IOR Level"].default_value = .33
    if iridescent:
        # Model the angular lobe of a blue-reflecting ridge stack above
        # absorbing pigment. Base pigment and the structural lobe are separate.
        shader.inputs["Coat Weight"].default_value = .74 if ridge else .35
        shader.inputs["Coat Roughness"].default_value = .16 if ridge else .24
        shader.inputs["Coat Tint"].default_value = (.034, .36, 1, 1)
        shader.inputs["Thin Film IOR"].default_value = 1.546
        shader.inputs["Thin Film Thickness"].default_value = 94 if ridge else 212
    return material


def _lamina(rng, reach, width, arch, ground):
    sweep = rng.uniform(-.21, .21) * width
    twist = rng.uniform(-.12, .12) * width
    edge_wave = rng.uniform(0, tau)
    ridge_count = rng.randrange(4, 8)
    splits = [rng.uniform(.65, 1.35) for _ in range(ridge_count)]
    wear = rng.uniform(2.0, 10.0) if ground else rng.uniform(4.5, 16.0)
    shoulder = rng.uniform(.66, .91)

    def point(s, t):
        root = min(1, .11 + (s/.38)**.76)
        tip = 1 - shoulder * max(0, (s - .68)/.32)**2 * abs(t)**1.53
        outline = root * tip * (1 + .062 * sin(11*s + 2.4*t + edge_wave))
        tooth = (t + 1) * .499999 * ridge_count
        notch = wear * s**8 * splits[int(tooth)] * (.5 + .5*cos(tau*tooth))
        curl = arch * (.39*s + .61*s**2) + .071*width*t*t*s + twist*t*s*s
        curl += 1.2*sin(5*s + edge_wave) * s
        return Vector((width*.5*t*outline + sweep*s*s, reach*s - notch, curl)) * MICRON

    return point


def _scale(rng, lamina, ribs, *, ground=False, long=False, blue=False):
    reach = rng.uniform(103, 150) if ground else rng.uniform(134, 188)
    width = rng.uniform(38, 52) if ground else rng.uniform(24, 39)
    arch = rng.uniform(4, 7) if ground else rng.uniform(14, 22)
    if long:
        reach *= rng.uniform(1.14, 1.43)
        width *= rng.uniform(.59, .83)
        arch *= rng.uniform(.95, 1.18)
    point = _lamina(rng, reach, width, arch, ground)
    skin = grid("Scale lamina", lambda s, t: point(s, -t), 15, 29, lamina)
    paths, ridges = [], []
    count = round(width / (rng.uniform(1.93, 2.44) if blue else rng.uniform(1.48, 2.03)))
    for i in range(count):
        t = -.96 + 1.92*i/(count-1)
        phase = rng.uniform(0, tau)
        radius = rng.uniform(.16, .29) * MICRON
        crest = rng.uniform(.68,1.13) if blue else rng.uniform(.45,.84)
        end = rng.uniform(.987, 1)
        ridges.append((t, phase, crest))
        points = [point(s, t + .013*sin(13*s + phase)) + Vector((0,0,crest*MICRON))
                  for j in range(17) for s in (.065 + j*(end-.065)/16,)]
        paths.append((points, [radius*(.68 + .32*sin(pi*i/18)) for i in range(17)]))
    spacing = rng.uniform(2.5, 3.1) if blue else rng.uniform(1.85, 2.55)
    for i in range(1, int(.90 * reach / spacing)):
        # An oblique crossrib links each set of ridges above the lamina.
        s = .071 + i * spacing/reach + rng.uniform(-.004, .004)
        slope = rng.uniform(-.010, .010)
        points = []
        for t, phase, crest in ridges:
            p = s + slope*t + .003*sin(10*t+i)
            axis = t + .013*sin(13*p + phase)
            points.append(point(p, axis) + Vector((0,0,(crest-.11)*MICRON)))
        paths.append((points, [.14*MICRON] * len(points)))
    for t, phase, crest in ridges[1:-1:3]:
        for s in (.23, .43, .63, .83):
            base = point(s, t + .013*sin(13*s + phase))
            paths.append(([base - Vector((0,0,.07*MICRON)), base + Vector((0,0,crest*MICRON))],
                          [.20*MICRON, .17*MICRON]))
    relief = strands("Scale ridges, crossribs and trabeculae", paths, ribs, sides=5)
    # Merge the two prototypes so each scale needs just one object and BVH
    # instance. The prototype data are shared by hundreds of scales.
    vertices = [vertex.co.copy() for vertex in skin.data.vertices]
    count = len(vertices)
    faces = [tuple(poly.vertices) for poly in skin.data.polygons]
    thickness = rng.uniform(.14,.17) if ground else rng.uniform(.19,.24)
    vertices.extend(vertex - Vector((0,0,thickness*MICRON)) for vertex in vertices[:count])
    faces.extend(tuple(index + count for index in reversed(face)) for face in faces[:])
    rim = [*range(28), *range(28, count, 29), *range(count-2, count-29, -1), *range(count-29, 0, -29)]
    faces.extend((a, b, b+count, a+count) for a,b in zip(rim, rim[1:] + rim[:1], strict=True))
    skin_faces = len(faces)
    vertices.extend(vertex.co.copy() for vertex in relief.data.vertices)
    faces.extend(tuple(index + 2*count for index in poly.vertices) for poly in relief.data.polygons)
    prototype = mesh("Tapered scale with closed lower lamina", vertices, faces, lamina, smooth=True)
    prototype.data.materials.append(ribs)
    prototype.data.polygons.foreach_set("material_index", [0]*skin_faces + [1]*(len(faces)-skin_faces))
    # The two temporary topology builders aren't part of the render scene.
    for obj in (skin, relief):
        data = obj.data
        bpy.data.objects.remove(obj)
        bpy.data.meshes.remove(data)
    return prototype


def _membrane(scene, width, height, rng):
    phase = rng.uniform(0, tau)
    vein_reaches = [(base + rng.uniform(-.035, .035), rng.uniform(-.27, .35),
                     rng.uniform(.018, .056), rng.uniform(22, 49)*MICRON)
                    for base in (-.32, -.06, .21, .49)]

    def vein(v, index):
        base, slope, bow, _ = vein_reaches[index]
        return base + slope*v + bow*sin(4.1*v + phase + index)

    def surface(u, v):
        ridge = sum(lift * exp(-((u - vein(v, i))/.016)**2)
                    for i, (_, _, _, lift) in enumerate(vein_reaches))
        return height * (.036*sin(3.8*v + .81*u + phase) + .022*cos(5.3*u - 1.54*v) +
                         .007*cos(20*u + 6*v + phase)) + ridge

    def point(u, v):
        return Vector((u * width, v * height, surface(u, v)))

    cuticle = finish("Amber chitin membrane and veins", (.043, .017, .005), .41,
                     ior=1.546, transmission=.12)
    film = grid("Continuous pleated wing membrane",
                lambda s, t: point(t*.547, 1.11*s - .595), 115, 151, cuticle)
    objects = [link(scene, shell(film, 2.4*MICRON))]
    stalks = []
    for index, (_, _, _, lift) in enumerate(vein_reaches):
        samples = [-.544 + i*.998/83 for i in range(84)]
        points = [point(vein(v, index), v) - Vector((0,0,.80*lift)) for v in samples]
        stalks.append((points, [lift*(.70 - .23*i/83) for i in range(84)]))
    objects.append(link(scene, strands("Curved longitudinal wing veins", stalks, cuticle, sides=10, capped=True)))
    return objects, point, vein, cuticle


def _pigments(rng, phase):
    # Marks are continuous across cells, with vein-relative boundary drift
    # and discrete pigment variation at the scale where they are expressed.
    lobes = [(rng.uniform(-.61, .56), rng.uniform(-.52, .50),
              rng.uniform(.065,.17), rng.uniform(.072,.19)) for _ in range(17)]
    bands = rng.uniform(-.46,-.31), rng.uniform(-.12,.02), rng.uniform(.20,.33)
    colors = (
        (.81,.281,.035), (.55,.185,.018), (.36,.108,.012),   # fulvous and ochre
        (.60,.36,.131), (.79,.59,.31), (.38,.21,.068),     # tan and pale vein scales
        (.030,.012,.006), (.009,.0036,.0025), (.064,.031,.019),  # melanin field
    )

    def pigment(u, v, vein_distance, variability, ground):
        boundary = v + .16*sin(5*u + phase) + .097*sin(13*u - 2.6*v + phase)
        closest = min(abs(boundary - value) for value in bands)
        ellipse = min(((u-x)/w)**2 + ((v-y)/h)**2 for x, y, w, h in lobes)
        value = min(closest - .045, .029*(ellipse - 1)) + rng.uniform(-.016, .016)
        dark = value < 0
        marks_vein = vein_distance < .024 and rng.random() < (.83 if not dark else .49)
        sheen = not ground and dark and rng.random() < (.17 if value > -.018 else .035)
        if marks_vein:
            color = rng.choice(colors[3:6])
        elif dark:
            color = rng.choice(colors[6:])
        else:
            warm = .5 + .5*sin(8*u + 6*v + phase)
            color = colors[0] if warm > .72 else colors[1] if warm > .29 else colors[3]
        gain = variability * (rng.uniform(.57,.90) if ground else rng.uniform(.73,1.18))
        return tuple(component * gain for component in color), sheen

    return pigment


def wing_scales(scene, width, height, rng):
    objects, point, vein, cuticle = _membrane(scene, width, height, rng)
    phase = rng.uniform(0, tau)
    pigment = _pigments(rng, phase)
    ordinary = (_cuticle("Pigmented chitin lamina", .48),
                _cuticle("Pigment on longitudinal chitin ridges", .39, ridge=True))
    structural = (_cuticle("Absorbing chitin with a thin lower lamina", .45, iridescent=True),
                  _cuticle("Structural blue wing ridges", .34, ridge=True, iridescent=True))
    ground = [_scale(rng, *ordinary, ground=True) for _ in range(5)]
    cover = [_scale(rng, *ordinary) for _ in range(8)]
    elongated = [_scale(rng, *ordinary, long=True) for _ in range(8)]
    blue = [_scale(rng, *structural, long=True, blue=True) for _ in range(5)]
    columns, rows = round(width / (33*MICRON)), round(height / (87*MICRON))
    pedicels = []
    for row in range(rows):
        row_shift = rng.uniform(-.32, .32)
        for column in range(columns):
            u = (column + .45 + row_shift + rng.uniform(-.25, .25)) / columns - .5
            v = (row + .30 + rng.uniform(-.15, .15)) / rows - .53
            u += .010*sin(11*v + 16*u + phase)
            v += .018*sin(16*u + 7*v + phase) + .009*sin(43*u + 5*v + phase)
            distances = [abs(u - vein(v, i)) for i in range(4)]
            delta = min(distances)
            # Follow the vein field without rotating across the neighboring
            # row at an abrupt boundary between two veins.
            weights = [exp(-(distance/.13)**2) for distance in distances]
            vein_slope = sum(weight*(vein(v+.008, i) - vein(v-.008, i)) for i, weight in enumerate(weights))
            angle = atan(vein_slope*width/(.016*height*sum(weights)))
            angle += .14*sin(16*u + 4.1*v + phase) + rng.uniform(-.079,.079)
            brightness = .83 + .17*sin(29*u - 4*v + phase) * sin(8*v - phase)
            for under in (True, False):
                # An offset ground layer covers sockets and the rare gaps in
                # the longer exposed cover scales.
                uu = u + (rng.uniform(.34,.67)/columns if under else 0)
                vv = v - (rng.uniform(.27,.47)/rows if under else 0)
                socket = point(uu, vv)
                dx = (point(uu+.001,vv) - point(uu-.001,vv)).normalized()
                dy = (point(uu,vv+.001) - point(uu,vv-.001)).normalized()
                normal = dx.cross(dy).normalized()
                tangent = (dx*sin(angle) + dy*cos(angle)).normalized()
                rotation = Matrix((tangent.cross(normal).normalized(), tangent, normal)).transposed().to_euler()
                color, sheen = pigment(uu, vv, delta, brightness, under)
                long = delta < .031 or rng.random() < .30
                prototype = rng.choice(ground if under else blue if sheen else elongated if long else cover)
                height_offset = rng.uniform(1.5,2.9) if under else rng.uniform(10.6,12.3)
                location = socket + height_offset * MICRON * normal
                pedicels.append((
                    [socket - 2.0*MICRON*normal, socket + MICRON*(.38*height_offset*normal - 2.5*tangent),
                     location + .90*MICRON*tangent],
                    [1.22*MICRON, .94*MICRON, .61*MICRON]))
                obj = instance(scene, prototype, location,
                               (rng.uniform(.88,1.12), rng.uniform(.85,1.13), rng.uniform(.91,1.09)), rotation)
                obj.color = (*color, 1)
                objects.append(obj)
    objects.append(link(scene, strands("Scale stalks attached to membrane sockets", pedicels,
                                       cuticle, sides=5, capped=True)))
    target = point(vein(.015, rng.choice((1, 2))) + rng.uniform(-.065,.065), rng.uniform(-.08,.09))
    target.z += 31*MICRON
    return objects, tuple(target)
