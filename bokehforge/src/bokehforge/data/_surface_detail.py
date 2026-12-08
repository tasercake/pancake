"""Metric shading relief below the native texture band of macro supports."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Relief:
    grain_m: tuple[float, float]
    micrograin_m: tuple[float, float]
    height_m: float
    fine_fraction: float


# Physical wavelengths and relief amplitudes for artist-authored substrate
# finish. The scan supplies the broad pattern and its own normal component.
SURFACE_RELIEF = {
    "bark": Relief((.00024, .0021), (.000070, .00039), .000019, .24),
    "wood": Relief((.00016, .00020), (.000043, .000049), .000012, .24),
    "finished-wood": Relief((.00016, .00019), (.000047, .000058), .000004, .20),
    "litter": Relief((.00035, .00051), (.000083, .00012), .000019, .24),
    "soil": Relief((.00046, .00052), (.00011, .00013), .000027, .21),
    "stone": Relief((.00031, .00040), (.000075, .00011), .000021, .17),
    "aggregate": Relief((.00045, .00051), (.00010, .00012), .000024, .24),
    "fabric": Relief((.000055, .00011), (.000024, .000046), .000003, .20),
    "leather": Relief((.00019, .00028), (.000053, .000079), .000009, .19),
}


def _grain(graph, uv, tile_m, wavelength_m, label):
    mapping = graph.nodes.new("ShaderNodeVectorMath")
    mapping.label = label + " metric scale"
    mapping.operation = "MULTIPLY"
    x, y = (span / wavelength for span, wavelength in zip(tile_m, wavelength_m, strict=True))
    mapping.inputs[1].default_value = (x, y, 1)
    graph.links.new(uv, mapping.inputs[0])
    noise = graph.nodes.new("ShaderNodeTexNoise")
    noise.label = label
    noise.inputs["Scale"].default_value = 1
    noise.inputs["Detail"].default_value = 1
    noise.inputs["Roughness"].default_value = .57
    noise.inputs["Distortion"].default_value = .16
    graph.links.new(mapping.outputs["Vector"], noise.inputs["Vector"])
    return noise.outputs["Fac"]


def detail_normal(graph, uv, record, normal=None, *, wetness=0):
    """Layer fine surface relief onto a native PBR normal using metric UVs."""
    profile = SURFACE_RELIEF.get(record.get("surface_family"))
    tile_m = record.get("tile_m")
    if profile is None or not tile_m:
        return normal

    grain = _grain(graph, uv, tile_m, profile.grain_m, "Substrate grain")
    fine = _grain(graph, uv, tile_m, profile.micrograin_m, "Fine microfacet relief")
    height = graph.nodes.new("ShaderNodeMath")
    height.label = "Two physical scales of authored relief"
    height.operation = "MULTIPLY_ADD"
    height.inputs[1].default_value = profile.fine_fraction
    graph.links.new(fine, height.inputs[0])
    graph.links.new(grain, height.inputs[2])
    bump = graph.nodes.new("ShaderNodeBump")
    bump.label = "Macro substrate microrelief"
    bump.inputs["Distance"].default_value = profile.height_m
    bump.inputs["Strength"].default_value = .56 * (1 - .42 * wetness)
    graph.links.new(height.outputs[0], bump.inputs["Height"])
    if normal is not None:
        graph.links.new(normal, bump.inputs["Normal"])
    return bump.outputs["Normal"]
