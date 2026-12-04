"""Blender subprocess entry point for the generated focus stacks."""

from dataclasses import dataclass
import json
from math import ceil, cos, exp, pi, sin, tau
from pathlib import Path
from random import Random
import sys

import bpy
from mathutils import Vector
from mathutils.noise import fractal


@dataclass(frozen=True)
class Camera:
    location: tuple
    aim: tuple
    near: tuple
    far: tuple
    lens: float
    aperture: float
    sensor: float = 36
    blades: int = 0
    rail: bool = False


def material(name, color, *, roughness=0.55, metal=0, glass=0, grain=0):
    mat = bpy.data.materials.new(name)
    mat.diffuse_color = (*color, 1)
    mat.use_nodes = True
    tree = mat.node_tree
    bsdf = tree.nodes.get("Principled BSDF")
    bsdf.inputs["Base Color"].default_value = (*color, 1)
    bsdf.inputs["Roughness"].default_value = roughness
    bsdf.inputs["Metallic"].default_value = metal
    bsdf.inputs["Transmission Weight"].default_value = glass
    if grain:
        noise = tree.nodes.new("ShaderNodeTexNoise")
        noise.inputs["Scale"].default_value = grain
        ramp = tree.nodes.new("ShaderNodeValToRGB")
        ramp.color_ramp.elements[0].color = (*(c * 0.5 for c in color), 1)
        ramp.color_ramp.elements[1].color = (*color, 1)
        tree.links.new(noise.outputs["Fac"], ramp.inputs["Fac"])
        tree.links.new(ramp.outputs["Color"], bsdf.inputs["Base Color"])
    return mat


def paint(obj, mat):
    obj.data.materials.append(mat)
    return obj


def mesh(name, vertices, faces, mat, *, smooth=False):
    geometry = bpy.data.meshes.new(name)
    geometry.from_pydata(vertices, [], faces)
    obj = bpy.data.objects.new(name, geometry)
    bpy.context.collection.objects.link(obj)
    if smooth:
        for face in geometry.polygons:
            face.use_smooth = True
    return paint(obj, mat)


def box(location, dimensions, mat, *, bevel=0):
    bpy.ops.mesh.primitive_cube_add(size=1, location=location)
    obj = paint(bpy.context.object, mat)
    obj.scale = dimensions
    if bevel:
        bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
        edge = obj.modifiers.new("Rounded edges", "BEVEL")
        edge.width = bevel
        edge.segments = 3
        obj.modifiers.new("Weighted normals", "WEIGHTED_NORMAL")
    return obj


def sphere(location, scale, mat, *, rock=False):
    if rock:
        bpy.ops.mesh.primitive_ico_sphere_add(subdivisions=2, radius=1, location=location)
    else:
        bpy.ops.mesh.primitive_uv_sphere_add(segments=20, ring_count=12, radius=1, location=location)
    obj = paint(bpy.context.object, mat)
    obj.scale = scale
    if rock:
        for vertex in obj.data.vertices:
            vertex.co *= 0.87 + 0.18 * fractal(vertex.co * 2.5 + obj.location, 1, 2, 3)
    else:
        for face in obj.data.polygons:
            face.use_smooth = True
    return obj


def tube(points, radius, mat):
    geometry = bpy.data.curves.new("Stem or cable", "CURVE")
    geometry.dimensions = "3D"
    geometry.bevel_depth = radius
    geometry.bevel_resolution = 2
    spline = geometry.splines.new("POLY")
    spline.points.add(len(points) - 1)
    for point, xyz in zip(spline.points, points):
        point.co = (*xyz, 1)
    obj = bpy.data.objects.new("Stem or cable", geometry)
    bpy.context.collection.objects.link(obj)
    return paint(obj, mat)


def revolve(location, profile, mat):
    # Join the rings of a cross-section to make a vessel with real wall thickness.
    x, y, z = location
    ring_size = 48
    vertices = [(x + radius * cos(tau * i / ring_size), y + radius * sin(tau * i / ring_size), z + height)
                for radius, height in profile for i in range(ring_size)]
    faces = [(j * ring_size + i, j * ring_size + (i + 1) % ring_size,
              (j + 1) * ring_size + (i + 1) % ring_size, (j + 1) * ring_size + i)
             for j in range(len(profile) - 1) for i in range(ring_size)]
    return mesh(mat.name, vertices, faces, mat, smooth=True)


def area(location, target, power, size, color=(1, 1, 1)):
    light = bpy.data.lights.new("Area", "AREA")
    light.energy, light.size, light.color = power, size, color
    obj = bpy.data.objects.new("Area", light)
    bpy.context.collection.objects.link(obj)
    obj.location = location
    obj.rotation_euler = (Vector(target) - obj.location).to_track_quat("-Z", "Y").to_euler()


def daylight(direction, energy, color):
    sun = bpy.data.lights.new("Sun", "SUN")
    sun.energy, sun.color, sun.angle = energy, color, 0.28
    obj = bpy.data.objects.new("Sun", sun)
    bpy.context.collection.objects.link(obj)
    obj.rotation_euler = Vector(direction).to_track_quat("-Z", "Y").to_euler()
    background = bpy.context.scene.world.node_tree.nodes.get("Background")
    background.inputs["Color"].default_value = (0.42, 0.60, 0.83, 1)
    background.inputs["Strength"].default_value = 0.45


def landscape(rng):
    grass = material("Meadow", (0.20, 0.25, 0.072), grain=100)
    stone = material("Granite", (0.27, 0.23, 0.18), grain=15)
    straw = material("Meadow grasses", (0.31, 0.34, 0.092), grain=4)
    ridge = rng.uniform(-13, 13)
    phase = rng.uniform(0, tau)

    def height(x, y):
        hills = exp(-((y - 65) / 28) ** 2) * (6 + 4 * sin(x * 0.11 + phase))
        peak = 20 * exp(-(((x - ridge) / 29) ** 2 + ((y - 125) / 24) ** 2))
        detail = fractal(Vector((x * 0.13, y * 0.13, phase)), 0.8, 2, 5)
        return -0.18 + 0.10 * sin(x * 3 + y + phase) + hills + peak + detail * min(2.5, 0.025 + max(y, 0) * 0.022)

    n = 81
    xs = [(i / 40 - 1) * abs(i / 40 - 1) * 75 for i in range(n)]
    ys = [-1.5 + 180 * (i / 80) ** 2.6 for i in range(n)]
    vertices = [(x, y, height(x, y)) for y in ys for x in xs]
    faces = [(j*n+i, j*n+i+1, (j+1)*n+i+1, (j+1)*n+i) for j in range(n-1) for i in range(n-1)]
    mesh("Foothills", vertices, faces, grass, smooth=True)
    foreground = (-0.12, -0.27, height(-0.12, -0.27) + 0.09)
    sphere(foreground, (0.16, 0.16, 0.15), stone, rock=True)
    for _ in range(25):
        x, y = rng.uniform(-1.0, 1.0), rng.uniform(-0.34, 1.4)
        size = rng.uniform(0.038, 0.17)
        sphere((x, y, height(x, y)), (size * 1.45, size, size * 0.8), stone, rock=True)
    for _ in range(178):
        x, y = rng.uniform(-0.9, 0.9), rng.uniform(-0.40, 2.1)
        z = height(x, y)
        h = rng.uniform(0.08, 0.25)
        tube([(x, y, z), (x + 0.012, y, z + h * 0.55), (x + 0.04, y + 0.022, z + h)], 0.003, straw)
    daylight((rng.choice((-1, 1)), 0.7, -0.72), rng.uniform(1.4, 2.1), (1.0, 0.90, 0.75))
    return Camera((0, -0.70, 0.17), (0, 9, 0.28), (-0.12, -0.35, 0.11), (0, 125, 3),
                  rng.choice((24, 28)), rng.choice((4.0, 5.6)), blades=7)


def interior(rng):
    wall = material("Painted wall", (0.42, 0.48, 0.52), grain=30)
    oak = material("Oak", (0.37, 0.22, 0.10), grain=32)
    dark = material("Painted cabinet", (0.055, 0.082, 0.1), roughness=0.36)
    box((0, 1.6, -0.14), (6, 7, 0.25), oak)
    box((0, 4.65, 1.6), (6, 0.22, 3.55), wall)
    box((2.85, 1.6, 1.6), (0.22, 7, 3.55), wall)
    for x in (-1.65, 1.55):
        box((x, 3.9, 1.38), (0.07, 0.37, 2.05), dark, bevel=0.02)
    for shelf in (0.45, 0.99, 1.5, 2.02, 2.55):
        box((-0.05, 3.9, shelf), (3.25, 0.47, 0.065), oak, bevel=0.02)
        for x in (-1.39, -0.82, 0.06, 0.49, 0.96):
            for k in range(rng.randrange(3, 7)):
                tall = rng.uniform(0.18, 0.4)
                color = rng.choice(((0.16, 0.21, 0.31), (0.26, 0.055, 0.04), (0.37, 0.31, 0.16)))
                paper = material("Book cover", color, grain=10)
                box((x + k * 0.064, 3.83, shelf + tall / 2 + 0.03), (0.047, 0.23, tall), paper, bevel=0.006)
    box((0.02, 0.95, 0.90), (2.3, 1.18, 0.075), oak, bevel=0.04)
    for x in (-0.93, 0.93):
        for y in (0.57, 1.37):
            box((x, y, 0.44), (0.095, 0.095, 0.88), oak, bevel=0.015)
    mug = material("Ceramic", (0.13, 0.32, 0.27), roughness=0.27)
    revolve((-0.19, 0.60, 0.94), [(0.003, 0), (0.069, 0), (0.077, 0.14),
                                (0.07, 0.14), (0.06, 0.012), (0.003, 0.012)], mug)
    tube([(-0.257, 0.60, 1.05), (-0.298, 0.60, 1.06), (-0.308, 0.60, 1.02),
          (-0.284, 0.60, 0.99), (-0.254, 0.60, 0.98)], 0.011, mug)
    for x in (-0.62, -0.21):
        box((x, 0.12, 0.74), (0.045, 0.045, 1.10), dark, bevel=0.01)
    for z in (0.83, 0.96, 1.08, 1.21):
        box((-0.41, 0.12, z), (0.44, 0.06, 0.065), dark, bevel=0.014)
    area((-2.2, 0.5, 2.9), (0, 2, 0.8), rng.uniform(380, 620), 2.7, (0.80, 0.90, 1))
    area((1.6, 3.1, 2.8), (0, 2.5, 1), 180, 1.2, (1, 0.72, 0.44))
    return Camera((rng.uniform(-0.48, 0.39), -0.97, 1.42), (0, 2.35, 1.26),
                  (-0.42, 0.12, 1.1), (0, 4.15, 1.3), 25, rng.choice((2.8, 4.0)), sensor=23.5, blades=7)


def tabletop(rng):
    oak = material("Dark table", (0.20, 0.12, 0.069), grain=20)
    linen = material("Woven linen", rng.choice(((0.23, 0.38, 0.44), (0.50, 0.27, 0.16))), grain=185)
    ceramic = material("Glazed bowl", (0.72, 0.64, 0.51), roughness=0.28, grain=18)
    citrus = material("Citrus peel", (0.65, 0.23, 0.025), roughness=0.43, grain=85)
    fruit = material("Berry skin", (0.065, 0.105, 0.13), roughness=0.33, grain=24)
    steel = material("Spoon", (0.57, 0.60, 0.64), roughness=0.25, metal=0.86)
    box((0, 0.09, -0.026), (1.3, 1.2, 0.05), oak, bevel=0.015)
    box((0.025, 0.03, 0.001), (0.29, 0.44, 0.003), linen, bevel=0.001).rotation_euler.z = 0.13
    revolve((0.045, 0.047, 0.004), [(0.001, 0), (0.052, 0), (0.078, 0.015), (0.093, 0.039),
                                     (0.090, 0.040), (0.075, 0.024), (0.044, 0.009), (0.001, 0.009)], ceramic)
    for x, y in ((0.020, 0.023), (0.043, 0.080), (0.093, 0.042)):
        r = rng.uniform(0.025, 0.034)
        sphere((x, y, r + 0.015), (r, r, r * 1.1), citrus)
    for _ in range(15):
        x, y = rng.uniform(-0.075, 0.016), rng.uniform(-0.075, 0.025)
        r = rng.uniform(0.005, 0.008)
        sphere((x, y, r + 0.003), (r, r, r * 0.85), fruit)
    sphere((-0.09, -0.062, 0.011), (0.018, 0.029, 0.004), steel)
    box((-0.093, -0.117, 0.009), (0.008, 0.078, 0.004), steel, bevel=0.0018)
    revolve((0.015, 0.24, 0.001), [(0.001, 0), (0.034, 0), (0.045, 0.088),
                                   (0.041, 0.088), (0.031, 0.004), (0.001, 0.004)], ceramic)
    area((-0.37, 0.06, 0.48), (0, 0.03, 0), rng.uniform(7, 16), 0.43, (0.94, 0.91, 0.83))
    return Camera((0, -0.214, 0.147), (0.015, 0.059, 0.015),
                  (-0.09, -0.148, 0.01), (0.015, 0.28, 0.09), 6.4, 1.9, sensor=8.8)


def studio_product(rng):
    velvet = material("Backdrop", rng.choice(((0.036, 0.056, 0.084), (0.062, 0.031, 0.046))), grain=21)
    silver = material("Machined metal", (0.57, 0.59, 0.62), roughness=0.21, metal=0.94, grain=27)
    gold = material("Brass", (0.7, 0.36, 0.095), roughness=0.24, metal=0.90)
    dial = material("Watch dial", (0.021, 0.11, 0.085), roughness=0.36, grain=14)
    glass = material("Optical glass", (0.98, 0.99, 1), roughness=0.04, glass=1)
    box((0, 0.02, -0.016), (0.63, 0.65, 0.03), velvet, bevel=0.017)
    revolve((0, 0, 0), [(0.001, 0), (0.036, 0), (0.04, 0.005), (0.04, 0.014),
                        (0.035, 0.017), (0.031, 0.015), (0.031, 0.006), (0.001, 0.006)], silver)
    revolve((0, 0, 0.008), [(0.031, 0), (0.031, 0.001), (0.001, 0.001)], dial)
    for i in range(60):
        a = tau * i / 60
        mark = box((0.027 * cos(a), 0.027 * sin(a), 0.010),
                   (0.005 if i % 5 == 0 else 0.0016, 0.0007, 0.0005), gold, bevel=0.00015)
        mark.rotation_euler.z = a
    for angle, size, z in ((rng.uniform(0, tau), 0.030, 0.0115), (2.3, 0.022, 0.0128)):
        hand = box((0.28 * size * cos(angle), 0.28 * size * sin(angle), z),
                   (size, 0.0017, 0.0007), gold, bevel=0.0002)
        hand.rotation_euler.z = angle
    revolve((0, 0, 0.013), [(0.001, 0), (0.031, 0), (0.031, 0.002),
                            (0.023, 0.003), (0.001, 0.003)], glass)
    for direction in (-1, 1):
        for i in range(9):
            y = direction * (0.04 + 0.0055*i)
            for x, width in ((-0.013, 0.010), (0, 0.015), (0.013, 0.01)):
                box((x, y, 0.005), (width, 0.0051, 0.009), silver, bevel=0.0013)
    revolve((0.055, 0.054, 0), [(0.001, 0), (0.013, 0), (0.016, 0.006), (0.016, 0.027),
                                (0.014, 0.031), (0.012, 0.030), (0.012, 0.005), (0.001, 0.005)], glass)
    area((-0.15, 0.03, 0.25), (0, 0, 0), 8, 0.21, (1, 0.92, 0.80))
    area((0.17, 0.06, 0.14), (0, 0.017, 0), rng.uniform(2, 4), 0.046, (0.75, 0.86, 1))
    return Camera((-0.046, -0.213, 0.176), (0, 0.004, 0.008),
                  (0, -0.087, 0.008), (0, 0.083, 0.005), 62, rng.choice((4.0, 5.6, 8.0)), blades=9)


def flower(center, petal, pollen, rng):
    x, y, z = center
    count = rng.randrange(8, 14)
    for i in range(count):
        a = tau * i / count
        length = rng.uniform(0.014, 0.020)
        vertices = []
        for step in range(8):
            t = step / 7
            r = 0.0025 + t * length
            width = 0.0039 * sin(pi * t) ** 0.68 + 0.0002
            for side in (-1, -0.5, 0, 0.5, 1):
                vertices.append((x + r*cos(a) - width*side*sin(a), y + r*sin(a) + width*side*cos(a),
                                 z + 0.003*t*t + 0.0015*side*side*t))
        faces = [(j*5+k, j*5+k+1, (j+1)*5+k+1, (j+1)*5+k) for j in range(7) for k in range(4)]
        mesh("Petal", vertices, faces, petal, smooth=True)
    sphere(center, (0.004, 0.004, 0.0021), pollen)
    for i in range(26):
        a = i * 2.4
        r = 0.0038 * (i / 26) ** 0.5
        sphere((x + r*cos(a), y + r*sin(a), z + rng.uniform(0.0017, 0.003)),
               (0.00045, 0.00045, 0.00062), pollen)


def field_macro(rng):
    petal = material("Petal", rng.choice(((0.57, 0.095, 0.20), (0.28, 0.14, 0.50), (0.65, 0.37, 0.068))), grain=23)
    pollen = material("Pollen", (0.74, 0.44, 0.06), grain=27)
    leaf = material("Leaf and stem", (0.14, 0.26, 0.045), grain=40)
    shell = material("Beetle wing case", rng.choice(((0.13, 0.30, 0.14), (0.32, 0.10, 0.058))),
                     metal=0.42, roughness=0.25, grain=52)
    black = material("Beetle legs", (0.039, 0.022, 0.012), roughness=0.32)
    ground = material("Garden floor", (0.16, 0.13, 0.065), grain=57)
    box((0, 0.10, -0.055), (0.7, 0.7, 0.018), ground)
    flower((0, 0, 0.001), petal, pollen, rng)
    tube([(0, 0, -0.05), (0.002, 0.003, -0.021), (0, 0, 0.002)], 0.0011, leaf)
    for x, y in ((-0.035, 0.032), (0.051, 0.052), (0.020, 0.086), (-0.058, -0.015)):
        sphere((x, y, -0.016), (0.019, 0.005, 0.0008), leaf).rotation_euler.z = rng.uniform(0, tau)
        tube([(x*0.88, y+0.016, -0.05), (x, y, -0.016)], 0.00065, leaf)
    center_x = rng.uniform(0.003, 0.009)
    for side in (-1, 1):
        sphere((center_x + side*0.0014, -0.002, 0.0065), (0.00145, 0.0031, 0.0017), shell)
        for i in range(3):
            y = -0.005 + 0.0022*i
            tube([(center_x + side*0.001, y, 0.006), (center_x + side*0.004, y-0.001, 0.0055),
                  (center_x + side*0.005, y-0.002, 0.002)], 0.00022, black)
        tube([(center_x + side*0.0004, -0.006, 0.006),
              (center_x + side*0.0024, -0.009, 0.008),
              (center_x + side*0.0039, -0.011, 0.007)], 0.00015, black)
    sphere((center_x, -0.0055, 0.006), (0.0017, 0.0019, 0.00135), black)
    daylight((rng.choice((-1, 1)), -0.65, -0.72), rng.uniform(0.9, 2.2), (1, 0.90, 0.70))
    return Camera((0, -0.119, 0.085), (0, 0, 0.002), (0, -0.023, 0.007), (0, 0.023, 0.002),
                  80, rng.choice((4.0, 5.6, 8.0)), blades=9)


def rail_macro(rng):
    board = material("Solder mask", rng.choice(((0.032, 0.16, 0.10), (0.095, 0.039, 0.17))), grain=54)
    resin = material("Molded epoxy", (0.035, 0.042, 0.049), grain=37)
    silver = material("Solder", (0.55, 0.58, 0.61), roughness=0.24, metal=0.88)
    copper = material("Gold plating", (0.72, 0.47, 0.14), roughness=0.33, metal=0.86)
    ceramic = material("Capacitor ceramic", (0.55, 0.28, 0.092), roughness=0.4, grain=12)
    box((0, 0, -0.00075), (0.042, 0.047, 0.0015), board, bevel=0.00022)
    box((0.0007, 0.001, 0.0012), (0.0062, 0.007, 0.002), resin, bevel=0.00029)
    for side in (-1, 1):
        for i in range(9):
            y = -0.002 + 0.00072 * i
            x = side*0.0042 + 0.0007
            tube([(x, y, 0.00027), (x - side*0.00072, y, 0.00040),
                  (x - side*0.00093, y, 0.0011)], 0.00016, silver)
            sphere((x, y, 0.00017), (0.00052, 0.00023, 0.00024), silver)
            tube([(x, y, 0.00004), (x + side*0.0011, y, 0.00004),
                  (x + side*0.0038, y + 0.0026, 0.00004), (x + side*0.006, y + 0.0026, 0.00004)],
                 0.000075, copper)
    for x, y in ((-0.004, -0.004), (0.005, -0.005), (-0.005, 0.006), (0.004, 0.008), (0, -0.007)):
        height = rng.uniform(0.00055, 0.0012)
        box((x, y, height/2), (0.0018, 0.0009, height), ceramic, bevel=0.00015)
        for offset in (-0.001, 0.001):
            box((x + offset, y, height/2), (0.00045, 0.00098, height * 1.1), silver, bevel=0.00017)
    area((-0.03, 0.02, 0.035), (0, 0, 0), 0.028, 0.025, (0.91, 0.94, 1))
    area((0.02, -0.014, 0.023), (0, 0, 0), rng.uniform(0.008, 0.018), 0.012, (1, 0.83, 0.67))
    return Camera((0, -0.021, 0.031), (0, 0.001, 0.0005), (0, -0.0078, 0.001), (0, 0.009, 0),
                  70, 5.6, blades=7, rail=True)


BUILD_SCENES = {
    "landscape": landscape,
    "interior": interior,
    "tabletop": tabletop,
    "studio-product": studio_product,
    "field-macro": field_macro,
    "rail-macro": rail_macro,
}


def focus_planes(near, far, width, setup):
    # Thin-lens circle of confusion, in output pixels per reciprocal meter.
    # Limit the blur diameter midway between two frames to about 2 pixels.
    blur_scale = setup.lens**2 * width / (1000 * setup.aperture * setup.sensor)
    if setup.rail:
        step = 4 * ((near + far) / 2)**2 / blur_scale
        intervals = max(3, ceil((far - near) / step))
        return [near + (far - near) * i / intervals for i in range(intervals + 1)]
    intervals = max(3, ceil((1 / near - 1 / far) * blur_scale / 4))
    return [1 / (1 / near + (1 / far - 1 / near) * i / intervals) for i in range(intervals + 1)]


def render(scene_id, spec, width, samples, output):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.world = bpy.data.worlds.new("Ambient")
    scene.world.use_nodes = True
    background = scene.world.node_tree.nodes.get("Background")
    background.inputs["Color"].default_value = (0.42, 0.42, 0.42, 1)
    background.inputs["Strength"].default_value = 0.15

    rng = Random(f"{spec['seed']}:{spec['variant']}:{spec['scenario']}")
    setup = BUILD_SCENES[spec["scenario"]](rng)
    scene.render.engine = "CYCLES"
    scene.cycles.samples = samples
    scene.cycles.seed = rng.randrange(1 << 20)
    scene.cycles.use_denoising = True
    scene.render.resolution_x, scene.render.resolution_y = width, round(width * 2 / 3)
    scene.render.resolution_percentage = 100
    settings = scene.render.image_settings
    settings.file_format, settings.color_mode, settings.color_depth = "OPEN_EXR", "RGB", "32"
    settings.exr_codec = "ZIP"

    location = Vector(setup.location)
    forward = (Vector(setup.aim) - location).normalized()
    near = (Vector(setup.near) - location).dot(forward)
    far = (Vector(setup.far) - location).dot(forward)
    planes = focus_planes(near, far, width, setup)
    working_distance = planes[len(planes) // 2]
    bpy.ops.object.camera_add(location=location, rotation=forward.to_track_quat("-Z", "Y").to_euler())
    camera = bpy.context.object
    scene.camera = camera
    camera.data.sensor_fit = "HORIZONTAL"
    camera.data.lens, camera.data.sensor_width = setup.lens, setup.sensor
    camera.data.clip_start, camera.data.clip_end = near / 10, 1200
    camera.data.dof.use_dof = True
    camera.data.dof.aperture_fstop = setup.aperture
    camera.data.dof.aperture_blades = setup.blades

    print(f"Rendering scene {scene_id} ({len(planes)} frames and reference)", flush=True)
    directory = output / scene_id
    directory.mkdir(parents=True)
    records = []
    for index, plane in enumerate(planes):
        offset = plane - working_distance if setup.rail else 0
        camera.location = location + forward * offset
        camera.data.dof.focus_distance = working_distance if setup.rail else plane
        file = directory / f"frame_{index:05d}.exr"
        scene.render.filepath = str(file)
        bpy.ops.render.render(write_still=True)
        entry = {"path": file.relative_to(output).as_posix(), "scene_id": scene_id, "role": "frame",
                 "source_family": spec["source_family"], "aperture_f_number": setup.aperture,
                 "focus_distance_m": camera.data.dof.focus_distance}
        if setup.rail:
            entry["rail_offset_m"] = offset
        records.append(entry)

    camera.location = location
    camera.data.dof.use_dof = False
    scene.cycles.samples = max(24, samples)
    reference = directory / "reference.exr"
    scene.render.filepath = str(reference)
    bpy.ops.render.render(write_still=True)
    records.append({"path": reference.relative_to(output).as_posix(), "scene_id": scene_id, "role": "reference",
                    "source_family": spec["source_family"]})
    metadata = {**spec, "sensor_width_mm": setup.sensor, "focal_length_mm": setup.lens,
                "capture_mode": "axial rail" if setup.rail else "fixed camera", "focus_range_m": [near, far]}
    return records, metadata


def main(request_path):
    request = json.loads(request_path.read_text())
    output = request_path.parent / "frames"
    files, scenes = [], {}
    for scene_id, spec in request["scenes"].items():
        records, scenes[scene_id] = render(scene_id, spec, request["width"], request["samples"], output)
        files.extend(records)
    (request_path.parent / "rendered.json").write_text(json.dumps({"files": files, "scenes": scenes}))


if __name__ == "__main__":
    main(Path(sys.argv[sys.argv.index("--") + 1]))
