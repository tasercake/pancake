"""Validate Stackroom prompts and save the reconstructed subject at macro scale."""

import json
from math import cos, radians, sin, tan
import re

import numpy as np
from scipy.spatial.transform import Rotation

from .calibration import calibrate
from .runtime import EXPORT_SETTINGS, sha256


PROMPT_LIMIT = 8192
MEASURE = re.compile(
    r"(?<![\w.])(\d+(?:\.\d+)?)\s*(mm|cm|µm|μm|um|millimet(?:er|re)s?|centimet(?:er|re)s?)\b", re.I,
)
EXAMPLE_PROMPTS = {
    "Jewel beetle": "A green 32 mm jewel beetle with a bronze-red stripe on each wing case, six articulated legs, and two antennae.",
    "Raspberry": "A ripe 21 mm red raspberry with fleshy drupelets and an exposed hollow at its base.",
    "Smoky quartz": "A 43 mm cluster of pale smoky quartz crystals on a rough mineral matrix, with uneven hexagonal tips and cloudy zones.",
    "Brass insert": "A 5.7 mm yellow-brass heat-set insert with two opposed knurl bands, a threaded through-bore, and edge chamfers.",
    "Pinecone": "A 59 mm dry open pinecone with overlapping woody scales, dark recesses, ridged grain, and asymmetric tips.",
    "Origami crane": "A 32 mm origami crane folded from burgundy paper, with a pointed beak, spread wings, and sharp, layered creases.",
    "Leaf with dew": "A 54 mm waxy camellia leaf with a prominent midrib, fine secondary veins, and clear water droplets.",
}


def prompt_request(form):
    if not isinstance(form, dict) or form.keys() - {"prompt", "seed"} or not isinstance(form.get("prompt"), str):
        raise ValueError("Send a text prompt and, optionally, a seed.")
    prompt = form["prompt"].strip()
    if not prompt or len(prompt) > PROMPT_LIMIT:
        raise ValueError(f"Enter a prompt of 1 to {PROMPT_LIMIT} characters.")
    extent = 25.
    if match := MEASURE.search(prompt):
        number, unit = match.groups()
        unit = unit.casefold()
        factor = .001 if unit in {"µm", "μm", "um"} else 10 if unit.startswith("c") else 1
        extent = float(number) * factor
        if not .5 <= extent <= 300:
            raise ValueError("Describe a subject between 0.5 and 300 mm across.")
    subject = {"prompt": prompt, "label": " ".join(prompt.split())[:140], "extent_m": extent / 1000}
    if "seed" in form:
        seed = form["seed"]
        if type(seed) is not int or not 0 <= seed < 2**32:
            raise ValueError("Enter a seed from 0 to 4294967295.")
        subject["seed"] = seed
    return subject


def review_cameras(extent_m, span):
    height = float(.52 * span[2])
    fov = radians(27)
    width, vertical = 1280, 1024
    focal = vertical / (2 * tan(fov / 2))
    cameras = []
    for label, field, angles in (
        ("overview", extent_m * 1.25, ((0, 41), (25, 32), (86, 18), (160, 32), (246, 45), (315, 73))),
        ("detail", extent_m * .83, ((14, 45), (92, 29))),
    ):
        distance = field / (2 * tan(fov / 2))
        for index, (yaw, pitch) in enumerate(angles, 1):
            yaw, pitch = radians(yaw), radians(pitch)
            back = np.array([-sin(yaw) * cos(pitch), cos(yaw) * cos(pitch), sin(pitch)])
            right = np.array([-cos(yaw), -sin(yaw), 0])
            quaternion = Rotation.from_matrix(np.column_stack((right, np.cross(back, right), back)))
            cameras.append({
                "position": (back * distance + [0, 0, height]).tolist(),
                "quaternion_wxyz": quaternion.as_quat(scalar_first=True).tolist(),
                "intrinsics_px": [focal, focal, width / 2, vertical / 2],
                "label": f"{label}-{index}",
            })
    return {"space": "source", "resolution": [1, vertical, width], "cameras": cameras}


def export_asset(folder, job):
    receipt = folder / "generation.json"
    native = folder / "native.ply"
    ply = folder / "source.ply"
    inference = json.loads(receipt.read_text(encoding="utf-8"))
    if (inference.get("seed") != job["seed"] or inference.get("prompt") != job["prompt"]
            or inference.get("source_ply_sha256") != sha256(native)):
        raise ValueError("The generator receipt does not match this prompt and PLY.")
    extent_m = job["extent_m"]
    span, calibration = calibrate(native, ply, extent_m, job["seed"], EXPORT_SETTINGS, inference)
    capture = folder / "capture"
    capture.mkdir()
    (capture / "capture.json").write_text(
        json.dumps({"positions_to_metres": 1., "source_extent_m": extent_m}), encoding="utf-8",
    )
    (folder / "trajectory.json").write_text(json.dumps(review_cameras(extent_m, span)), encoding="utf-8")
    receipt.write_text(json.dumps({
        **inference, "label": job["label"], "model": "Text-to-splat", "up": "z", "camera_mode": "scene",
        "extent_m": extent_m, "closest_vertical_field_m": .83 * extent_m, "focus_fractions": [.10, .50, .92],
        "support": False, "orbit_center": [0., 0., float(.52 * span[2])],
        "calibration_settings": EXPORT_SETTINGS, "calibration": calibration,
        "gaussians": calibration["kept_gaussians"], "ply_sha256": sha256(ply),
    }, indent=2, allow_nan=False) + "\n", encoding="utf-8")
    native.unlink()
