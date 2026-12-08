"""Mesh geometry for seed-built fungal fruiting bodies and lichens."""

from math import cos, pi, sin, sqrt, tau

import numpy as np
from mathutils import Vector
from mathutils.bvhtree import BVHTree

from _macro_models import mesh, strands
from _nature_geometry import bracket_pores, ellipsoid, gilled_cap, grid, instance, link, organic, shell


def _surface(name, color, scale, *, roughness=.55, translucency=0):
    low = tuple(v*.39 for v in color)
    return organic(name, (low, color), roughness, scale*.19, relief_m=scale*.004,
                   scattering_m=scale*.027, transmission=translucency, ior=1.38)


def _fruit_body(scene, name, profile, center, material, rng, *, xscale=1, yscale=1, sectors=70, ripple=.045,
                bands=None):
    """Revolve a closed profile with small asymmetric growth and optional material zones."""
    phase = rng.random()*tau
    vertices = []
    for radius, z in profile:
        for j in range(sectors):
            a = tau*j/sectors
            wave = radius * (1 + ripple*sin(3*a + phase) + .55*ripple*cos(7*a + z*72))
            dz = radius*ripple*(.63*sin(5*a+phase) + .32*cos(11*a))
            vertices.append(center + Vector((wave*cos(a)*xscale, wave*sin(a)*yscale, z+dz)))
    faces = [(i*sectors+j, i*sectors+(j+1)%sectors, (i+1)*sectors+(j+1)%sectors, (i+1)*sectors+j)
             for i in range(len(profile)-1) for j in range(sectors)]
    faces.append(tuple(range(sectors-1, -1, -1)))
    faces.append(tuple(range(len(vertices)-sectors, len(vertices))))
    obj = link(scene, mesh(name, vertices, faces, material, smooth=True))
    if bands:
        for extra in bands:
            obj.data.materials.append(extra)
        for polygon in obj.data.polygons:
            zone = polygon.index // sectors
            if zone < len(profile) - 1:
                polygon.material_index = (0, 2, 0, 1, 0, 2, 1)[zone % 7]
    return obj


def _deposits(scene, cap, radius, color, rng, count, gauge, *, torn=False):
    collider = BVHTree.FromPolygons([v.co for v in cap.data.vertices], [p.vertices for p in cap.data.polygons])
    tissue = _surface("Veil remnants and weathered flecks", color, radius*.26)
    if torn:
        def flake(s, t):
            taper = max(.006, sin(pi*s)**.53)
            return (.80*t*taper, 2*s-1, .29*s*s + .12*(1-t*t)*taper)

        fleck = shell(grid('Lifted remnant of dry partial veil', flake, 9, 7, tissue), .054)
    else:
        fleck = ellipsoid("Uneven cap scales", tissue, rings=6, sides=8)
    result = []
    top = max(v.co.z for v in cap.data.vertices)
    bottom = min(v.co.z for v in cap.data.vertices)
    z = top + radius
    for _ in range(count):
        r, a = radius*.92*sqrt(rng.random()), rng.random()*tau
        if torn:
            ray = Vector((cos(a), sin(a), 0))
            origin = ray*2*radius + Vector((0,0,rng.uniform(bottom + .002, top)))
            point, n, _, _ = collider.ray_cast(origin, -ray, 2*radius)
        else:
            point, n, _, _ = collider.ray_cast((r*cos(a), r*sin(a), z), (0,0,-1), 2*radius)
        if point is not None:
            size = gauge*rng.uniform(.35, 1.4)
            ratio = rng.uniform(.51,.90)
            obj = instance(scene, fleck, point, (size, size*ratio, .38*size))
            obj.rotation_euler = n.to_track_quat("Z", "Y").to_euler()
            result.append(obj)
    return result


def _gilled(scene, shape, rng):
    radius, height = shape["spread_m"]/2, shape["height_m"]
    color = shape["color"]
    tissue_color = shape.get("tissue", (.69, .54, .37))
    flesh = _surface("Gill surfaces and fibrous stipe", tissue_color, radius)
    skin = _surface("Pileus cuticle", color, radius, roughness=shape.get("roughness",.44))
    objects = gilled_cap(scene, (0,0,0), radius, height, rng, skin, flesh)
    profile = shape.get("profile", "convex")
    if profile != "convex":
        # The same profile change applies to cap and gill attachment surfaces.
        dome = {"bonnet": .67, "umbrella": -.15, "oval": 1.2}[profile]
        narrow = .77 if profile == "oval" else 1
        cap_ring = np.array([vertex.co[:2] for vertex in objects[0].data.vertices[:100]])
        center = (cap_ring.max(axis=0) + cap_ring.min(axis=0)) / 2
        for obj in (objects[0], objects[2]):
            verts = obj.data.vertices
            previous = np.empty(len(verts)*3, dtype=np.float32)
            verts.foreach_get("co", previous)
            points = previous.reshape(-1,3)
            rays = points[:,:2] - center
            fraction = np.minimum(1, np.linalg.norm(rays,axis=1)/radius)
            points[:,2] += radius*dome*(1-fraction**1.24)*np.clip((points[:,2]-height+radius*.31)/(radius*.30),0,1)
            points[:,:2] = center + rays*narrow
            if obj == objects[2] and profile == "oval":
                points[:,:2] = center + (points[:,:2]-center)*.96
                points[:,2] -= .00019
            verts.foreach_set("co", previous)
            obj.data.update()
        # The added top dome leaves the central attachment and stem touching.
        top = max(v.co.z for v in objects[1].data.vertices)
        if dome > 0:
            for vertex in objects[1].data.vertices:
                s = max(0, (vertex.co.z - .69*top) / (.31*top))
                vertex.co.z += s*s*radius*dome*.74
    if veil := shape.get("veil"):
        center = Vector((0, 0, .67*height))
        rims = [(.003, .001), (.0039, .0004), (.0063,-.00065), (.0068,-.0012),
                (.0064,-.0015), (.0037,-.0002), (.003,-.0001)]
        scale = radius/.027
        ring = [(r*scale,z*scale) for r,z in rims]
        objects.append(_fruit_body(scene, "Hanging remnant of partial veil", ring, center,
                                   _surface("Dry partial veil", veil, radius), rng, ripple=.11))
    if patch := shape.get("patches"):
        objects.extend(_deposits(scene, objects[0], radius, patch, rng, 104, radius*.048,
                                 torn=shape.get('torn_veil', False)))
    return objects


def _funnel(scene, shape, rng):
    radius, height = shape["spread_m"]/2, shape["height_m"]
    skin = _surface("Funnel lip and cap", shape["color"], radius, roughness=.44)
    ribs = _surface("Forked blunt fertile folds", shape.get("tissue",shape["color"]), radius)
    phase = rng.random()*tau

    def underside(s, t):
        a = pi*(t+1)
        r = radius*s*(1 + .13*sin(5*a + phase) + .05*cos(9*a - phase))
        lift = height*(.33 + .64*s**1.44) + .12*radius*s**2*sin(6*a+phase)
        return Vector((r*cos(a) + .10*height*s, r*sin(a), lift))

    cap = link(scene, shell(grid("Continuous wavy funnel", underside, 46, 122, skin), radius*.075))
    stem = link(scene, strands("Fibrous stem continuous with cap", [(
        [(0,0,0), (-.03*radius, .02*radius, .19*height), (.12*radius,0,.39*height)],
        [.14*radius,.16*radius,.22*radius])], ribs, sides=25, capped=True))
    paths = []
    for i in range(41):
        angle = -1 + 2*(i + .08*rng.random())/41
        mid = rng.uniform(.43,.62)
        s_min = rng.uniform(.11,.21)
        for start, drift in ((s_min, 0), (mid, -.021), (mid, .017)):
            path = []
            for j in range(11):
                u = j/10
                s = start + (.97-start)*u
                p = underside(s, angle + drift*u)
                p.z -= radius*(.022 + .045*sin(pi*u)**.53)
                path.append(p)
            ridge = radius*rng.uniform(.026,.039)
            paths.append((path, [ridge*(.91 - .79*k/10) for k in range(11)]))
    ridges = link(scene, strands("Blunt decurrent forked ribs", paths, ribs, sides=8))
    return [stem, cap, ridges]


def _shelf(scene, shape, rng):
    width, depth = shape["spread_m"], shape["height_m"]
    cortex = _surface("Host-attached shelf skin", shape["color"], width, roughness=.56)
    pores = _surface("Fertile pore margins", shape.get("tissue",(.65,.51,.31)), depth)
    tier_count = shape.get("tiers", 1)
    objects = []
    for i in range(tier_count):
        size = 1 - .19*i
        center = (width*.23*i, depth*.24*i, .0020 + depth*.35*i)
        objects.extend(bracket_pores(scene, center, width*size, depth*size, shape["pitch_m"], rng, pores, cortex))
    if tier_count > 1:
        # A small shared colonized section joins the tiers to the same host.
        core = ellipsoid("Conjoined older shelf bases", cortex, rings=15, sides=26)
        objects.append(instance(scene, core, (width*.12, depth*.36, depth*.23),
                                (width*.24, depth*.23, depth*.30)))
    return objects


def _oyster(scene, shape, rng):
    width, height = shape["spread_m"], shape["height_m"]
    skin = _surface("Lateral oyster cap", shape["color"], width, roughness=.5)
    tissue = _surface("Crowded decurrent gills", (.73,.64,.48), width)
    phase = rng.random()*tau

    def surface(s, t):
        a = t*pi*.68
        r = width*s*.57*(1 + .05*sin(4*a + phase))
        z = height*(.54 + .53*s - .29*s*s + .09*s*s*cos(3*a))
        return Vector((r*cos(a), .93*r*sin(a), z))

    cap = link(scene, shell(grid("Eccentric fan-shaped cap", surface, 30, 96, skin), .0012))
    stem = link(scene, strands("Short lateral attachment", [(
        [(-.005,0,0), (-.003,0,.25*height), (0,0,.59*height), surface(.17,0)],
        [.0030,.0046,.0045,.0033])], tissue, sides=23, capped=True))
    verts, faces = [], []
    for i in range(107):
        t = -1 + 2*(i+.1*rng.random())/106
        start = .027 + (.31 if i%3 else 0)
        for j in range(18):
            s = start + (.988-start)*j/17
            point = surface(s, t)
            point.z -= .00045
            lower = point.copy()
            lower.z -= .0042*sin(pi*s)**.56 + .00064
            verts.extend((point,lower))
            if j:
                n = len(verts)
                faces.append((n-4,n-2,n-1,n-3))
    gills = link(scene, shell(mesh("Oyster lamellae crossing the cap underside", verts, faces, tissue, smooth=True), .00011))
    return [stem, cap, gills]


def _morel(scene, shape, rng):
    height, radius = shape["height_m"], shape["spread_m"]/2
    skin = _surface("Pale scarred morel ridge", shape["color"], radius)
    stem = _surface("Hollow chalky stipe", (.69,.59,.42), radius)
    sites = np.asarray([((i+.47+rng.uniform(-.23,.23))/9, (j+.51+rng.uniform(-.33,.33))/8)
                        for i in range(9) for j in range(8)], dtype=np.float32)
    steps, sectors = 109, 169
    s, t = np.meshgrid(np.linspace(.015,.985,steps), np.arange(sectors)/sectors,indexing="ij")
    d = t[...,None] - sites[:,1]
    d -= np.round(d)
    distances = ((s[...,None] - sites[:,0])*1.22)**2 + d*d
    two = np.partition(distances, 1, axis=-1)[...,:2]
    boundary = np.sqrt(two[...,1])-np.sqrt(two[...,0])
    trough = 1 - np.exp(-890*boundary**2)
    oval = (np.sin(pi * s)**.53) * (1.13 - .37*s)
    r = radius*(oval*(1 - .23*trough) + .068*sin(.4))
    r *= 1 + .034*np.sin(t*tau*5 + s*11)
    vertices = np.stack((r*np.cos(t*tau), r*np.sin(t*tau), height*(.32+.68*s)+.02*radius*np.cos(5*t*tau)),axis=-1)
    faces = [(i*sectors+j, i*sectors+(j+1)%sectors, (i+1)*sectors+(j+1)%sectors, (i+1)*sectors+j)
             for i in range(steps-1) for j in range(sectors)]
    faces.extend((tuple(range(sectors-1, -1, -1)), tuple(range((steps-1)*sectors,steps*sectors))))
    cap = link(scene, mesh("Cellular cap with recessed pits", vertices.reshape(-1,3).tolist(), faces, skin, smooth=True))
    cells = cap.data.attributes.new('morel_cell_depth', 'FLOAT', 'POINT')
    cells.data.foreach_set('value', trough.ravel().astype(np.float32))
    graph = skin.node_tree
    shader = graph.nodes.get('Principled BSDF')
    pigment = shader.inputs['Base Color']
    color = pigment.links[0].from_socket
    depth = graph.nodes.new('ShaderNodeAttribute')
    depth.attribute_name = cells.name
    weight = graph.nodes.new('ShaderNodeMapRange')
    weight.interpolation_type = 'SMOOTHSTEP'
    weight.inputs['From Min'].default_value = .22
    weight.inputs['From Max'].default_value = .77
    weight.inputs['To Min'].default_value = .07
    weight.inputs['To Max'].default_value = .82
    graph.links.new(depth.outputs['Fac'], weight.inputs['Value'])
    mix = graph.nodes.new('ShaderNodeMixRGB')
    mix.blend_type = 'MULTIPLY'
    mix.inputs[2].default_value = (.29,.18,.11,1)
    graph.links.new(color, mix.inputs[1])
    graph.links.new(weight.outputs['Result'], mix.inputs[0])
    graph.links.new(mix.outputs[0], pigment)
    base = _fruit_body(scene, "Short hollow stipe", [(radius*.27,0),(.32*radius,.14*height),(.36*radius,.34*height),
                        (.17*radius,.34*height),(.16*radius,.026*height)], Vector((0,0,0)), stem, rng, ripple=.11)
    return [base, cap]


def _cup(scene, shape, rng):
    radius, height = shape["spread_m"]/2, shape["height_m"]
    inside = _surface("Concave fertile tissue", shape["color"], radius, roughness=.52)
    outside = _surface("Outer cup with excipulum texture", shape.get("tissue", (.48,.33,.18)), radius)
    inner = [(.003*radius, .17*height), (.32*radius, .24*height), (.58*radius, .40*height),
             (.78*radius, .64*height), (.94*radius, .89*height), (radius, height)]
    outer = [(.003*radius,0), (.29*radius,.07*height), (.56*radius,.25*height), (.80*radius,.52*height),
             (.98*radius,.86*height), (radius,height)]
    body = _fruit_body(scene, "Concave open fruiting cup", outer + inner[-2::-1], Vector((0,0,0)), outside, rng,
                       ripple=.13, sectors=89)
    body.data.materials.append(inside)
    for polygon in body.data.polygons:
        if (len(outer)-1)*89 <= polygon.index < (len(outer)+len(inner)-2)*89:
            polygon.material_index = 1
    if shape.get("eggs"):
        peridiole = ellipsoid("Lens-shaped peridiole", _surface("Dark peridiole coat", (.20,.16,.11), radius),
                             rings=9, sides=16)
        eggs = [instance(scene, peridiole, (radius*.42*cos(i*2.39996), radius*.42*sin(i*2.39996), .36*height),
                         (radius*.23, radius*.17, radius*.11), (.32, -.23, i*2.39996)) for i in range(7)]
        return [body, *eggs]
    return [body]


def _puffball(scene, shape, rng):
    radius, height = shape["spread_m"]/2, shape["height_m"]
    skin = _surface("Weathered outer spore sac", shape["color"], radius)
    profile = [(.17*radius,0), (.29*radius,.15*height),(.67*radius,.32*height), (radius,.59*height),
               (.82*radius,.83*height),(.36*radius,.98*height),(.13*radius,height),(.07*radius,.95*height),
               (.05*radius,.89*height),(.008*radius,.88*height)]
    body = _fruit_body(scene, "Spore sac with ruptured apex", profile, Vector((0,0,0)), skin, rng, ripple=.075)
    if shape.get("earthstar"):
        wall = _surface("Splitting outer peridium", (.32,.17,.081), radius)
        plates = []
        for i in range(8):
            a = i*tau/8 + rng.uniform(-.10,.10)
            direction, across = Vector((cos(a),sin(a),0)), Vector((-sin(a),cos(a),0))
            def leaf(s,t):
                spread = max(.015,sin(pi*s)**.68)*.53*radius
                p = direction*(s*2.08*radius) + across*(t*spread)
                p.z = radius*(.12 + .24*s - .42*s*s + .17*s**3*t*t)
                return p
            plates.append(link(scene, shell(grid("Split curling ray", leaf, 19, 13, wall), radius*.047)))
        return [body, *plates]
    return [body, *_deposits(scene, body, radius, (.77,.66,.48), rng, 140, radius*.056)]


def _branching(scene, shape, rng):
    width, height = shape["spread_m"], shape["height_m"]
    gland = _surface("Coral branch surface", shape["color"], width)
    paths = []
    spread = shape.get("branchiness", 3)
    slender = shape.get("slenderness", .067)
    for i in range(spread):
        angle = i*2.399963
        side = Vector((cos(angle), sin(angle), 0))
        root = width*.022*side
        joint = width*.16*side + Vector((0,0,height*rng.uniform(.31,.51)))
        gauge = width*rng.uniform(.78,1.16)*slender
        paths.append(([root, root.lerp(joint,.42), joint], [gauge, gauge*.82, gauge*.62]))
        for j in range(3):
            a = angle+(j-1)*.73 + rng.uniform(-.12,.12)
            radial = Vector((cos(a),sin(a),0))
            fork = joint + radial*width*rng.uniform(.055,.15) + Vector((0,0,height*rng.uniform(.14,.28)))
            paths.append(([joint, joint.lerp(fork,.41), fork],[gauge*.62,gauge*.47,gauge*.31]))
            for k in range(shape.get("twigs", 3)):
                a2 = a+(k-1)*.62
                tip = fork + Vector((cos(a2)*width*.11, sin(a2)*width*.11, height*rng.uniform(.13,.35)))
                paths.append(([fork, fork.lerp(tip,.42), tip],[gauge*.31,gauge*.23,gauge*.10]))
    return [link(scene, strands("Branching tapered fruiting body", paths, gland, sides=11, capped=True))]


def _spines(scene, shape, rng):
    radius, height = shape["spread_m"]/2, shape["height_m"]
    tissue = _surface("Soft dense spines", shape["color"], radius, roughness=.63)
    cap = ellipsoid("Irregular fungal cushion", tissue, rings=26, sides=54)
    for vertex in cap.data.vertices:
        p = vertex.co
        p *= 1 + .057*sin(7*p.x+3*p.y)*cos(8*p.z-3*p.x)
    context = instance(scene, cap, (0,0,height*.68), (radius, radius*.76, height*.47))
    support = instance(scene, cap, (0,radius*.38,height*.27), (radius*.53, radius*.47, height*.33))
    paths = []
    for i in range(670):
        r, a = radius*sqrt((i+.5)/671), 2.399963*i
        x, y = r*cos(a), .76*r*sin(a)
        root = Vector((x, y, .68*height + height*.47*sqrt(1-(r/radius)**2)))
        length = height*rng.uniform(.19,.66)*(r/radius)**1.13 + .15*height
        outward = Vector((cos(a),sin(a),0))*length*.29
        top = root + outward*.11 - Vector((0,0,height*.095))
        middle = top + outward - Vector((0,0,.26*length))
        tip = middle + outward*.31 - Vector((0,0,.74*length))
        gauge = rng.uniform(.00021,.00047)
        paths.append(([top,middle,tip],[gauge,gauge*.61,gauge*.06]))
    return [context, support, link(scene, strands("Hanging fertile teeth", paths, tissue, sides=8, capped=True))]


def _jelly(scene, shape, rng):
    width, height = shape["spread_m"], shape["height_m"]
    membrane = _surface("Moist translucent gelatin", shape["color"], width, roughness=.29, translucency=.29)
    objects = []
    phase = rng.random()*tau
    for i in range(3):
        center = (i-1)*.26*width
        tilt = rng.uniform(-.27,.35)
        def surface(s, t):
            r = width*(.21 + i*.029)*s
            a = pi*(t+1)
            r *= 1+.13*sin(3*a+phase+i) + .06*sin(9*a)
            bow = height*(.07 + .51*s**1.16 + .23*s*sin(a))
            bow += .12*height*s*s*sin(4*a + phase+i)
            return center + .72*r*cos(a), r*sin(a) + tilt*height, bow + height*.15*i
        objects.append(link(scene, shell(grid("Folded jelly lobe", surface, 23, 71, membrane), .00058)))
    anchor = ellipsoid("Conjoined jelly attachment", membrane, rings=15, sides=23)
    objects.append(instance(scene, anchor, (0,.04*width,.17*height), (.28*width,.11*width,.26*height)))
    return objects


def _lichen(scene, shape, rng):
    radius, height = shape["spread_m"]/2, shape["height_m"]
    skin = _surface("Lichen thallus cortex", shape["color"], radius, roughness=.74)
    fruit = _surface("Discolored apothecial disks", shape.get("tissue", (.29,.092,.035)), radius)
    count = shape.get("thalli", 14)
    sails = []
    for i in range(count):
        theta = i*2.399963
        width = radius * rng.uniform(.28,.59)
        root = Vector((radius*sqrt(i/count)*cos(theta)*.62, radius*sqrt(i/count)*sin(theta)*.62, .00010))
        stem = Vector((cos(theta),sin(theta),0))
        wing = Vector((-sin(theta),cos(theta),0))
        def point(s,t):
            broad = max(.040, sin(pi*s)**.59) * width*.62 * (1 + .15*abs(t)*sin(tau*s*5 + theta))
            p = root + stem*width*s + wing*(t*broad)
            p.z = height*(.05 + .19*s + .24*s*t*t + .13*s*s*sin(7*s+3*t+theta))
            return p
        sails.append(link(scene, shell(grid("Overlapping thallus lobe", point, 18, 17, skin), height*.096)))
        for _ in range(rng.randrange(2,5)):
            s, t = rng.uniform(.32,.76), rng.uniform(-.55,.55)
            r = rng.uniform(.00039,.00105)
            disk = [(r*.65,0),(r*.99,r*.20),(r,r*.34),(r*.79,r*.30),(r*.68,r*.16),(r*.01,r*.13)]
            cup = _fruit_body(scene, "Rim around fertile disk", disk, point(s,t), skin, rng, sectors=16, ripple=.13)
            interiors = ellipsoid("Dark recessed fertile disk", fruit, rings=7, sides=16)
            center = point(s,t) + Vector((0,0,r*.14))
            sails.extend((cup, instance(scene, interiors, center, (.73*r,.73*r,.11*r))))
    return sails


def _clubs(scene, shape, rng):
    radius, height = shape["spread_m"]/2, shape["height_m"]
    skin = _surface("Weathered stromata", shape["color"], radius, roughness=.61)
    if shape.get('wrinkled'):
        base = shape['color']
        skin = organic('Mottled finely pitted stromatal cortex', (tuple(.19*c for c in base), base),
                       .61, .0013, relief_m=.000041, scattering_m=.00013, ior=1.42)
    objects = []
    for i in range(shape["clubs"]):
        theta, distance = i*2.399963, radius*sqrt(i/shape["clubs"])*.75
        center = Vector((distance*cos(theta),distance*sin(theta),0))
        h, r = height*rng.uniform(.53,1.07), radius*rng.uniform(.16,.26)
        profile = [(r*f,h*z) for f,z in ((.38,0),(.42,.09),(.61,.25),(.93,.49),(1.06,.69),(1,.79),(.75,.92),(.18,1))]
        if shape.get('wrinkled'):
            profile = [(r*f,h*z) for f,z in ((.43,0),(.55,.12),(.73,.23),(.85,.34),(.88,.47),(.97,.60),
                        (1.05,.70),(.99,.78),(.90,.86),(.79,.92),(.59,.97),(.19,1))]
        club = _fruit_body(scene, "Ribbed club stroma", profile, center, skin, rng,
                           xscale=1.0, yscale=.69, ripple=.08 if shape.get('wrinkled') else .17, sectors=53)
        lean = radius*.51*rng.uniform(.29,1.0)
        for vertex in club.data.vertices:
            z = vertex.co.z/h
            vertex.co += Vector((cos(theta),sin(theta),0))*(z*z*lean)
        objects.append(club)
    return objects


FORMS = {"branching": _branching, "clubs": _clubs, "cup": _cup, "funnel": _funnel,
         "gilled": _gilled, "jelly": _jelly, "lichen": _lichen, "morel": _morel,
         "oyster": _oyster, "puffball": _puffball, "shelf": _shelf, "spines": _spines}


def build_fungus(scene, shape, rng):
    return FORMS[shape["form"]](scene, shape, rng)
