"""Add surface relief without changing the mapped colors of imported scans."""

from pathlib import Path

import bpy


DIRECTORY = Path(__file__).with_name("scan_detail")
CAP_RELIEF = ("fungi-cap-microdetail-height.png", .008, .000060, .34)
ELYTRA_RELIEF = ("beetle-elytra-microdetail-height.png", .004, .000012, .17)
DETAILS = {
    "porcini_scan": ("defaultMat", CAP_RELIEF, "porcini_scan-cap-mask.png"),
    "woodland_mushroom_scan": ("Default_OBJ", CAP_RELIEF, "woodland_mushroom_scan-cap-mask.png"),
    "hercules_beetle_scan": ("defaultMat", ELYTRA_RELIEF, None),
    "potato_beetle_scan": ("Leptinotarsa_decemlineata", ELYTRA_RELIEF, None),
    "tiger_beetle_scan": ("Cicindela_Frankenstein_3.000", ELYTRA_RELIEF, None),
}


def add_scan_relief(name, material, shader):
    detail = DETAILS.get(name)
    if detail is None:
        return
    material_name, (image_name, repeat_m, distance_m, strength), mask_name = detail
    if material.name != material_name and not material.name.startswith(f"{material_name}."):
        return
    graph = material.node_tree
    normal = shader.inputs["Normal"]

    # The relief uses metres in the scene. The masks still use the original
    # atlas so the cap, gills and stem keep their different surface finishes.
    position = graph.nodes.new("ShaderNodeNewGeometry")
    scale = graph.nodes.new("ShaderNodeVectorMath")
    scale.operation = "SCALE"
    scale.inputs["Scale"].default_value = 1 / repeat_m
    graph.links.new(position.outputs["Position"], scale.inputs[0])
    height = graph.nodes.new("ShaderNodeTexImage")
    height.image = bpy.data.images.load(str(DIRECTORY / image_name), check_existing=True)
    height.image.colorspace_settings.name = "Non-Color"
    height.extension = "REPEAT"
    height.projection, height.projection_blend = "BOX", .32
    graph.links.new(scale.outputs["Vector"], height.inputs["Vector"])

    bump = graph.nodes.new("ShaderNodeBump")
    bump.label = "Scan surface relief"
    bump.inputs["Distance"].default_value = distance_m
    bump.inputs["Strength"].default_value = strength
    if mask_name is not None:
        coordinates = graph.nodes.new("ShaderNodeTexCoord")
        mask = graph.nodes.new("ShaderNodeTexImage")
        mask.image = bpy.data.images.load(str(DIRECTORY / mask_name), check_existing=True)
        mask.image.colorspace_settings.name = "Non-Color"
        mask.extension = "EXTEND"
        weight = graph.nodes.new("ShaderNodeMath")
        weight.operation = "MULTIPLY"
        weight.inputs[1].default_value = strength
        graph.links.new(coordinates.outputs["UV"], mask.inputs["Vector"])
        graph.links.new(mask.outputs["Color"], weight.inputs[0])
        graph.links.new(weight.outputs["Value"], bump.inputs["Strength"])
    if normal.is_linked:
        graph.links.new(normal.links[0].from_socket, bump.inputs["Normal"])
    graph.links.new(height.outputs["Color"], bump.inputs["Height"])
    graph.links.new(bump.outputs["Normal"], normal)
