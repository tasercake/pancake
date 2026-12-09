"""Place pinned plant/fungus meshes and build metric botanical forms in Blender."""

from math import cos, exp, pi, radians, sin, sqrt, tau
from pathlib import Path

import bpy
from mathutils import Euler, Matrix, Vector

from _fungal_models import build_fungus
from _macro_models import finish, mesh, strands
from _nature_geometry import ellipsoid, grid, instance, leaf_patch, link, organic, shell
from _photo_scene import lit_scan_shader, refine_scan, world_transform


GRADIENT_BLADES = {"festuca-idahoensis"}


def _epidermal_relief(graph, shader, spacing_m, height_m):
    coordinates = graph.nodes.new("ShaderNodeNewGeometry")
    cells = graph.nodes.new("ShaderNodeTexVoronoi")
    cells.label = "Plant epidermal cell spacing"
    cells.feature = "DISTANCE_TO_EDGE"
    cells.inputs["Scale"].default_value = 1 / spacing_m
    graph.links.new(coordinates.outputs["Position"], cells.inputs["Vector"])
    profile = graph.nodes.new("ShaderNodeMapRange")
    profile.interpolation_type = "SMOOTHSTEP"
    profile.inputs["From Max"].default_value = .21
    graph.links.new(cells.outputs["Distance"], profile.inputs["Value"])
    bump = graph.nodes.new("ShaderNodeBump")
    bump.label = "Micrometre-scale plant cuticle"
    bump.inputs["Strength"].default_value = .44
    bump.inputs["Distance"].default_value = height_m
    graph.links.new(profile.outputs["Result"], bump.inputs["Height"])
    normal = shader.inputs["Normal"]
    if normal.is_linked:
        graph.links.new(normal.links[0].from_socket, bump.inputs["Normal"])
    graph.links.new(bump.outputs["Normal"], normal)
    return profile.outputs["Result"]


def _plant_cuticle(items, asset):
    materials = {item for obj in items for item in obj.data.materials if item is not None}
    for material in materials:
        name = material.name.split(".", 1)[0].lower()
        blade = asset in GRADIENT_BLADES and name.endswith("blade")
        cactus_skin = asset == "echinocereus-engelmannii" and name == "wood"
        if not (blade or cactus_skin) or not material.use_nodes:
            continue
        graph = material.node_tree
        shader = next((node for node in graph.nodes if node.type == "BSDF_PRINCIPLED"), None)
        if shader is None:
            continue
        dry = name.startswith("thatch")
        # These low-resolution images encode gradients for each leaf organ.
        # Preserve their color and use a metric cell field for surface slopes.
        _epidermal_relief(graph, shader, 65e-6 if cactus_skin else 44e-6, 2.8e-6 if dry else 1.5e-6)
        if not dry:
            shader.inputs["Coat Weight"].default_value = .12
            shader.inputs["Coat Roughness"].default_value = .32
            shader.inputs["Coat IOR"].default_value = 1.45


def _morel_surface(items, transforms, lower, upper):
    # The authored source mesh has neutral gray reflectance and no atlas.
    # Use its actual height and curvature to distinguish stipe, ridges and pits.
    for obj, transform in zip(items, transforms, strict=True):
        heights = obj.data.attributes.new("morel_height", "FLOAT", "POINT")
        heights.data.foreach_set("value", [((transform @ vertex.co).z - lower.z) / (upper.z - lower.z)
                                            for vertex in obj.data.vertices])
    material = organic("Morel cap and stipe tissue", ((.08, .041, .020), (.37, .22, .105)),
                       .69, .0012, relief_m=11e-6, scattering_m=.00014)
    graph = material.node_tree
    shader = graph.nodes.get("Principled BSDF")
    curvature = graph.nodes.new("ShaderNodeNewGeometry")
    cap = graph.nodes.new("ShaderNodeValToRGB")
    cap.label = "Ochre ridges and brown pits"
    cap.color_ramp.elements[0].position = .43
    cap.color_ramp.elements[0].color = (.077, .038, .016, 1)
    cap.color_ramp.elements[1].position = .57
    cap.color_ramp.elements[1].color = (.39, .251, .115, 1)
    graph.links.new(curvature.outputs["Pointiness"], cap.inputs["Fac"])
    height = graph.nodes.new("ShaderNodeAttribute")
    height.attribute_name = "morel_height"
    cap_mask = graph.nodes.new("ShaderNodeMapRange")
    cap_mask.interpolation_type = "SMOOTHSTEP"
    cap_mask.inputs["From Min"].default_value = .27
    cap_mask.inputs["From Max"].default_value = .36
    graph.links.new(height.outputs["Fac"], cap_mask.inputs["Value"])
    pigment = graph.nodes.new("ShaderNodeMixRGB")
    pigment.inputs[1].default_value = (.54, .43, .29, 1)
    graph.links.new(cap_mask.outputs["Result"], pigment.inputs[0])
    graph.links.new(cap.outputs["Color"], pigment.inputs[2])
    color = shader.inputs["Base Color"]
    variation = graph.nodes.new("ShaderNodeMixRGB")
    variation.blend_type = "MULTIPLY"
    variation.inputs[0].default_value = .12
    graph.links.new(pigment.outputs[0], variation.inputs[1])
    graph.links.new(color.links[0].from_socket, variation.inputs[2])
    graph.links.new(variation.outputs[0], color)
    return material


def _library_objects(record):
    name = record.get("library_name", record["id"])
    with bpy.data.libraries.load(record["asset"]) as (source, imported):
        names = (f"{name}_LOD0", name)
        collection = next((key for key in names if key in source.collections), None)
        if collection is None and source.collections:
            collection = min(source.collections, key=lambda key: (len(key), key))
        if collection is None:
            imported.objects = source.objects
        else:
            imported.collections = [collection]
    return list(imported.collections[0].all_objects) if collection else imported.objects


def _scan_material(record, image_path):
    cap = record.get("surface_rgb", (.39, .22, .12))
    material = organic(record["id"].replace("-", " "), (tuple(c * .57 for c in cap), cap), .58, .0022,
                       relief_m=.000019, scattering_m=.00024)
    if image_path is not None:
        graph = material.node_tree
        texture = graph.nodes.new("ShaderNodeTexImage")
        texture.image = bpy.data.images.load(str(image_path))
        # This atlas uses black for unobserved texels. Give those surfaces an
        # authored reflectance while leaving the measured color intact elsewhere.
        rgb = graph.nodes.new("ShaderNodeRGBToBW")
        mask = graph.nodes.new("ShaderNodeValToRGB")
        mask.color_ramp.elements[0].position = .0015
        mask.color_ramp.elements[1].position = .012
        mask.color_ramp.interpolation = "EASE"
        blend = graph.nodes.new("ShaderNodeMixRGB")
        color = graph.nodes.get("Principled BSDF").inputs["Base Color"]
        graph.links.new(texture.outputs["Color"], rgb.inputs["Color"])
        graph.links.new(rgb.outputs[0], mask.inputs["Fac"])
        graph.links.new(mask.outputs["Color"], blend.inputs[0])
        graph.links.new(color.links[0].from_socket, blend.inputs[1])
        graph.links.new(texture.outputs["Color"], blend.inputs[2])
        graph.links.new(blend.outputs["Color"], color)
    return material


def _import_subject(scene, record, rng):
    before = set(bpy.data.objects)
    fmt = record["format"]
    material = None
    if fmt == "blend":
        imported = _library_objects(record)
    else:
        if fmt == "glb":
            bpy.ops.import_scene.gltf(filepath=record["asset"])
        elif fmt == "obj":
            bpy.ops.wm.obj_import(filepath=record["asset"], forward_axis="Y", up_axis="Z")
            if record.get("color"):
                material = _scan_material(record, record["color"])
        elif fmt == "stl":
            bpy.ops.wm.stl_import(filepath=record["asset"])
            material = _scan_material(record, None)
        else:
            raise ValueError(f"Unsupported flora mesh format {fmt}")
        bpy.context.view_layer.update()
        imported = set(bpy.data.objects) - before

    items = sorted((obj for obj in imported if obj.type == "MESH" and obj.data.vertices), key=lambda obj: obj.name)
    if not items:
        raise ValueError(f"Flora asset {record['id']} contains no mesh")
    if record.get("single_mesh"):
        items = [rng.choice(items)]
    rotation = Euler(tuple(map(radians, record.get("rotation_deg", (0, 0, 0))))).to_matrix().to_4x4()
    transforms = [rotation @ world_transform(obj) for obj in items]
    bounds = [transform @ Vector(corner)
              for obj, transform in zip(items, transforms, strict=True) for corner in obj.bound_box]
    lower = Vector(tuple(min(point[i] for point in bounds) for i in range(3)))
    upper = Vector(tuple(max(point[i] for point in bounds) for i in range(3)))
    extent = max(upper - lower)
    if extent <= 0:
        raise ValueError(f"Flora asset {record['id']} has empty metric bounds")
    scale = record.get("units_m", 1.0)
    if nominal := record.get("extent_m"):
        scale = float(nominal) / extent
    origin = Vector(((lower.x + upper.x) / 2, (lower.y + upper.y) / 2, lower.z))
    place = Matrix.Diagonal((scale, scale, scale, 1)) @ Matrix.Translation(-origin)
    scan_variant = record.get("scan_variant")
    if scan_variant:
        refine_scan(scan_variant, items, record)
    elif record.get("relight"):
        for original_material in {item for obj in items for item in obj.data.materials if item is not None}:
            if original_material.use_nodes:
                lit_scan_shader(original_material.node_tree)
    if record["id"] in GRADIENT_BLADES or record["id"] == "echinocereus-engelmannii":
        _plant_cuticle(items, record["id"])
    if record["id"] == "morel-scan-camerer":
        material = _morel_surface(items, transforms, lower, upper)
    objects = []
    for source, transform in zip(items, transforms, strict=True):
        data = source.data
        if material is not None:
            data.materials.clear()
            data.materials.append(material)
            for polygon in data.polygons:
                polygon.use_smooth = True
        obj = source.copy()
        obj.parent = None
        obj.animation_data_clear()
        link(scene, obj)
        obj.matrix_world = place @ transform
        if record.get('smooth_petals'):
            modifier = obj.modifiers.new('Smooth the CT petal tessellation', 'SUBSURF')
            modifier.levels = modifier.render_levels = 1
        objects.append(obj)
    for obj in set(bpy.data.objects) - before - set(objects):
        bpy.data.objects.remove(obj, do_unlink=True)
    return objects


def _green(name="Leaf tissue"):
    return organic(name, ((.022, .070, .009), (.13, .23, .037)), .49, .0022,
                   relief_m=.000009, scattering_m=.00018)


def _stem(scene, end, radius, material):
    point = Vector(end)
    nodes = [Vector((point.x * s*s, point.y * s*s, point.z * s)) for s in (0, .26, .55, .77, 1)]
    return link(scene, strands("Tapered supporting stem", [(nodes, [radius * t for t in (.99, .92, .81, .72, .58)])],
                               material, sides=13, capped=True))


def _pappus(scene, shape, rng):
    reach, height = shape["spread_m"] / 2, shape["height_m"]
    center = Vector((.0015, -.002, height))
    stem = _stem(scene, center, .078 * reach, _green())
    husk = organic("Dried ribbed achenes", ((.13, .069, .028), (.31, .22, .10)), .56, reach*.10,
                   relief_m=.000008)
    bristle = organic("Pappus filaments", ((.42, .39, .29), (.87, .82, .70)), .49, .00039,
                      scattering_m=.000045)
    hairs, beaks = [], []
    for i in range(106):
        # Keep the bottom of the head open where the involucre joins the stalk.
        z = 1 - 1.69 * (i + .5) / 106
        angle = 2.399963 * i + rng.uniform(-.11, .11)
        direction = Vector((sqrt(1 - z*z) * cos(angle), sqrt(1 - z*z) * sin(angle), z))
        across = direction.cross(Vector((0, 0, 1))).normalized()
        down = direction.cross(across)
        base = center + .23 * reach * direction
        achene_tip = base + reach*rng.uniform(.10, .16)*direction
        crown = center + reach*rng.uniform(.64, .83)*direction
        beaks.append(([base, base.lerp(achene_tip, .48), achene_tip, crown],
                      [reach*.013, reach*.017, reach*.008, reach*.0022]))
        for j in range(rng.randrange(12, 19)):
            theta = tau * (j / 17 + .18*rng.random())
            tip = crown + (across*cos(theta) + down*sin(theta))*reach*rng.uniform(.10, .22)
            tip += direction*reach*rng.uniform(.045, .17)
            mid = crown.lerp(tip, .48) + direction*reach*.028
            gauge = rng.uniform(.000008, .000016)
            hairs.append(([crown, mid, tip], [gauge, gauge*.64, gauge*.14]))
    receptacle = instance(scene, ellipsoid("Capitulum", husk), center, (reach*.29, reach*.27, reach*.25))
    return [stem, receptacle, link(scene, strands("Pappus ribs and beaks", beaks, husk, sides=7)),
            link(scene, strands("Radial seed parachutes", hairs, bristle, sides=5))]


def _fiddlehead(scene, shape, rng):
    height = shape["height_m"]
    radius = shape["spread_m"] * .35
    foliage = _green("New fern leaf tissue")
    scales = organic("Chaff around the new rachis", ((.13, .049, .012), (.46, .24, .067)), .52, .00049,
                     relief_m=.000011)
    points = [Vector((-.40*radius, 0, 0)), Vector((-.49*radius, 0, height*.41)),
              Vector((-radius, 0, height - radius))]
    for i in range(1, 55):
        s = i / 54
        theta = -pi + (2.85*pi)*s
        r = radius*(1 - .86*s)
        points.append(Vector((r*cos(theta), radius*.12*sin(theta*.48), height-radius+r*sin(theta))))
    core = ((points, [radius * (.123 - .082 * i / (len(points) - 1)) for i in range(len(points))]),)
    objects = [link(scene, strands("Coiled rachis", core, foliage, sides=10, capped=True))]
    for i in range(4, 41, 2):
        point = points[i]
        tangent = (points[i + 1] - points[i - 1]).normalized()
        side = Vector((0, 1, 0))
        length = radius*(.52 - i*.010)
        for direction in (-1, 1):
            def surface(s, t):
                width = max(.003, sin(pi*s)**.84) * length*.31
                drift = side * (length*direction*s) + tangent * (.56*length*s + width*t)
                drift.z += length*(.14*s + .21*s*s + .11*t*t)
                return point + drift
            objects.append(link(scene, shell(grid("Folded pinna", surface, 13, 9, foliage), .000074)))
        if i % 3:
            def scale(s, t):
                drift = tangent * radius*.22*s + side * (t*max(.002, sin(pi*s))*.055*radius)
                drift.z += .10 * radius * sin(pi*s)
                return point + drift + Vector((0, -.09*radius, 0))
            objects.append(link(scene, shell(grid("Rachis scale", scale, 8, 5, scales), .000024)))
    return objects


def _fern_sori(scene, shape, rng):
    blade, ribs = _green("Fern pinna"), _green("Fern rachis and costae")
    sorus = organic("Weathered sporangia", ((.095, .024, .007), (.46, .22, .057)), .66, .00025,
                    relief_m=.000012)
    length, width = shape["height_m"], shape["spread_m"]
    objects = [_stem(scene, (0, .012, length), .00072, ribs)]
    nodule = ellipsoid("Round sorus", sorus, rings=7, sides=11)
    turnover = Matrix.Rotation(-1.13, 4, "X")
    for i in range(12):
        f = .21 + .064*i
        pair = width*(.40 + .12*sin(f*pi) - .37*f*f)
        for side in (-1, 1):
            origin = (0, .012*f*f, f*length)
            leaves, point = leaf_patch(scene, origin, pi + side*.24 if side < 0 else .19,
                                       pair, pair*.22, pair*.42, rng, blade, ribs)
            base = Vector(origin)
            tilt = Matrix.Translation(base) @ turnover @ Matrix.Translation(-base)
            for leaflet in leaves:
                leaflet.matrix_world = tilt @ leaflet.matrix_world
            objects.extend(leaves)
            for j in range(2, 9):
                for row in (-1, 1):
                    position = point(j / 10, row*(.48 + .07*rng.random()))
                    position.z -= .00009
                    r = rng.uniform(.00021, .00037)
                    objects.append(instance(scene, nodule, tilt @ position, (r, r*.88, r*.43), turnover.to_euler()))
    return objects


def _hairy_leaf(scene, shape, rng):
    width, length = shape["spread_m"], shape["height_m"]
    vein = _green("Raised main and secondary veins")
    hair = organic("Translucent trichomes", ((.18, .23, .082), (.43, .51, .23)), .43, .00018,
                   transmission=.38, ior=1.42)
    objects, point = leaf_patch(scene, (-length*.44, 0, .011), .15, length, width, .012,
                               rng, _green(), vein, hair)
    stem = [(0, -.004, 0), (-.53*length, -.002, .006), point(.07, 0)]
    objects.append(link(scene, strands("Leaf petiole", [(stem, [.0011, .00076, .00017])], vein,
                                       sides=12, capped=True)))
    if shape.get("dew"):
        water = ellipsoid("Clear water droplet", finish("Water", (.98, .99, 1), .017, transmission=1, ior=1.333),
                          rings=18, sides=26)
        for i in range(rng.randrange(4, 9)):
            r = rng.uniform(.00023, .00077)
            position = point(.18 + i*.09, rng.uniform(-.67, .67)) + Vector((0, 0, r*.42))
            objects.append(instance(scene, water, position, (r, r*.92, r*.61)))
    return objects


def _moss(scene, shape, rng):
    radius, height = shape["spread_m"] / 2, shape["height_m"]
    foliage = _green("Moss phyllids")
    seta = organic("Reddish sporophyte stalks", ((.16, .049, .012), (.51, .21, .06)), .45, .0012)
    capsule = ellipsoid("Moss sporangium", _green("Olive sporophyte capsules"), rings=10, sides=18)
    vertices, faces, stalks = [], [], []
    objects = []
    for i in range(175):
        angle = 2.399963 * i
        distance = radius * sqrt((i + .5) / 175)
        root = Vector((distance*cos(angle), distance*sin(angle), 0))
        tuft = height * rng.uniform(.17, .40)
        for j in range(6):
            theta = angle + 2.399963*j
            f = 1 - .66*j/6
            base = root + Vector((0, 0, .33*tuft + .62*tuft*j/6))
            out = Vector((cos(theta), sin(theta), .45 + .08*j))
            across = Vector((-sin(theta), cos(theta), 0))
            trail = len(vertices)
            for k in range(7):
                s = k / 6
                spread = tuft*.15*max(.002, sin(pi*s)**.85)*f
                mid = base + out*(.70*tuft*s*f)
                mid.z -= .18*tuft*s*s
                vertices.extend((mid-across*spread, mid+Vector((0,0,.24*spread)), mid+across*spread))
                if k:
                    a = trail + k*3
                    faces.extend(((a-3, a, a+1, a-2), (a-2, a+1, a+2, a-1)))
        if i % 11 == 0 and distance < radius*.88:
            top = root + Vector((.08*height*cos(angle), .05*height*sin(angle), height*rng.uniform(.61, 1)))
            stalks.append(([root, root.lerp(top, .42), root.lerp(top, .81), top], [.00010, .000083, .000075, .000072]))
            objects.append(instance(scene, capsule, top, (.00039, .00043, .00093), (.71, -.39, angle)))
    objects.extend((link(scene, shell(mesh("Overlapping moss phyllids", vertices, faces, foliage, smooth=True), .000027)),
                    link(scene, strands("Capsule setae", stalks, seta, sides=8, capped=True))))
    return objects


def _skeleton_leaf(scene, shape, rng):
    length, width = shape["height_m"], shape["spread_m"]
    veins = organic("Weathered leaf skeleton", ((.16, .078, .022), (.43, .29, .112)), .59, .0019,
                    relief_m=.000009)
    phase = rng.random() * tau

    def point(s, t):
        x = (s - .49) * length
        y = t * .50 * width * max(.004, sin(pi*s)**.67)
        z = .0018 + .16*width*sin(pi*s) + .23*width*t*t * (1-s)
        z += .046*width*sin(5*pi*s + phase)*t
        return Vector((x, y, z))

    lines = [([point(j/32, 0) for j in range(33)], [.00034 * (1 - .975*j/32) for j in range(33)])]
    for i in range(13):
        s = .05 + .064*i
        for side in (-1, 1):
            path = [point(s + .105*j/11, side * j/11) for j in range(12)]
            lines.append((path, [.000145*(1 - .86*j/11) for j in range(12)]))
            for j in range(2, 11):
                along, across = .105*j/11, side*j/11
                bend = .051*rng.uniform(.84, 1.10)
                start = point(s+along, across)
                end = point(s+along+bend, across+side*.06)
                middle = start.lerp(end, .46) + Vector((0, side*.00053*sin(phase+i*.31+j), .00009))
                lines.append(([start, middle, end], [.000026, .000022, .000013]))
    objects = [link(scene, strands("Raised midrib, secondary veins and perforations", lines, veins, sides=6))]
    if shape.get('retained_blade'):
        rim = [point(s/42, 1) for s in range(1, 42)] + [point(s/42, -1) for s in range(41, 0, -1)]
        rim += [rim[0]]
        objects.append(link(scene, strands('Frayed leaf perimeter', [(rim, [.000035]*len(rim))], veins, sides=6)))
        tissue = organic('Weathered translucent lamina', ((.036,.072,.015),(.18,.25,.049)), .48, .0007,
                         relief_m=.000006, scattering_m=.000080, transmission=.20)

        def surviving_blade(s, t):
            margin = .36 + .16*sin(11*s + phase) + .11*sin(39*s - phase)
            return point(s, .5*(t+1)*(1-margin) + margin) - Vector((0, 0, .000035))

        objects.append(link(scene, shell(grid('Uneven surviving leaf blade', surviving_blade, 59, 14, tissue), .000054)))
        water = finish('Rain on the leaf cuticle', (.98,.99,1), .035, transmission=1, ior=1.333)
        drop = ellipsoid('Small retained droplets', water, rings=14, sides=25)
        for i in range(12):
            s = .07 + .071*i + rng.uniform(-.012,.012)
            size = rng.uniform(.00012,.00049)
            root = surviving_blade(s, rng.uniform(-.77,.66)) + Vector((0,0,.38*size))
            objects.append(instance(scene, drop, root, (size, .88*size, .57*size)))
    return objects


def _camas(scene, shape, rng):
    """Build six-tepalled blue flowers on a common camas raceme."""
    height = shape['height_m']
    purple = organic('Blue-violet camas tepals', ((.045,.018,.19),(.31,.23,.60)), .47, .0018,
                     relief_m=.000005, scattering_m=.000095, transmission=.14)
    shader = purple.node_tree.nodes.get('Principled BSDF')
    _epidermal_relief(purple.node_tree, shader, .000035, .000002)
    stamen = organic('Camas pollen and split yellow anthers', ((.33,.16,.013),(.88,.59,.056)), .57, .00019,
                     relief_m=.000006, scattering_m=.000030)
    filament = organic('Camas filaments', ((.14,.16,.059),(.42,.45,.19)), .47, .00037, relief_m=.000003)
    green = _green('Camas pedicels and receptacles')
    stem_tip = Vector((.006,.004,height))
    objects = [_stem(scene, stem_tip, .00108, green)]
    anther = ellipsoid('Twin pollen sacs', stamen, rings=12, sides=18)
    bud = ellipsoid('Unopened violet tepals', purple, rings=16, sides=22)
    paths = []
    for i, fraction in enumerate((.54,.66,.78,.89,.96)):
        angle = 2.399963 * (i + .75) + rng.uniform(-.17,.17)
        radial = Vector((cos(angle), sin(angle), 0))
        root = Vector((stem_tip.x*fraction*fraction, stem_tip.y*fraction*fraction, height*fraction))
        origin = root + radial*rng.uniform(.011,.016) + Vector((0,0,.0031))
        paths.append(([root, root.lerp(origin,.43), origin], [.00055,.00047,.00038]))
        axis = (radial + Vector((0,0,.68))).normalized()
        if i > 2:
            objects.append(instance(scene, bud, origin + axis*.0037, (.0020,.0016,.0051),
                                    axis.to_track_quat('Z','Y').to_euler()))
            continue
        right = axis.cross(Vector((0,0,1))).normalized()
        up = right.cross(axis).normalized()
        for j in range(6):
            a = rng.uniform(-.075,.075) + tau*j/6
            outward = right*cos(a) + up*sin(a)
            across = axis.cross(outward)
            length = rng.uniform(.013,.017)
            width = rng.uniform(.0026,.0043)
            curl = rng.uniform(.075,.22) + .17*max(0., -outward.z)

            def petal_point(s, t):
                taper = max(.018, sin(pi*s)**.71)
                profile = .18*sin(pi*s) - curl*s**2.5
                cupping = -.064*sin(pi*s)*t*t + .008*sin(25*s + 3*t)
                return origin + outward*(.00070 + length*s) + across*(.5*width*t*taper) + axis*length*(profile+cupping)

            objects.append(link(scene, shell(grid('Reflexed asymmetric camas tepal', petal_point, 43, 19, purple), .000073)))
            for k in (-.24,0,.24):
                vein = [petal_point(.14 + .69*l/12, k) + axis*.000033 for l in range(13)]
                paths.append((vein, [.000024*(1 - .88*l/12) for l in range(13)]))
            tip = origin + axis*rng.uniform(.0058,.0088) + outward*rng.uniform(.0015,.0027)
            paths.append(([origin + outward*.0007, origin.lerp(tip,.56), tip], [.000105,.000088,.000045]))
            for side in (-1,1):
                center = tip + across*side*.00025
                angles = axis.to_track_quat('Z','Y').to_euler()
                objects.append(instance(scene, anther, center, (.00039,.00042,.00124), angles))
    objects.append(link(scene, strands('Camas pedicels, tepal veins and filaments', paths, filament, sides=7)))
    return objects


def _bellflower(scene, shape, rng):
    height, radius = shape["height_m"], shape["spread_m"] / 2
    tissue = organic("Bellflower corolla", ((.087, .032, .215), (.35, .21, .58)), .38, .0011,
                     relief_m=.000009, scattering_m=.00022, transmission=.07)
    pollen = organic("Anthers", ((.31, .18, .043), (.69, .55, .19)), .47, .00037, relief_m=.000015)
    anchor = Vector((.017, .001, height))
    axis = Vector((.41, -.63, -.61)).normalized()
    a = axis.cross(Vector((0, 0, 1))).normalized()
    b = axis.cross(a)
    stem = _stem(scene, anchor, .0012, _green())
    phase = rng.random()

    def surface(s, t):
        theta = (t+1)*pi
        section = (1 + .065 * sin(5*theta + phase))
        r = radius * (.17 + .74*s**.68 + .12*s**8) * section
        lip = .22 * s**7 * cos(5*theta + phase)
        return anchor + axis*radius*(1.75*s + lip) + (a*cos(theta) + b*sin(theta))*r

    corolla = link(scene, shell(grid("Five-lobed campanulate corolla", surface, 25, 101, tissue), .00015))
    shoots = []
    for i in range(5):
        theta = tau*i/5
        direction = a*cos(theta) + b*sin(theta)
        start = anchor + .26*radius*axis + .11*radius*direction
        end = anchor + 1.25*radius*axis + .34*radius*direction
        shoots.append(([start, start.lerp(end,.52), end], [.00021, .00013, .00029]))
    shoots.append(([anchor, anchor+.80*radius*axis, anchor+1.59*radius*axis], [.00026, .00022, .00033]))
    leaves, _ = leaf_patch(scene, anchor*.52, 2.31, .043, .014, .021, rng, _green(), _green())
    return [stem, corolla, link(scene, strands("Stamens and style", shoots, pollen, sides=12, capped=True)), *leaves]


def _milkweed(scene, shape, rng):
    length, width = shape["height_m"], shape["spread_m"]
    wall = organic("Dried follicle", ((.11, .047, .018), (.39, .23, .10)), .62, .0047,
                   relief_m=.000056)
    seed = organic("Flattened achene coat", ((.12, .063, .031), (.38, .25, .13)), .50, .0010,
                   relief_m=.000009)
    silk = organic("Milkweed seed floss", ((.44, .42, .34), (.82, .77, .64)), .43, .00051,
                   scattering_m=.00008)
    objects = []
    for side in (-1, 1):
        def surface(s, t):
            cross = width * max(.003, sin(pi*s)**.75)
            return (length*(s-.50), side*cross*(.11 + .53*(t+1)/2),
                    .004 + cross*(.18 + .46*sin(pi*(t+1)/2)) + .12*s*length)
        objects.append(link(scene, shell(grid("Curved follicle valve", surface, 47, 21, wall), .00082)))
    hairs = []
    seed_shape = ellipsoid("Flat overlapping seed", seed, rings=7, sides=13)
    for i in range(52):
        s = (i+.5)/54
        x = length*(.65*s-.35)
        y = width*(rng.uniform(-.14,.14)+.07*sin(i*.4))
        z = .006 + .13*s*length + .12*width*rng.random()
        root = Vector((x, y, z))
        objects.append(instance(scene, seed_shape, root, (.0016, .00079, .00021), (.46, -.38, i*.34)))
        for _ in range(16):
            reach = rng.uniform(.014,.032)
            end = root + Vector((reach*.70, reach*rng.uniform(-.45,.29), reach*rng.uniform(.25,.74)))
            hairs.append(([root, root.lerp(end,.45) + Vector((0,0,.13*reach)), end],
                          [.000010, .000007, .000002]))
    objects.append(link(scene, strands("Individual seed hairs", hairs, silk, sides=5)))
    return objects


def _floret_material():
    material = organic("Thin cream florets", ((.59, .50, .39), (.85, .79, .69)), .47, .00078,
                       scattering_m=.00012, transmission=.095)
    graph = material.node_tree
    shader = graph.nodes.get("Principled BSDF")
    cells = _epidermal_relief(graph, shader, 31e-6, 1.55e-6)
    age = graph.nodes.new("ShaderNodeAttribute")
    age.attribute_name = "floret_age"
    roughness = graph.nodes.new("ShaderNodeMath")
    roughness.operation = "MULTIPLY_ADD"
    roughness.inputs[1].default_value = .145
    roughness.inputs[2].default_value = .435
    graph.links.new(age.outputs["Fac"], roughness.inputs[0])
    gloss = graph.nodes.new("ShaderNodeMath")
    gloss.operation = "MULTIPLY_ADD"
    gloss.inputs[1].default_value = .078
    graph.links.new(cells, gloss.inputs[0])
    graph.links.new(roughness.outputs[0], gloss.inputs[2])
    graph.links.new(gloss.outputs[0], shader.inputs["Roughness"])
    transmission = graph.nodes.new("ShaderNodeMath")
    transmission.operation = "MULTIPLY_ADD"
    transmission.inputs[1].default_value = -.07
    transmission.inputs[2].default_value = .095
    graph.links.new(age.outputs["Fac"], transmission.inputs[0])
    graph.links.new(transmission.outputs[0], shader.inputs["Transmission Weight"])
    pigment = shader.inputs["Base Color"]
    veins = graph.nodes.new("ShaderNodeAttribute")
    veins.attribute_name = "floret_veins"
    strength = graph.nodes.new("ShaderNodeMath")
    strength.operation = "MULTIPLY"
    strength.inputs[1].default_value = .29
    graph.links.new(veins.outputs["Fac"], strength.inputs[0])
    mix = graph.nodes.new("ShaderNodeMixRGB")
    graph.links.new(strength.outputs[0], mix.inputs[0])
    graph.links.new(pigment.links[0].from_socket, mix.inputs[1])
    mix.inputs[2].default_value = (.57, .46, .33, 1)
    faded = graph.nodes.new("ShaderNodeMixRGB")
    graph.links.new(age.outputs["Fac"], faded.inputs[0])
    graph.links.new(mix.outputs[0], faded.inputs[1])
    faded.inputs[2].default_value = (.27, .156, .070, 1)
    graph.links.new(faded.outputs[0], pigment)
    return material


def _flower_cluster(scene, shape, rng):
    width, height = shape["spread_m"], shape["height_m"]
    cream = _floret_material()
    ochre = organic("Lobed anther tissue", ((.20,.11,.024),(.72,.49,.18)), .49, .00017,
                    relief_m=.000008)
    stem = _green("Bracts and corymb branches")
    objects = [_stem(scene, (0,0,height*.53), width*.021, stem)]
    tip = ellipsoid("Lobed pollen-bearing tip", ochre, rings=6, sides=9)
    receptacle = ellipsoid("Domed floret receptacle over the calyx", stem, rings=9, sides=16)
    stalks, stamens = [], []
    vertices, faces, ages, veins = [], [], [], []
    rows, columns = 21, 17
    count = rng.randrange(28, 43)
    theta0 = rng.random()*tau
    for i in range(count):
        theta = i*2.399963 + theta0
        rad = sqrt((i+.5)/count)
        h = height*(.82+.19*(1-rad*rad)) + width*rng.uniform(-.13,.12)
        crown = Vector((.5*rad*width*cos(theta), .43*rad*width*sin(theta), h))
        reach = width*rng.uniform(.079,.14)
        root = Vector((0,0,height*.48))
        branch = Vector((crown.x*.58,crown.y*.59,height*.74))
        stalks.append(([root, branch, crown], [width*.012, width*.009, reach*.041]))
        objects.append(instance(scene, receptacle, crown - Vector((0, 0, .027*reach)),
                                (.185*reach, .178*reach, .078*reach)))
        for petal in range(4, 9):
            angle = theta + petal*tau/5 + rng.uniform(-.21,.21)
            outward = Vector((cos(angle),sin(angle),0))
            cross = Vector((-sin(angle),cos(angle),0))
            spread = reach*rng.uniform(.28,.49)
            bend = reach*rng.uniform(-.16,.23)
            aged = rng.random() < .13
            start = len(vertices)
            for row in range(rows):
                s = row / (rows - 1)
                arch = sin(pi*s)
                for col in range(columns):
                    t = 2*col / (columns - 1) - 1
                    contour = 1 + .026*sin(24*s + 4*t + angle)*t*t
                    half = spread * max(.004, arch**.49) * (.72 + .28*s) * .65 * contour
                    # Five narrow vascular ridges fan out from the base.
                    # The same mask drives their small pigment difference.
                    ridge = max(exp(-((t - branch*(.36 + .64*s)
                                       + .027*sin(8*s + angle + 3*branch)*s)/.11)**2)
                                for branch in (-.65, -.33, 0, .33, .65))
                    vein = ridge * arch**.72 * (1 - .45*s)
                    p = crown + outward*(reach*(.13 + .81*s - .036*t*t*s*s)) + cross*(t*half)
                    p.z += (.18*reach*arch + s*bend
                            + half*(.13*t*t + .16*sin(9*t + theta)*s*s) + .013*reach*vein)
                    vertices.append(p)
                    veins.append(vein)
                    edge = min(1, max(0, (s - .64 + .058*sin(9*t + angle)) / .31))
                    edge *= min(1, max(0, (abs(t) - .14) / .76))
                    ages.append(.74 * edge * edge * (3 - 2*edge) if aged else 0)
                    if row and col:
                        idx = start + row*columns + col
                        faces.append((idx - columns - 1, idx - 1, idx, idx - columns))
        for j in range(5):
            a = theta + j*tau/5
            radial = Vector((cos(a),sin(a),0))
            start = crown + radial*reach*.10
            apex = crown + radial*reach*rng.uniform(.19,.35) + Vector((0,0,reach*rng.uniform(.27,.52)))
            stamens.append(([start,start.lerp(apex,.60)-radial*.11*reach,apex], [.000058,.000048,.000025]))
            objects.append(instance(scene, tip, apex + radial*.00012, (.00020,.00013,.00030), (.49,-.38,a)))
            objects.append(instance(scene, tip, apex - radial*.00011, (.00017,.00011,.00027), (-.53,.30,a)))
    petals = link(scene, shell(mesh("Curved petals of the clustered florets", vertices, faces, cream, smooth=True), .000067))
    for attribute, values in (("floret_veins", veins), ("floret_age", ages)):
        field = petals.data.attributes.new(attribute, "FLOAT", "POINT")
        field.data.foreach_set("value", values)
    return [*objects, petals, link(scene, strands("Stem branches into the inflorescence", stalks, stem, sides=8)),
            link(scene, strands("Bent staminal filaments", stamens, cream, sides=6))]


def _clover(scene, shape, rng):
    height, width = shape["height_m"], shape["spread_m"]
    material = _green("Trifoliate leaf tissue")
    veins = organic("Leaflet costae", ((.061,.101,.016),(.27,.39,.081)), .56, .0012, scattering_m=.00011)
    objects = []
    for height_fraction, base_heading, reach in ((1, .13, 1), (.72, 2.52, .82), (.59, -1.75, .74)):
        anchor = (width*.15*cos(base_heading),width*.15*sin(base_heading),height*height_fraction)
        objects.append(_stem(scene, anchor, width*.029, veins))
        for offset, length, rise in ((-.97,.31,.061),(0,.43,.11),(.98,.32,.073)):
            leaves, _ = leaf_patch(scene, anchor, base_heading+offset, width*length*reach, width*.28*reach,
                                   width*rise, rng, material, veins)
            objects.extend(leaves)
    return objects


def _poppy_capsule(scene, shape, rng):
    height, radius = shape["height_m"], shape["spread_m"]/2
    stem = organic("Dry poppy stem", ((.11,.054,.017),(.48,.34,.13)), .59, .0012, relief_m=.000025)
    wall = organic("Radially ribbed capsule", ((.14,.061,.016),(.51,.33,.11)), .55, .0028, relief_m=.000030)
    disk = organic("Stigmatic disk", ((.10,.041,.011),(.36,.19,.062)), .53, .0017, relief_m=.000023)
    top = Vector((.002,0,height))
    objects = [_stem(scene, (.002,0,height*.61), radius*.14, stem)]
    phase = rng.random()*tau
    ribs = rng.randrange(9,13)
    shaft = (.01*radius, .37*radius, .79*radius, radius, radius*.86, radius*.62)
    vertices, faces = [], []
    sectors = ribs*8
    for i, r in enumerate(shaft):
        for j in range(sectors):
            a = tau*j/sectors
            wave = r*(1 + .071*cos(ribs*a+phase))
            vertices.append((top.x + wave*cos(a),wave*sin(a),top.z + radius*(-1.81+i*.31)))
    for i in range(len(shaft)-1):
        for j in range(sectors):
            if i==len(shaft)-2 and j%8 in (2,3,4,5):
                continue
            a = i*sectors+j
            b = i*sectors+(j+1)%sectors
            faces.append((a,b,b+sectors,a+sectors))
    body = link(scene, shell(mesh("Capsule wall with pores beneath lid",vertices,faces,wall,smooth=True), .00039))
    objects.append(body)

    def lid(s,t):
        a = pi*(t+1)
        r = s*radius*(.66 + .055*cos(ribs*a+phase))
        z = top.z + radius*(-.20 + .10*s*s + .039*s*cos(ribs*a+phase))
        return (top.x + r*cos(a), r*sin(a), z)
    objects.append(link(scene, shell(grid("Ridged stigmatic lid", lid, 21, sectors+1, disk), .0006)))
    return objects


BOTANICAL_FORMS = {
    "camas-raceme": _camas,
    "bellflower": _bellflower,
    "clover": _clover,
    "compound-florets": _flower_cluster,
    "fern-sori": _fern_sori,
    "fiddlehead": _fiddlehead,
    "hairy-leaf": _hairy_leaf,
    "milkweed-follicle": _milkweed,
    "moss-sporophytes": _moss,
    "poppy-capsule": _poppy_capsule,
    "seed-parachutes": _pappus,
    "skeleton-leaf": _skeleton_leaf,
}


def build(scene, record, rng):
    """Return planted metric mesh objects for a selected flora ingredient."""
    if record["kind"] == "mesh":
        return _import_subject(scene, record, rng)
    shape = record["recipe"]
    if "field-plant" in record["roles"]:
        return BOTANICAL_FORMS[shape["form"]](scene, shape, rng)
    return build_fungus(scene, shape, rng)
