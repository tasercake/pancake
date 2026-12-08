"""Map a physical macro camera and measure the subject inside its crop."""

import numpy as np
from mathutils import Vector


def configure_camera(camera, focal_mm, sensor_mm, magnification, f_number):
    """Set the image-side conjugate length and working f-number."""
    camera.sensor_fit = "HORIZONTAL"
    camera.sensor_width = sensor_mm
    camera.lens = focal_mm * (1 + magnification)
    camera.dof.aperture_fstop = f_number * (1 + magnification)
    return focal_mm * (1 + 1 / magnification) / 1000


def _vertices(mesh, cache):
    if mesh not in cache:
        points = np.empty(len(mesh.vertices) * 3, dtype=np.float32)
        mesh.vertices.foreach_get("co", points)
        cache[mesh] = points.reshape(-1, 3)
    return cache[mesh]


def feature_target(surfaces, target, backward):
    """Place the optical axis on a declared feature's nearby surface."""
    # Favor points near the intended crop center. Depth contributes less
    # than lateral distance, so a centered detail can sit in front of the
    # approximate anatomical landmark.
    cache = {}
    closest, best = target, float("inf")
    axis = np.asarray(backward, dtype=np.float32)
    for obj, transform in surfaces:
        matrix = np.asarray(transform, dtype=np.float32)
        points = _vertices(obj.data, cache) @ matrix[:3, :3].T
        points += np.asarray(transform.translation - target, dtype=np.float32)
        axial = points @ axis
        distances = np.einsum("ij,ij->i", points, points) - .84 * axial**2
        index = int(np.argmin(distances))
        if distances[index] < best:
            best = distances[index]
            closest = target + Vector(points[index])
    return closest


def _outside(corners, planes):
    return any(np.max(corners @ plane[:3] + plane[3]) < 0 for plane in planes)


def framed_depths(scene, camera, surfaces, *, minimum_z=None):
    """Conservatively bracket triangles intersecting the sensor frustum."""
    corners = camera.data.view_frame(scene=scene)
    xs, ys = ([corner[index] / -corner.z for corner in corners] for index in (0, 1))
    left, right, bottom, top = min(xs), max(xs), min(ys), max(ys)
    # Include neighboring geometry that can enter during axial rail travel
    # or contribute a defocused silhouette along the edge of the image.
    dx, dy = .09 * (right - left), .09 * (top - bottom)
    planes = [(1,0,left-dx,0), (-1,0,-right-dx,0),
              (0,1,bottom-dy,0), (0,-1,-top-dy,0),
              (0,0,-1,-camera.data.clip_start)]
    if minimum_z is not None:
        planes.append((*camera.matrix_world[2][:3], camera.location.z - minimum_z))
    planes = np.asarray(planes, dtype=np.float32)
    inverse = camera.matrix_world.inverted()
    vertex_cache, triangle_cache = {}, {}
    near, far = float("inf"), -float("inf")
    for obj, transform in surfaces:
        matrix = np.asarray(inverse @ transform, dtype=np.float32)
        box = np.asarray(obj.bound_box, dtype=np.float32) @ matrix[:3, :3].T + matrix[:3, 3]
        if _outside(box, planes):
            continue
        mesh = obj.data
        points = _vertices(mesh, vertex_cache) @ matrix[:3, :3].T + matrix[:3, 3]
        inside = [points @ plane[:3] + plane[3] >= 0 for plane in planes]
        if all(mask.all() for mask in inside):
            depths = -points[:, 2]
        else:
            if mesh not in triangle_cache:
                mesh.calc_loop_triangles()
                indices = np.empty(len(mesh.loop_triangles) * 3, dtype=np.int32)
                mesh.loop_triangles.foreach_get("vertices", indices)
                triangle_cache[mesh] = indices.reshape(-1, 3)
            triangles = triangle_cache[mesh]
            # Include a large triangle crossing the crop even if none of its
            # vertices lies inside. Unit-scale surface triangles make this
            # bound tight without evaluating per-pixel visibility.
            for mask in inside:
                if not mask.all():
                    triangles = triangles[np.any(mask[triangles], axis=1)]
            depths = -points[triangles, 2]
            if not depths.size:
                continue
        # Include the analytic shell of objects such as petals and caps.
        thickness = sum(abs(modifier.thickness) for modifier in obj.modifiers
                        if modifier.type == "SOLIDIFY")
        padding = thickness * max(transform.to_scale())
        near = min(near, float(depths.min()) - padding)
        far = max(far, float(depths.max()) + padding)
    return max(camera.data.clip_start, near), far
