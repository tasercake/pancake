"""Render one original PLY in a child process using the optional FlashGS tool."""

from fractions import Fraction
import json
from math import isfinite, radians, tan
from pathlib import Path
from struct import Struct
import sys

import numpy as np
import torch

from .splat_library import ply_header
from .splat_streams import SCALARS

PACKET = Struct("<I")
TILE = 16
MAX_VIEW_PIXELS = 3840 * 2160
MAX_TILE_PAIRS = 1 << 26


def load_ply(path, expected_count):
    header = ply_header(path)
    if not header.vertex_first or header.encoding not in {"binary_little_endian", "binary_big_endian"}:
        raise ValueError("The CUDA renderer needs a binary vertex-first Gaussian PLY.")
    order = "<" if header.encoding == "binary_little_endian" else ">"
    dtype = np.dtype([(name, order + SCALARS[kind]) for name, kind in header.fields])
    if header.count != expected_count:
        raise ValueError("The PLY Gaussian count changed. Refresh the library.")
    data = np.memmap(path, dtype=dtype, mode="r", offset=header.offset, shape=(header.count,))

    def columns(names):
        array = np.stack([data[name] for name in names], axis=-1).astype(np.float32, copy=False)
        return torch.from_numpy(array).cuda()

    means = columns(("x", "y", "z"))
    scales = columns(("scale_0", "scale_1", "scale_2")).exp()
    quaternions = columns(("rot_0", "rot_1", "rot_2", "rot_3"))
    opacities = columns(("opacity",))[:, 0].sigmoid()

    rest = sum(name.startswith("f_rest_") for name in dtype.names)
    if rest not in (0, 9, 24, 45):
        raise ValueError("The CUDA renderer supports spherical harmonics through degree three.")
    colors = torch.zeros((header.count, 16, 3), device="cuda", dtype=torch.float32)
    colors[:, 0] = columns(("f_dc_0", "f_dc_1", "f_dc_2"))
    if rest:
        values = columns(tuple(f"f_rest_{index}" for index in range(rest)))
        colors[:, 1:1 + rest // 3] = values.reshape(header.count, 3, -1).transpose(1, 2)
    low, high = means.amin(dim=0).tolist(), means.amax(dim=0).tolist()
    if not all(isfinite(value) for value in low + high):
        raise ValueError("The Gaussian PLY has nonfinite centers.")

    # R*S is fixed in world space. Cache its symmetric covariance once, in
    # Float32, before accepting camera updates.
    w, x, y, z = torch.nn.functional.normalize(quaternions, dim=1).unbind(dim=1)
    axes = torch.stack((
        1 - 2 * (y*y + z*z), 2 * (x*y - w*z), 2 * (x*z + w*y),
        2 * (x*y + w*z), 1 - 2 * (x*x + z*z), 2 * (y*z - w*x),
        2 * (x*z - w*y), 2 * (y*z + w*x), 1 - 2 * (x*x + y*y),
    ), dim=1).reshape(-1, 3, 3) * scales[:, None, :]
    covariance = axes @ axes.transpose(1, 2)
    packed_covariance = covariance.flatten(1)[:, [0, 1, 2, 4, 5, 8]].contiguous()
    if not torch.isfinite(packed_covariance).all() or not torch.isfinite(colors).all() or not torch.isfinite(opacities).all():
        raise ValueError("The Gaussian PLY has nonfinite geometry or appearance.")
    return means, colors, opacities, packed_covariance, [low, high]


class Renderer:
    def __init__(self, ops, path, count):
        self.ops = ops
        self.positions, self.colors, self.opacity, self.covariance, self.bounds = load_ply(path, count)
        self.xy = torch.empty((count, 2), device="cuda")
        self.rgb_depth = torch.empty((count, 4), device="cuda")
        self.conic = torch.empty((count, 4), device="cuda")
        self.counter = torch.zeros(1, dtype=torch.int64, device="cuda")
        self.background = torch.full((3,), 25 / 255)
        self.capacity = 0
        self.viewport = None

    def allocate_pairs(self, count):
        if count <= self.capacity:
            return
        if count > MAX_TILE_PAIRS:
            raise ValueError("This camera view exceeds the CUDA tile workspace.")
        size = 1 << (count - 1).bit_length()
        self.keys = torch.empty(size, dtype=torch.int64, device="cuda")
        self.indices = torch.empty(size, dtype=torch.int32, device="cuda")
        self.sorted_keys = torch.empty_like(self.keys)
        self.sorted_indices = torch.empty_like(self.indices)
        self.scratch = torch.empty(self.ops.get_sort_buffer_size(size), dtype=torch.uint8, device="cuda")
        # FlashGS declares the sorting buffer as signed int8.
        self.scratch = self.scratch.view(torch.int8)
        self.capacity = size

    def render(self, pose):
        width, height = pose["size"]
        if self.viewport != (width, height):
            self.viewport = width, height
            tiles = ((width + TILE - 1) // TILE) * ((height + TILE - 1) // TILE)
            self.ranges = torch.empty((tiles, 2), dtype=torch.int32, device="cuda")
            self.output = torch.empty((height, width, 3), dtype=torch.int8, device="cuda")
            self.pixels = torch.empty((height, width, 3), dtype=torch.int8, device="cpu", pin_memory=True)
        position = torch.tensor(pose["position"], dtype=torch.float32)
        # Three.js supplies its column-major, right-handed world-to-view rotation.
        # The FlashGS binding takes the columns of OpenCV's world-to-view basis.
        rotation = torch.tensor(pose["rotation"], dtype=torch.float32).reshape(3, 3).clone()
        rotation[:, 1:].neg_()
        near, far = pose["clip"]
        focal = height / (2 * tan(radians(pose["fov"]) / 2))
        self.allocate_pairs(2 * len(self.positions))

        while True:
            self.counter.zero_()
            self.ops.preprocess(self.positions, self.colors, self.opacity, self.covariance,
                                width, height, TILE, TILE, position, rotation, focal, focal, far, near,
                                self.xy, self.rgb_depth, self.conic, self.keys, self.indices, self.counter)
            pairs = self.counter.item()
            if pairs <= self.capacity:
                break
            self.allocate_pairs(pairs)

        if pairs:
            self.ops.sort_gaussian(pairs, width, height, TILE, TILE, self.scratch,
                                   self.keys, self.indices, self.sorted_keys, self.sorted_indices)
        self.ops.render_16x16(pairs, width, height, self.xy, self.rgb_depth, self.conic,
                               self.sorted_keys, self.sorted_indices, self.ranges, self.background, self.output)
        self.pixels.copy_(self.output, non_blocking=True)
        torch.cuda.current_stream().synchronize()
        return self.pixels.view(torch.uint8).numpy()


def read_pose(line):
    pose = json.loads(line)
    width, height = pose["size"]
    if (type(width) is not int or type(height) is not int or not 1 <= min(width, height)
            or max(width, height) > 4096 or width * height > MAX_VIEW_PIXELS):
        raise ValueError("Invalid CUDA viewport size.")
    for key, length in (("position", 3), ("rotation", 9), ("clip", 2)):
        values = pose[key]
        if len(values) != length or any(not isfinite(value) for value in values):
            raise ValueError("Invalid CUDA camera pose.")
    if not (0 < pose["clip"][0] < pose["clip"][1] and 0 < pose["fov"] < 179):
        raise ValueError("Invalid CUDA camera optics.")
    return pose


def create_encoder(av, width, height):
    codec = av.CodecContext.create("libx264rgb", "w")
    codec.width, codec.height = width, height
    codec.pix_fmt = "rgb24"
    codec.time_base = Fraction(1, 60)
    codec.framerate = Fraction(60, 1)
    codec.thread_count = 6
    codec.options = {
        "preset": "ultrafast", "tune": "zerolatency", "qp": "0",
        "x264-params": "keyint=60:scenecut=0:repeat-headers=1",
    }
    codec.open()
    return codec


@torch.inference_mode()
def main(runtime, path, count):
    sys.path.insert(0, str(runtime))
    import av
    import flash_gaussian_splatting

    if flash_gaussian_splatting.stackroom_api != 2:
        raise RuntimeError("Use the Stackroom FlashGS build from install-flashgs.sh.")
    renderer = Renderer(flash_gaussian_splatting.ops, path, count)
    print(json.dumps({"gaussians": count, "bounds": renderer.bounds}), flush=True)

    output = sys.stdout.buffer
    size = None
    for index, line in enumerate(sys.stdin.buffer):
        pose = read_pose(line)
        if pose["size"] != size:
            size = pose["size"]
            encoder = create_encoder(av, *size)
        pixels = renderer.render(pose)
        frame = av.VideoFrame.from_numpy_buffer(pixels, format="rgb24")
        frame.pts = index
        (packet,) = encoder.encode(frame)
        output.write(PACKET.pack(packet.size + 1))
        output.write(bytes([int(packet.is_keyframe)]))
        output.write(packet)
        output.flush()


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]), int(sys.argv[3]))
