"""Import and bracket macro reconstructions represented by 3D Gaussian splats."""

import bpy
import numpy as np
from mathutils import Matrix, Vector


def _positions(cloud):
    points = np.empty((len(cloud.points), 3), dtype=np.float32)
    cloud.attributes["position"].data.foreach_get("vector", points.ravel())
    return points


def mount_splats(record, rng):
    if bpy.app.version < (5, 3, 0):
        raise RuntimeError("Captured macro assets require Blender 5.3 or newer")
    bpy.ops.wm.ply_import(filepath=record["asset"], forward_axis="Y", up_axis="Z")
    obj = bpy.context.object
    if obj.type != "POINTCLOUD" or obj.data.type != "GAUSSIAN_SPLAT" or not obj.data.points:
        raise ValueError(f"Expected a 3D Gaussian point cloud for {record['id']}")
    basis = np.asarray(record["capture_basis"], dtype=np.float32)
    points = _positions(obj.data) @ basis.T
    lower, upper = np.quantile(points, (.001, .999), axis=0)
    extent = float((upper-lower).max())
    if not np.isfinite(extent) or extent <= 0:
        raise ValueError(f"Invalid bounds for {record['id']}")
    origin = (lower + upper) / 2
    origin[2] = lower[2]
    scale = rng.uniform(*record["extent_m"]) / extent
    transform = Matrix(basis.tolist()).to_4x4()
    transform.translation = -Vector(origin)
    obj.matrix_world = Matrix.Scale(scale, 4) @ transform
    obj.name = record["title"]
    return obj, Vector((lower-origin)*scale), Vector((upper-origin)*scale)


def splat_depth_range(scene, camera, obj):
    """Bound the centers entering a padded camera frustum during the sweep."""
    transform = np.asarray(camera.matrix_world.inverted() @ obj.matrix_world, dtype=np.float32)
    points = _positions(obj.data) @ transform[:3, :3].T + transform[:3, 3]
    depth = -points[:, 2]
    corners = camera.data.view_frame(scene=scene)
    ratios = np.array([(corner.x/-corner.z, corner.y/-corner.z) for corner in corners])
    lo, hi = ratios.min(axis=0), ratios.max(axis=0)
    padding = .09 * (hi-lo)
    valid = depth >= camera.data.clip_start
    in_frame = ((points[:, :2] >= depth[:, None]*(lo-padding))
                & (points[:, :2] <= depth[:, None]*(hi+padding)))
    visible = depth[valid & in_frame.all(axis=1)]
    if not len(visible):
        raise RuntimeError("Captured subject fell outside the macro framing")
    near, far = np.quantile(visible, (.001, .999))
    return float(near), float(far)
