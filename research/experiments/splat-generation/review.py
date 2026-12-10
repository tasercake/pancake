"""Render an ordered batch of saved Gaussian PLYs for the Synth asset rubric."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from math import atan, cos, radians, sin, tan
import os
from pathlib import Path
from queue import Empty, Queue
from secrets import token_urlsafe
import shutil
from tempfile import TemporaryDirectory, mkdtemp
from threading import Thread
from urllib.parse import parse_qs, urlsplit

import numpy as np
from PIL import Image, ImageDraw
from scipy.spatial.transform import Rotation

from bokehforge.review import splat_render
from bokehforge.review.splat_library import (
    PLY_SCALARS, file_revision, load_asset, ply_header, read_object, write_render_ply,
)
from bokehforge.review.splat_runtime import ViewerRuntime, _chromium, _driver_env
from bokehforge.review.websocket import accept_websocket


ROOT = Path(__file__).resolve().parents[3]
STATIC = Path(splat_render.__file__).with_name("static")
ORBIT = (
    ("oblique", 0, 38), ("adjacent", 12, 38), ("side", 90, 8),
    ("rear", 180, 12), ("opposite", 270, 10), ("low", 45, -20),
    ("overhead", 0, 90), ("underside", 0, -90),
)
CLOSE = (("close-oblique", 0, 38), ("close-side", 90, 8), ("close-overhead", 0, 90))


def descriptor_for(path):
    for parent in path.parents:
        entries = read_object(parent / "library.json").get("assets")
        if not isinstance(entries, list):
            continue
        for entry in entries:
            if isinstance(entry, dict) and isinstance(entry.get("ply"), str):
                if (parent / entry["ply"]).resolve() == path:
                    return entry
    return {}


def fit_orbit(path, header):
    if any(kind not in PLY_SCALARS for _, kind in header.fields):
        raise ValueError("The renderer needs scalar Gaussian properties.")
    dtype = np.dtype([(name, "<" + PLY_SCALARS[kind]) for name, kind in header.fields])
    rows = np.memmap(path, dtype=dtype, offset=header.offset, shape=(header.count,), mode="r")
    # This sampling affects camera fitting only. The renderer receives every Gaussian.
    rows = rows[::max(1, header.count // 250_000)]
    xyz = np.column_stack([rows[key] for key in "xyz"])
    finite = np.isfinite(xyz).all(axis=1)
    points = xyz[finite & (rows["opacity"] >= -3.89)]
    if not len(points):
        points = xyz[finite]
    if not len(points):
        raise ValueError("The PLY has no finite Gaussian positions.")
    low, high = np.quantile(points, [0.005, 0.995], axis=0)
    center = (low + high) / 2
    radius = max(float(np.quantile(np.linalg.norm(points - center, axis=1), 0.995)), .00001)
    return center, np.median(points, axis=0), radius


def frame(position, quaternion, fov, width, height, clip, mesh):
    return dict(position=list(position), quaternion=list(quaternion), fov=fov,
                size=[width, height], width=width, height=height, clip=clip, mesh=mesh)


def orbit_frames(path, header, asset):
    center, median, radius = fit_orbit(path, header)
    pivot = asset["orbit_center"]
    close_center = np.asarray(pivot) if pivot is not None else median
    z_up = asset["up"] == "z"
    up = np.array([0, 0, 1] if z_up else [0, 1, 0])
    front = np.array([0, 1, 0] if z_up else [0, 0, 1])
    side = np.cross(up, front)
    distance = radius / sin(atan(.83 * tan(radians(15))))
    frames = {}
    for name, yaw, pitch in ORBIT + CLOSE:
        yaw, pitch = radians(yaw), radians(pitch)
        back = cos(pitch) * (cos(yaw) * front + sin(yaw) * side) + sin(pitch) * up
        right = cos(yaw) * side - sin(yaw) * front
        rotation = Rotation.from_matrix(np.column_stack([right, np.cross(back, right), back])).as_quat()
        close = name.startswith("close-")
        target = close_center if close else center
        frames[name] = frame(target + distance * back, rotation, 16 if close else 30,
                             1280, 1024, [.005 * distance, 15 * distance], asset["mesh"])
    return frames


def saved_frames(asset, all_views):
    views = asset["views"]
    indices = list(range(len(views)))
    if not all_views and len(views) > 6:
        indices = [0, *np.linspace(1, len(views) - 1, 5, dtype=int)]
    frames = {}
    for i in indices:
        view = views[i]
        w, x, y, z = view["quaternion"]
        width = min(1280, max(1, round(1280 * view["aspect"])))
        height = min(1280, max(1, round(width / view["aspect"])))
        label = "photographic" if view["label"] == "Photographic view" else f"saved-{i:03d}"
        frames[label] = frame(view["position"], [x, y, z, w], view["fov"], width, height,
                              [.001, 1000], asset["mesh"])
    return frames


def next_message(messages, expected):
    for message in messages:
        if isinstance(message, bytes):
            if expected == "pixels":
                return message
            raise ValueError("Renderer sent pixels before it was ready.")
        if message["op"] == "error":
            raise ValueError(message["message"])
        if message["op"] == expected:
            return message
    raise ValueError("The renderer disconnected.")


class RenderHandler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def json(self, status, data):
        self.send_error(status, data["error"])

    def send_file(self, path, mime, revision=None):
        with path.open("rb") as file:
            stat = os.fstat(file.fileno())
            if revision is not None and file_revision(stat) != revision:
                self.send_error(409, "The splat changed during review.")
                return
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(stat.st_size))
            self.end_headers()
            shutil.copyfileobj(file, self.wfile, length=1024 * 1024)

    def do_GET(self):
        url = urlsplit(self.path)
        static = {"/splat-render.html": "text/html", "/splat-render.js": "text/javascript"}
        if url.path in static:
            self.send_file(STATIC / url.path[1:], static[url.path])
            return
        job = self.server.job
        query = {key: values[0] for key, values in parse_qs(url.query).items()}
        if query.get("session") != job["token"]:
            self.send_error(404)
        elif url.path == "/api/splats/worker":
            origin = f"http://127.0.0.1:{self.server.server_port}"
            if self.headers.get("Origin") == origin:
                self.render(job)
            else:
                self.send_error(403)
        elif url.path == "/api/splats/file":
            part = query.get("part")
            revision = job["asset"].get(f"{part}_version")
            if query.get("id") == job["asset"]["id"] and part in job["files"] and query.get("v") == revision:
                self.send_file(job["files"][part], "application/octet-stream", revision)
            else:
                self.send_error(404)
        else:
            self.send_error(404)

    def render(self, job):
        ws = accept_websocket(self)
        if ws is None:
            return
        wire = splat_render.ViewSocket(self, ws)
        self.connection.settimeout(45)
        try:
            messages = wire.messages(binary=True)
            wire.send("open", asset=job["asset"])
            ready = next_message(messages, "ready")
            for name, view in job["frames"].items():
                # Let the new camera settle before saving its lossless still.
                for _ in range(2):
                    wire.send("draw", frame=view)
                    pixels = next_message(messages, "pixels")
                size = tuple(view["size"])
                if len(pixels) != size[0] * size[1] * 4:
                    raise ValueError("The renderer returned an incomplete frame.")
                Image.frombytes("RGBA", size, pixels).convert("RGB").save(job["views"] / f"{name}.png")
            job["result"].put(ready["adapter"])
        except Exception as error:
            job["result"].put(error)
        finally:
            wire.close()


def report_browser_exit(browser, result):
    status = browser.wait()
    result.put(ValueError(f"Stackroom's browser renderer exited with status {status}."))


def capture(job, runtime, profile):
    with ThreadingHTTPServer(("127.0.0.1", 0), RenderHandler) as server:
        server.job = job
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        browser = None
        exit_watcher = None
        try:
            url = f"http://127.0.0.1:{server.server_port}/splat-render.html#{job['token']}"
            browser = splat_render.start_browser(runtime, profile, url)
            exit_watcher = Thread(target=report_browser_exit, args=(browser, job["result"]), daemon=True)
            exit_watcher.start()
            try:
                result = job["result"].get(timeout=45 + 8 * len(job["frames"]))
            except Empty as error:
                raise ValueError("Stackroom's browser renderer did not finish.") from error
            if isinstance(result, Exception):
                raise ValueError(f"Stackroom's renderer failed: {result}") from result
            return result
        finally:
            splat_render.stop_process(browser, group=True)
            if exit_watcher is not None:
                exit_watcher.join()
            server.shutdown()
            thread.join()


def write_packet(folder, frames):
    names = list(frames)
    tile_width, tile_height = 256, 198
    strip_height = tile_height * ((len(names) + 3) // 4)
    edge = 448
    sheet = Image.new("RGB", (tile_width * 4, strip_height + edge + 26), "#252525")
    draw = ImageDraw.Draw(sheet)
    for i, name in enumerate(names):
        with Image.open(folder / "views" / f"{name}.png") as image:
            image.thumbnail((tile_width - 8, tile_height - 20), Image.Resampling.LANCZOS)
            x, y = tile_width * (i % 4), tile_height * (i // 4)
            sheet.paste(image, (x + (tile_width - image.width) // 2, y))
            draw.text((x + 5, y + tile_height - 18), name, fill="white")
    crops = {}
    focus = ("close-oblique", "close-side") if "close-oblique" in frames else (names[0], names[-1])
    for i, name in enumerate(focus):
        with Image.open(folder / "views" / f"{name}.png") as image:
            span = min(edge, image.width, image.height)
            x, y = (image.width - span) // 2, (image.height - span) // 2
            box = (x, y, x + span, y + span)
            crop = image.crop(box)
            crop.save(folder / f"detail-{i + 1}.png")
            sheet.paste(crop, (i * (tile_width * 2) + 16, strip_height))
            draw.text((i * (tile_width * 2) + 16, strip_height + edge + 4),
                      f"{name} at native pixels", fill="white")
            crops[f"detail-{i + 1}.png"] = {"view": name, "box": box}
    sheet.save(folder / "packet.png")
    return crops


def render_asset(source, folder, runtime, all_views):
    asset = load_asset(source, descriptor_for(source))
    data = asset.data.copy()
    receipt = read_object(source.with_name("generation.json"))
    settings = receipt.get("settings")
    spherical = settings.get("spherical_orbit") if isinstance(settings, dict) else None
    saved = bool(data["views"]) and spherical is not True and (
        data["views"][0]["label"] == "Photographic view" or receipt.get("camera_mode") == "scene"
    )
    views = folder / "views"
    views.mkdir()
    with TemporaryDirectory(prefix="splat-review-") as tmp:
        path = source
        header = ply_header(path)
        if not header.vertex_first:
            raise ValueError("The renderer needs the Gaussian vertices first in the PLY.")
        if header.encoding != "binary_little_endian":
            path = Path(tmp) / "normalized.ply"
            with source.open("rb") as original, path.open("wb") as converted:
                write_render_ply(original, converted, header)
            header = ply_header(path)
        files = {"ply": path}
        data["ply_version"] = file_revision(path.stat())
        if asset.mesh:
            files["mesh"] = asset.mesh
        frames = saved_frames(data, all_views) if saved else orbit_frames(path, header, data)
        job = dict(token=token_urlsafe(24), asset=data, files=files, frames=frames, views=views, result=Queue())
        adapter = capture(job, runtime, str(Path(tmp) / "browser"))
    if file_revision(source.stat()) != asset.data["ply_version"]:
        raise ValueError("The input PLY changed during review.")
    if asset.mesh and file_revision(asset.mesh.stat()) != asset.data["mesh_version"]:
        raise ValueError("The backing mesh changed during review.")
    return {"status": "rendered", "view_scope": "saved" if saved else "orbit",
            "subject": receipt.get("subject"), "gaussians": data["gaussians"],
            "up": data["up"], "mesh": data["mesh"], "adapter": adapter,
            "source_revision": asset.data["ply_version"], "frames": frames,
            "native_crops": write_packet(folder, frames)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("splats", nargs="+", type=Path)
    parser.add_argument("--all-saved-views", action="store_true", help="Include every camera in a saved-view review.")
    args = parser.parse_args()
    artifacts = ROOT / "artifacts"
    artifacts.mkdir(exist_ok=True)
    output = Path(mkdtemp(prefix="splat-review.", dir=artifacts))
    env = os.environ.copy()
    cache = Path(env.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "bokehforge/stackroom"
    _driver_env(cache, env)
    records = []
    try:
        runtime = ViewerRuntime(_chromium(print), "", env)
        setup_error = None
    except (OSError, ValueError) as error:
        setup_error = str(error)
    for i, path in enumerate(args.splats, 1):
        path = path.expanduser().resolve()
        folder = output / f"{i:03d}"
        folder.mkdir()
        if setup_error is not None:
            result = {"status": "unrendered", "reason": setup_error}
        else:
            try:
                result = render_asset(path, folder, runtime, args.all_saved_views)
            except (OSError, ValueError) as error:
                result = {"status": "unrendered", "reason": str(error)}
        records.append({"input": str(path), "code": folder.name, **result})
        print(folder.name, result["status"], flush=True)
    (output / "manifest.json").write_text(json.dumps(records, indent=2, allow_nan=False) + "\n")
    print(output)


if __name__ == "__main__":
    main()
