"""Author a metric, generically modeled M3 brass insert for a controlled holdout."""

from argparse import ArgumentParser
from math import tau
from pathlib import Path
import sys

import bpy
import numpy as np


HEIGHT_MM = 5.7
PITCH_MM = .5


def bands(theta, z):
    """Opposite helical knurls with flat crests and a smooth center relief."""
    def ramp(left, right):
        return np.clip(np.minimum((z - left) / .17, (right - z) / .17), 0, 1)
    lower = ramp(.43, 2.42)
    upper = ramp(2.81, 5.27)
    crest_a = np.clip(1 - np.abs((theta / tau * 30 + z * .53) % 1 - .5) * 2.8, 0, .92)
    crest_b = np.clip(1 - np.abs((theta / tau * 30 - z * .53) % 1 - .5) * 2.8, 0, .92)
    collar = np.interp(z, [0, .23, .46, 2.36, 2.54, 2.73, 2.93, 5.17, 5.34, 5.5, HEIGHT_MM],
                      [1.80, 1.97, 2.04, 2.04, 1.96, 1.96, 2.04, 2.04, 2.11, 2.19, 2.12])
    tool = .0032 * np.sin(z * tau * 30 + .3 * np.sin(theta * 3))
    return collar + .28 * (lower * crest_a + upper * crest_b) + tool


def bore(theta, z):
    """A continuous 0.5 mm pitch thread and chamfered entries."""
    phase = (z / PITCH_MM - theta / tau + .19) % 1
    tooth = np.clip((np.abs(phase - .5) - .064) / .31, 0, 1)
    entry = np.clip(1 - np.minimum(z, HEIGHT_MM - z) / .28, 0, 1)
    return (1 - entry) * (1.23 + .25 * tooth) + entry * 1.62


def create(seed):
    rng = np.random.default_rng(seed)
    count = 384
    theta = np.arange(count) * tau / count
    zs = np.linspace(0, HEIGHT_MM, 385)
    vertices = []
    for z, radius in [(z, bands(theta, z)) for z in zs] + [(z, bore(theta, z)) for z in zs[::-1]]:
        vertices.extend(zip(radius * np.cos(theta) * .001, radius * np.sin(theta) * .001,
                            np.full(count, z * .001)))
    rings = len(zs) * 2
    faces = []
    for row in range(rings):
        for col in range(count):
            left = row * count + col
            right = row * count + (col + 1) % count
            next_left = ((row + 1) % rings) * count + col
            next_right = ((row + 1) % rings) * count + (col + 1) % count
            faces.append((left, right, next_right, next_left))

    mesh = bpy.data.meshes.new("M3 helical brass insert")
    mesh.from_pydata(vertices, [], faces)
    mesh.update()
    obj = bpy.data.objects.new("M3 helical brass insert", mesh)
    bpy.context.scene.collection.objects.link(obj)
    smooth = np.ones(len(faces), dtype=bool)
    smooth[len(zs) * count - count:len(zs) * count] = False
    smooth[-count:] = False
    mesh.polygons.foreach_set("use_smooth", smooth)

    # Three finishes represent the knurled stock, cut bore, and turning marks.
    for name, reflectance, roughness in [
        ("Knurled brass", (.78, .49, .186), .324),
        ("Cut bore", (.69, .43, .171), .288),
        ("Turned bands and faces", (.82, .54, .215), .282),
    ]:
        material = bpy.data.materials.new(name)
        material.use_nodes = True
        bsdf = material.node_tree.nodes["Principled BSDF"]
        bsdf.inputs["Base Color"].default_value = (*tuple(np.asarray(reflectance) * rng.uniform(.96, 1.04)), 1)
        bsdf.inputs["Metallic"].default_value = 1
        bsdf.inputs["Roughness"].default_value = roughness
        mesh.materials.append(material)
    ring_material = np.ones(rings, dtype=np.int32)
    ring_material[:len(zs)] = np.where(((zs > .47) & (zs < 2.42)) | ((zs > 2.81) & (zs < 5.23)), 0, 2)
    ring_material[-1] = 2
    mesh.polygons.foreach_set("material_index", np.repeat(ring_material, count))
    return obj


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--seed", type=int, default=62614)
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1:])
    bpy.ops.wm.read_factory_settings(use_empty=True)
    create(args.seed)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    bpy.ops.export_scene.gltf(filepath=str(args.output.resolve()), export_format="GLB",
                              export_animations=False, export_texcoords=False)


if __name__ == "__main__":
    main()
