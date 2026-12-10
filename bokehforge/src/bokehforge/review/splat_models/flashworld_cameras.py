"""FlashWorld camera paths and conversion to the exported PLY coordinates."""

import json
import math
from pathlib import Path

from scipy.spatial.transform import Rotation


def closed_orbit(settings):
    return not settings["trajectory"] and abs(settings["arc"]) == 360


def spherical_orbit(settings):
    return closed_orbit(settings) and settings.get("spherical_orbit", False) and settings.get("orbit_elevation", 0) > 0


def spherical_angles(views, elevation):
    """Distribute camera directions across a spherical band and visit nearby poses in sequence."""
    golden_angle = math.pi * (3 - math.sqrt(5))
    height = math.sin(elevation)
    interior = views - 3
    samples = [(0, 0), (0, elevation), (0, -elevation)]
    samples.extend(((i + 1) * golden_angle % math.tau,
                    math.asin(height * (2 * (i + .5) / interior - 1))) for i in range(interior))
    directions = [(math.cos(pitch) * math.sin(yaw), math.sin(pitch), math.cos(pitch) * math.cos(yaw))
                  for yaw, pitch in samples]
    current = 0
    remaining = list(range(1, views))
    yield samples[0]
    while remaining:
        previous = current
        current = min(remaining, key=lambda i: math.dist(directions[previous], directions[i]))
        remaining.remove(current)
        yaw, pitch = samples[current]
        # Retain the approach heading at a pole to determine the camera roll.
        if abs(pitch) == math.pi / 2:
            yaw = samples[previous][0]
        yield yaw, pitch


def orbit(settings):
    width, height, views = (settings[key] for key in ("width", "height", "views"))
    distance = settings["distance"]
    focal = settings["focal_ratio"] * width
    closed = closed_orbit(settings)
    intervals = views if closed else views - 1
    elevation = math.radians(settings.get("orbit_elevation", 0)) if closed else 0
    arc = math.radians(settings["arc"])
    sphere = spherical_orbit(settings)
    if sphere:
        direction = math.copysign(1, arc)
        angles = ((direction * yaw, pitch) for yaw, pitch in spherical_angles(views, elevation))
    else:
        yaws = (arc * index / intervals for index in range(views))
        angles = ((yaw, elevation * math.sin(yaw) ** 2) for yaw in yaws)
    cameras = []
    for yaw, pitch in angles:
        cy, sy = math.cos(yaw / 2), math.sin(yaw / 2)
        cp, sp = math.cos(pitch / 2), math.sin(pitch / 2)
        pole = abs(pitch) == math.pi / 2
        reach = 0 if pole else distance * math.cos(pitch)
        pose = {
            "quaternion_wxyz": [cy * cp, -cy * sp, sy * cp, sy * sp],
            "position": [reach * math.sin(yaw), distance * math.sin(pitch), reach * math.cos(yaw) - distance],
            "intrinsics_px": [focal, focal, width / 2, height / 2],
        }
        if sphere and pole:
            pose["label"] = "Overhead (+90°)" if pitch > 0 else "Underside (−90°)"
        cameras.append(pose)
    return {"cameras": cameras, "resolution": [views, height, width], "convention": "OpenGL camera to world"}


def read_orbit(settings):
    if not settings["trajectory"]:
        return orbit(settings)
    path = Path(settings["trajectory"])
    if path.stat().st_size > 128 * 1024:
        raise ValueError("Camera trajectory JSON exceeds 128 KiB")
    data = json.loads(path.read_text(encoding="utf-8"))
    views, height, width = data["resolution"]
    bounds = ((2, 96), (128, 1536), (128, 1536))
    if any(type(n) is not int or not lo <= n <= hi for n, (lo, hi) in zip((views, height, width), bounds, strict=True)):
        raise ValueError("Camera trajectory has unsupported dimensions or view count")
    if len(data["cameras"]) != views or width % 16 or height % 16:
        raise ValueError("Camera trajectory needs the declared views and dimensions that are multiples of 16")
    cameras = []
    for pose in data["cameras"]:
        q, p, k = (pose[key] for key in ("quaternion_wxyz", "position", "intrinsics_px"))
        if (len(q), len(p), len(k)) != (4, 3, 4) or not all(math.isfinite(x) for x in (*q, *p, *k)):
            raise ValueError("Each pose needs a quaternion, position, and four pixel intrinsics")
        norm = math.hypot(*q)
        if not norm or min(k[:2]) <= 0:
            raise ValueError("Camera trajectory needs nonzero rotations and positive focal lengths")
        camera = {"quaternion_wxyz": [x / norm for x in q], "position": p, "intrinsics_px": k}
        if isinstance(pose.get("label"), str):
            camera["label"] = pose["label"]
        cameras.append(camera)
    return {**data, "cameras": cameras, "convention": "OpenGL camera to world"}


def source_trajectory(trajectory, scale, offset=(0, 0, 0)):
    """Rebase and scale the poses, then apply any subject-framing offset."""
    cameras = trajectory["cameras"]
    origin = cameras[0]["position"]
    rotations = Rotation.from_quat([pose["quaternion_wxyz"] for pose in cameras], scalar_first=True)
    basis = rotations[0].inv()
    relative = [[p - a for p, a in zip(pose["position"], origin, strict=True)] for pose in cameras]
    positions = basis.apply(relative) * scale + offset
    orientations = (basis * rotations).as_quat(scalar_first=True)
    return {
        "space": "source",
        "convention": trajectory["convention"],
        "resolution": trajectory["resolution"],
        "cameras": [{
            **pose,
            "position": position.tolist(),
            "quaternion_wxyz": orientation.tolist(),
        } for pose, position, orientation in zip(cameras, positions, orientations, strict=True)],
    }
