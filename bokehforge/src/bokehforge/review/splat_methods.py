"""Generation settings shared by the Stackroom form and the batch runner."""

import math
import re


BEETLE = (
    "A sharp entomology macro photograph of a single metallic emerald jewel beetle on a dark dry walnut twig. "
    "Three-quarter view with the head near the camera and the ridged golden-green wing cases farther back. "
    "The insect is centered and fills two thirds of the image, with six jointed legs, curved antennae and fine "
    "surface pits. Dark charcoal studio background, diffuse side lighting, deep focus, no lens blur."
)
WATCH = (
    "A sharp studio macro photograph of an antique brass pocket watch movement on charcoal velvet. A single "
    "round mechanism is centered and fills two thirds of the frame. Low three-quarter angle across exposed "
    "interlocking toothed cogs, a raised spiral balance wheel, slotted screws and ruby jewel bearings at different "
    "depths. Engraved brass with fine scratches, diffuse side lighting, deep focus, no lens blur."
)
DORSAL_BEETLE = (
    "True-color natural history collection photograph of one adult Japanese jewel beetle, Chrysochroa fulgidissima. "
    "Frame the entire specimen as an overhead composition with the beetle occupying only the middle half of the "
    "picture. A wide margin of unoccupied, fine-grained charcoal specimen board surrounds the legs and antenna tips "
    "on all four sides. View the resting specimen from above and slightly from the head end so the head, thorax and "
    "closed wing cases make one uninterrupted, elongated silhouette. Its body is long and tapered with two smooth hard "
    "metallic forest-green wing cases meeting at a clear center seam. One narrow dark reddish-purple stripe and tiny "
    "shallow punctures run down each wing case. Two short serrated dark antennae emerge from the head. Six slender "
    "dark-green segmented legs are spread as three pairs with distinct gaps between legs. Soft neutral overhead light "
    "reveals small details and preserves color and reflection detail. Deep even focus with the clarity of a focus-stacked "
    "entomology catalog image."
)
ORBIT_BEETLE = (
    "An entomology macro studio turntable of one emerald jewel beetle resting on a short "
    "piece of walnut twig. The same beetle is centered in every view, with three pairs of slender "
    "jointed black legs, two serrated antennae and two closed metallic green wing cases with fine "
    "longitudinal pits. Show its complete form from front, sides, rear and from above. Soft even "
    "neutral lighting, matte charcoal surroundings, large margins, all in focus."
)
ORBIT_WATCH = (
    "A studio macro turntable view of one intact antique brass pocket watch movement, "
    "a round machined metal mechanism with exposed fine toothed gears, slotted screws, a spiral "
    "balance wheel, ruby jewel bearings and a solid metal back plate. Its front, edges, and back "
    "are the same object seen around a full circle. Center the complete piece with ample margin. "
    "Neutral soft diffuse lighting, matte charcoal surroundings, high detail, all in focus."
)
ISOLATED_BEETLE = (
    "An isolated metallic emerald jewel beetle with a ribbed green wing case, gold flecks, dark curved antennae "
    "and six jointed legs. Photoreal macro specimen with a raised head and no pedestal."
)
ISOLATED_WATCH = (
    "An isolated antique brass pocket watch movement, with exposed interlocking toothed gears, finely ridged "
    "screws, a raised spiral balance wheel and ruby jewel bearings. Photoreal macro, circular mechanism."
)
NEGATIVE_VIDEO = (
    "Background blur, Blurred background, Blurred scene, Artifacts, not aesthetic, not realistic, rendered "
    "noise, low quality movement, low quality video, low quality image, deformed, disfigured, distorted, extra "
    "limbs, cloned face, skinny, glitchy, double torso, extra arms, extra hands, mangled fingers, missing lips, "
    "ugly face, distorted legs, fused fingers, too many fingers, long neck"
)

DEFAULT_METHOD = "flashworld"
SEED_MODULUS = 2**32
MAX_SAFE_INTEGER = 2**53 - 1


def field(label, kind, default, **constraints):
    return {"label": label, "kind": kind, "default": default, **constraints}


def number(label, default, minimum, maximum, *, kind="number"):
    return field(label, kind, default, min=minimum, max=maximum)


def integer(label, default, minimum, maximum):
    return number(label, default, minimum, maximum, kind="integer")


def text(label, default="", *, kind="text", **constraints):
    return field(label, kind, default, **constraints)


def sampler(label):
    return {
        "steps": integer(f"{label} steps", 25, 1, 250),
        "guidance": number(f"{label} guidance", 7.5, 0, 30),
        "interval": field(f"{label} guidance interval", "list", [.5, .95], min=0, max=1, length=2),
        "shift": number(f"{label} time rescale", 3, .01, 20),
    }


def presets(isolated=False, *, beetle_seed=42):
    return {
        "Jewel beetle": {"seed": beetle_seed, "prompt": ISOLATED_BEETLE if isolated else BEETLE},
        "Watch movement": {"seed": 43, "prompt": ISOLATED_WATCH if isolated else WATCH},
    }


IMAGE_FIELDS = {
    "image": text("Conditioning image", kind="path", hint="Path relative to the input folder. Leave blank to render the prompt with Iris."),
    "mask_erosion": integer("Mask erosion in pixels", 1, 0, 32),
    "steps": integer("Denoising steps", 50, 1, 250),
    "guidance": number("Guidance", 3, 0, 30),
    "shift": number("Flow shift", 3, .01, 20),
    "iris_width": integer("Iris width in pixels", 1344, 256, 2048),
    "iris_height": integer("Iris height in pixels", 896, 256, 2048),
    "iris_sigmas": field("Iris sigma schedule", "list", [1, .938, .833, .625], min=0, max=1),
}
RGBD_FIELDS = {
    "observations": text("RGB-D project folder", kind="path", required=True,
                         hint="Relative input path. Use {seed} to select a different project for each asset."),
    "views": field("Observation angles in degrees", "list", [], min=-360, max=360, allow_empty=True,
                   hint="Leave blank to use every calibrated observation, including overhead and underside views."),
    "stride": integer("Pixel sampling stride", 2, 1, 32),
    "vary_sampling": field("Vary pixel sampling with seed", "boolean", False),
    "voxel": number("Voxel size multiplier", 1.42, .1, 10),
    "continuity": number("Depth discontinuity limit", 8, .1, 50),
    "view_weight": number("Reference camera weight", .65, 0, 1),
    "footprint": number("Tangent scale multiplier", 1.18, .01, 10),
    "thickness": number("Normal scale multiplier", .2, .01, 10),
    "opacity": number("Opacity logit", 1.96, -12, 12),
}
MESH_TRANSFORM = {
    "mesh_scale": number("Mesh scale", 1, .001, 1000),
    "mesh_translation": field("Mesh translation (X, Y, Z)", "list", [0, 0, 0], length=3),
    "mesh_rotation": field("Mesh rotation in degrees (X, Y, Z)", "list", [0, 0, 0], length=3),
}
COMPANION_MESH = {
    "mesh": text("Staging mesh (GLB)", kind="path",
                 hint="Optional GLB for the generated splats. Use the mesh transform to align it with the subject."),
    **MESH_TRANSFORM,
}
BACKING_MESH = {
    "mesh": text("Backing mesh (GLB)", kind="path", required=True,
                 hint="Relative input path. Use a GLB in the same coordinate system as the observations."),
    "mesh_offset": number("Splat offset above surface", .16, 0, 2),
    **MESH_TRANSFORM,
}
METHODS = {
    "flashworld": {
        "label": "FlashWorld", "presets": {
            "Jewel beetle": {"seed": 73, "prompt": ORBIT_BEETLE},
            "Watch movement": {"seed": 43, "prompt": ORBIT_WATCH},
            "Dorsal jewel beetle": {"seed": 73, "prompt": DORSAL_BEETLE},
        },
        "fields": {
            "views": integer("Camera views", 24, 2, 96),
            "arc": field("Orbit arc in degrees", "number", 360, min=-360, max=360,
                         hint="Use 360 for a complete orbit or a smaller arc for a specific photographic view."),
            "spherical_orbit": field("Spherical orbit", "boolean", True,
                                     hint="A complete orbit samples above and below the subject. Turn off to use a raised orbit."),
            "orbit_elevation": field("Elevation limit in degrees", "number", 90, min=0, max=90,
                                     hint="A spherical orbit uses this limit in both directions."),
            "isolate_subject": field("Isolate the full-orbit subject", "boolean", True),
            "subject_extent": field("Subject radius / camera radius", "number", .55, min=.1, max=2,
                                    hint="Increase to keep more staging around the subject."),
            "distance": number("Orbit radius", 2.2, .01, 100),
            "focal_ratio": number("Focal length / image width", 1.55, .05, 10),
            "width": integer("Width in pixels", 704, 128, 1536),
            "height": integer("Height in pixels", 480, 128, 1536),
            "timesteps": field("Denoising timesteps", "list", [0, 250, 500, 750], min=0, max=999),
            "shift": number("Flow shift", 3, .01, 20),
            "feedback": field("Rasterized feedback", "boolean", True),
            "view_chunk": integer("Decode views per chunk", 2, 1, 96),
            "offload": field("Offload transformer during decode", "boolean", True),
            "trajectory": text("Custom trajectory JSON", kind="path", hint="Optional OpenGL camera-to-world poses and pixel intrinsics."),
            **COMPANION_MESH,
        },
    },
    "trellis": {
        "label": "TRELLIS-text-xlarge", "presets": presets(isolated=True),
        "fields": {**{f"{group}_{key}": spec for group, label in (("sparse", "Sparse"), ("latent", "Latent"))
                      for key, spec in sampler(label).items()}, **COMPANION_MESH},
    },
    "vist3a": {
        "label": "VIST3A-1.3B · Wan / AnySplat", "presets": presets(),
        "fields": {
            "spherical_orbit": field("Request spherical camera motion", "boolean", True,
                                     hint="Ask Wan for a complete orbit with overhead and underside views."),
            "width": integer("Width in pixels", 512, 128, 1024),
            "height": integer("Height in pixels", 512, 128, 1024),
            "frames": integer("Video frames (4n + 1)", 13, 5, 49),
            "steps": integer("UniPC steps", 50, 1, 250),
            "guidance": number("Guidance", 7.5, 1, 30),
            "shift": number("Flow shift", 5, .01, 20),
            "negative_prompt": text("Negative prompt", NEGATIVE_VIDEO, kind="textarea"),
            "sh_dc_only": field("Export DC color only", "boolean", False,
                                hint="Enable for a smaller PLY with fixed color per Gaussian."),
            **COMPANION_MESH,
        },
    },
    "triposplat": {
        "label": "TripoSplat · Image or Iris prompt", "presets": presets(), "fields": {**IMAGE_FIELDS, **COMPANION_MESH},
    },
    "idol": {
        "label": "Idol · Image or Iris prompt", "presets": presets(),
        "fields": {**IMAGE_FIELDS, "gaussians": field("Gaussians", "choice", 262144, choices=[262144, 1048576]),
                   **COMPANION_MESH},
    },
    "rgbd": {
        "label": "Calibrated RGB-D · Surface splats", "presets": {}, "fields": RGBD_FIELDS,
    },
    "rgbd-mesh": {
        "label": "Calibrated RGB-D · Mesh and splats", "presets": {},
        "fields": {**RGBD_FIELDS, **BACKING_MESH, "opacity": number("Opacity logit", -.84, -12, 12)},
    },
}


def value_for(spec, value):
    label, kind = spec["label"], spec["kind"]
    if kind in {"text", "textarea", "path"}:
        if not isinstance(value, str) or len(value) > 8192 or "\0" in value:
            raise ValueError(f"Invalid {label.lower()}")
        if spec.get("required") and not value.strip():
            raise ValueError(f"Enter {label.lower()}")
    elif kind == "boolean":
        if type(value) is not bool:
            raise ValueError(f"{label} must be enabled or disabled")
    elif kind == "choice":
        if type(value) is not type(spec["default"]) or value not in spec["choices"]:
            raise ValueError(f"Choose a supported value for {label.lower()}")
    else:
        if kind == "list":
            minimum = 0 if spec.get("allow_empty") else 1
            if not isinstance(value, list) or not minimum <= len(value) <= 96:
                raise ValueError(f"{label} needs a list of numbers")
            if "length" in spec and len(value) != spec["length"]:
                raise ValueError(f"{label} needs {spec['length']} values")
            sequence = value
        else:
            sequence = (value,)
        for item in sequence:
            if type(item) not in (float, int) or abs(item) > MAX_SAFE_INTEGER or not math.isfinite(item):
                raise ValueError(f"{label} needs finite numbers")
            if kind == "integer" and type(item) is not int:
                raise ValueError(f"{label} must be a whole number")
            if item < spec.get("min", -math.inf) or item > spec.get("max", math.inf):
                raise ValueError(f"{label} is outside its supported range")
    return value


def validate_batch(form):
    method = form.get("method")
    if not isinstance(method, str) or method not in METHODS:
        raise ValueError("Choose a generation method")
    recipe = METHODS[method]
    fields = recipe["fields"]
    supplied = form.get("settings", {})
    if not isinstance(supplied, dict) or supplied.keys() - fields.keys():
        raise ValueError("Unknown generation settings")
    settings = {key: value_for(spec, supplied.get(key, spec["default"])) for key, spec in fields.items()}
    label = value_for(text("Asset name", recipe["label"]), form.get("label", recipe["label"])).strip()
    preset = next(iter(recipe["presets"].values()), {"seed": 42, "prompt": ""})
    prompt = value_for(text("Prompt"), form.get("prompt", preset["prompt"])).strip()
    if recipe["presets"] and not (prompt or settings.get("image")):
        raise ValueError("Enter a prompt or choose a conditioning image")
    if method == "flashworld":
        if not settings["trajectory"] and (settings["width"] % 16 or settings["height"] % 16):
            raise ValueError("FlashWorld dimensions must be multiples of 16")
        if (not settings["trajectory"] and abs(settings["arc"]) == 360 and settings["spherical_orbit"]
                and settings["orbit_elevation"] > 0 and settings["views"] < 3):
            raise ValueError("A spherical orbit needs at least three camera views")
        times = settings["timesteps"]
        if times != sorted(set(times)) or any(t % 1 for t in times):
            raise ValueError("FlashWorld timesteps must be ascending, distinct whole numbers")
    if method == "vist3a" and (settings["frames"] % 4 != 1 or settings["width"] % 16 or settings["height"] % 16):
        raise ValueError("VIST3A needs multiples of 16 for image dimensions and 4n + 1 frames")
    if method in {"triposplat", "idol"} and not settings["image"]:
        if settings["iris_width"] % 16 or settings["iris_height"] % 16:
            raise ValueError("Iris dimensions must be multiples of 16")
        if settings["iris_sigmas"] != sorted(set(settings["iris_sigmas"]), reverse=True):
            raise ValueError("Iris sigmas must be descending and distinct")
    if method == "trellis" and any(settings[f"{group}_interval"] != sorted(settings[f"{group}_interval"])
                                   for group in ("sparse", "latent")):
        raise ValueError("Guidance intervals must be ascending")
    if "views" in settings and isinstance(settings["views"], list) and len(set(settings["views"])) != len(settings["views"]):
        raise ValueError("Choose distinct observation angles")
    count = value_for(integer("Asset count", 1, 1, MAX_SAFE_INTEGER), form.get("count", 1))
    seed = value_for(integer("Starting seed", preset["seed"], 0, SEED_MODULUS - 1), form.get("seed", preset["seed"]))
    step = value_for(integer("Seed step", 1, 0, SEED_MODULUS - 1), form.get("seed_step", 1))
    if not label or len(label) > 140:
        raise ValueError("Asset name must contain 1–140 characters")
    return {"method": method, "settings": settings, "label": label, "prompt": prompt,
            "count": count, "seed": seed, "seed_step": step}


def seed_at(batch, index):
    return (batch["seed"] + index * batch["seed_step"]) % SEED_MODULUS


def input_path(root, key, value, seed):
    if re.search(r"[{}]", value.replace("{seed}", "")):
        raise ValueError("Only {seed} may appear in an input path")
    path = (root / value.replace("{seed}", str(seed))).resolve()
    if not path.is_relative_to(root) or path == root:
        raise ValueError(f"{key} must be inside the configured input folder")
    exists = path.is_dir() if key == "observations" else path.is_file()
    if exists:
        return path
    raise ValueError(f"Input is unavailable: {value}")
