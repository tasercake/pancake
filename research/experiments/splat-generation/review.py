"""Render an ordered batch of saved Gaussian PLYs for the Synth asset rubric."""

import argparse
from errno import EEXIST, ENOTEMPTY
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
from math import atan, cos, radians, sin, tan
import os
from pathlib import Path
from queue import Empty, Queue
from secrets import token_urlsafe
import shutil
from tempfile import NamedTemporaryFile, TemporaryDirectory, mkdtemp
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from urllib.request import Request, urlopen

import numpy as np
from PIL import Image, ImageDraw, ImageOps
from scipy.spatial.transform import Rotation

from bokehforge.data._config import data_root
from bokehforge.review import splat_render
from bokehforge.review.splat_library import (
    PLY_SCALARS, file_revision, load_asset, ply_header, read_object, write_render_ply,
)
from bokehforge.review.splat_runtime import ViewerRuntime, _chromium, _driver_env
from bokehforge.review.websocket import accept_websocket


ROOT = Path(__file__).resolve().parents[3]
MACRO_REFERENCES = json.loads(Path(__file__).with_name("macro-grading-photos.json").read_text(encoding="utf-8"))
STATIC = Path(splat_render.__file__).with_name("static")
ORBIT = (
    ("oblique", 0, 38), ("adjacent", 12, 38), ("side", 90, 8),
    ("rear", 180, 12), ("opposite", 270, 10), ("low", 45, -20),
    ("overhead", 0, 90), ("underside", 0, -90),
)
CLOSE = (("close-oblique", 0, 38), ("close-side", 90, 8), ("close-overhead", 0, 90))
DIAGNOSTIC_REFERENCES = {
    "beetle": {
        "title": "Jewel beetle dorsal and ventral anatomy",
        "author": "Ben Sale",
        "license": "CC BY 2.0",
        "license_url": "https://creativecommons.org/licenses/by/2.0/",
        "source": "https://commons.wikimedia.org/wiki/File:Chrysochroa_baudoni_(31426347240).jpg",
        "download": "https://upload.wikimedia.org/wikipedia/commons/0/0b/Chrysochroa_baudoni_%2831426347240%29.jpg",
        "sha256": "7ab1e4e3b705bc02fd0f62273003397383c82c1c3d77fce17cfc30d3231729b0",
        "detail_box": [205, 150, 621, 566],
    },
    "watch": {
        "title": "Waltham pocket-watch movement",
        "author": "Outwatcher",
        "license": "CC BY-SA 4.0",
        "license_url": "https://creativecommons.org/licenses/by-sa/4.0/",
        "source": "https://commons.wikimedia.org/wiki/File:Movement_of_Waltham_Model_1898.jpg",
        "download": "https://upload.wikimedia.org/wikipedia/commons/8/80/Movement_of_Waltham_Model_1898.jpg",
        "sha256": "d8e4bfc7e14c4fad766147cbe425a985f1d14960f35909a892c4b04178a02033",
        "detail_box": [1290, 1740, 1706, 2156],
    },
}


def diagnostic_reference(receipt):
    subject = receipt.get("subject")
    if isinstance(subject, str) and subject.casefold() in DIAGNOSTIC_REFERENCES:
        return DIAGNOSTIC_REFERENCES[subject.casefold()]
    prompt = receipt.get("prompt")
    if isinstance(prompt, str) and "jewel beetle" in prompt.casefold():
        return DIAGNOSTIC_REFERENCES["beetle"]
    if isinstance(prompt, str) and "watch movement" in prompt.casefold():
        return DIAGNOSTIC_REFERENCES["watch"]
    return MACRO_REFERENCES.get(prompt) if isinstance(prompt, str) else None


def read_reference(reference):
    cache = data_root() / ".bokehforge" / "splat-diagnostic-photos"
    expected = reference["sha256"]
    path = cache / f"{expected}.jpg"
    if path.is_file():
        content = path.read_bytes()
        if sha256(content).hexdigest() == expected:
            return content
    request = Request(reference["download"], headers={"User-Agent": "BokehForge/0.1 (diagnostic splat references)"})
    with urlopen(request, timeout=5) as response:
        content = response.read(8 * 1024 * 1024)
    if sha256(content).hexdigest() != expected:
        raise ValueError("Diagnostic photograph does not match its pinned revision.")
    cache.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(dir=cache, delete=False) as temporary:
        pending = Path(temporary.name)
        try:
            temporary.write(content)
            temporary.close()
            pending.replace(path)
        finally:
            pending.unlink(missing_ok=True)
    return content


def add_reference(folder, sheet, reference, context_view):
    with Image.open(BytesIO(read_reference(reference))) as photo:
        thumb = ImageOps.exif_transpose(photo).convert("RGB")
        detail = ImageOps.exif_transpose(photo.crop(reference["detail_box"])).convert("RGB")
    thumb.thumbnail((416, 340), Image.Resampling.LANCZOS)
    with Image.open(folder / "views" / f"{context_view}.png") as image:
        context = image.copy()
    context.thumbnail((416, 306), Image.Resampling.LANCZOS)
    width = sheet.width + 440
    detail_top = 416
    context_top = detail_top + detail.height + 32
    panel = Image.new("RGB", (width, max(sheet.height, context_top + context.height + 20)), "#252525")
    panel.paste(sheet, (0, 0))
    left = sheet.width + 12
    draw = ImageDraw.Draw(panel)
    draw.text((left, 8), "DIAGNOSTIC PHOTOGRAPH", fill="white")
    draw.text((left, 24), reference["title"], fill="white")
    draw.text((left, 40), f'{reference["author"]} · {reference["license"]} · crops', fill="white")
    panel.paste(thumb, (left, 62))
    panel.paste(detail, (left, detail_top))
    draw.text((left, detail_top + detail.height + 2), "Photographic detail at native pixels", fill="white")
    panel.paste(context, (left, context_top))
    draw.text((left, context_top + context.height + 2), f"Asset in context · {context_view}", fill="white")
    detail.save(folder / "reference-detail.png", compress_level=1)
    return panel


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
                Image.frombytes("RGBA", size, pixels).convert("RGB").save(
                    job["views"] / f"{name}.png", compress_level=1 if job["grade_packets"] else 6
                )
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


def write_packet(folder, frames, reference):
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
    reference_issue = None
    if reference is not None:
        try:
            context_view = "close-overhead" if "close-overhead" in frames else names[-1]
            sheet = add_reference(folder, sheet, reference, context_view)
        except (OSError, ValueError) as error:
            reference_issue = str(error)
            reference = None
    sheet.save(folder / "packet.png", compress_level=1)
    return {"native_crops": crops, "diagnostic_reference": reference, "reference_issue": reference_issue}


def renderer_revision(runtime):
    checksum = sha256()
    for path in (Path(__file__), ROOT / "bokehforge" / "uv.lock",
                 STATIC / "splat-render.html", STATIC / "splat-render.js"):
        checksum.update(path.read_bytes())
    chrome = Path(shutil.which(runtime.chrome, path=runtime.env.get("PATH")) or runtime.chrome)
    checksum.update(str(chrome).encode())
    if chrome.is_file():
        checksum.update(file_revision(chrome.stat()).encode())
    checksum.update(runtime.env.get("STACKROOM_CHROMIUM_FLAGS", "").encode())
    checksum.update(runtime.env.get("LD_LIBRARY_PATH", "").encode())
    return checksum.hexdigest()


def verify_sources(asset):
    if file_revision(asset.path.stat()) != asset.data["ply_version"]:
        raise ValueError("The input PLY changed during review.")
    if asset.mesh and file_revision(asset.mesh.stat()) != asset.data["mesh_version"]:
        raise ValueError("The backing mesh changed during review.")


def cache_packet(cache, folder, record):
    cache.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=cache.parent, prefix=".packet-") as temporary:
        staged = Path(temporary) / "evidence"
        shutil.copytree(folder, staged)
        (staged / "record.json").write_text(json.dumps(record, allow_nan=False) + "\n")
        try:
            staged.rename(cache)
        except OSError as error:
            if error.errno not in (EEXIST, ENOTEMPTY):
                raise


def render_asset(source, folder, runtime, all_views, packet_revision):
    grade_packets = packet_revision is not None
    descriptor = descriptor_for(source)
    asset = load_asset(source, descriptor)
    data = asset.data.copy()
    receipt = read_object(source.with_name("generation.json"))
    settings = receipt.get("settings")
    spherical = settings.get("spherical_orbit") if isinstance(settings, dict) else None
    saved = bool(data["views"]) and spherical is not True and (
        data["views"][0]["label"] == "Photographic view" or receipt.get("camera_mode") == "scene"
    )
    declared_use = receipt.get("prompt")
    if isinstance(declared_use, str):
        declared_use = " ".join(declared_use.split())[:600]
    else:
        declared_use = None
    capture_path = descriptor.get("capture") or source.parent / "capture" / "capture.json"
    scale = read_object(Path(capture_path)).get("positions_to_metres")
    calibrated = type(scale) in (float, int) and 0 < scale < 1e20
    reference = diagnostic_reference(receipt) if grade_packets else None
    cache = None
    if grade_packets:
        key = json.dumps([packet_revision, str(source), data, saved, declared_use, calibrated,
                          receipt.get("subject"), reference], sort_keys=True)
        cache = ROOT / "artifacts" / "splat-packet-cache" / sha256(key.encode()).hexdigest()
        record = read_object(cache / "record.json")
        views_ready = all((cache / "views" / f"{name}.png").is_file() for name in record.get("frames", ()))
        if record.get("status") == "rendered" and views_ready and (cache / "packet.png").is_file():
            shutil.copytree(cache, folder, dirs_exist_ok=True, ignore=shutil.ignore_patterns("record.json"))
            verify_sources(asset)
            return {**record, "evidence": "reused"}
    views = folder / "views"
    views.mkdir()
    # Chromium helpers can finish writing the disposable profile after the last frame arrives.
    with TemporaryDirectory(prefix="splat-review-", ignore_cleanup_errors=True) as tmp:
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
        frames = saved_frames(data, all_views or grade_packets) if saved else orbit_frames(path, header, data)
        job = dict(token=token_urlsafe(24), asset=data, files=files, frames=frames,
                   views=views, result=Queue(), grade_packets=grade_packets)
        adapter = capture(job, runtime, str(Path(tmp) / "browser"))
    verify_sources(asset)
    record = {"status": "rendered", "evidence": "fresh", "view_scope": "saved" if saved else "orbit",
              "subject": receipt.get("subject"), "gaussians": data["gaussians"],
              "up": data["up"], "mesh": data["mesh"], "adapter": adapter,
              "declared_use": declared_use, "calibrated_scale": calibrated,
              "source_revision": asset.data["ply_version"], "frames": frames,
              **write_packet(folder, frames, reference)}
    if cache is not None and record["reference_issue"] is None:
        try:
            cache_packet(cache, folder, record)
        except OSError as error:
            record["cache_issue"] = str(error)
    return record


def packet_index(output, records):
    packets = []
    for entry in records:
        if entry["status"] != "rendered":
            packets.append({"code": entry["code"], "error": entry["reason"]})
            continue
        reference = entry["diagnostic_reference"]
        packets.append({
            "code": entry["code"], "packet": str(output / entry["code"] / "packet.png"),
            "view_scope": entry["view_scope"], "views": len(entry["frames"]), "mesh": entry["mesh"],
            "declared_use": entry["declared_use"], "calibrated_scale": entry["calibrated_scale"],
            "diagnostic_reference": reference["title"] if reference else None,
        })
    return {"directory": str(output), "packets": packets}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("splats", nargs="+", type=Path)
    parser.add_argument("--all-saved-views", action="store_true", help="Include every camera in a saved-view review.")
    parser.add_argument("--grade-packets", action="store_true",
                        help="Include matched diagnostic photos and print the ordered packet index as JSON.")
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
        packet_revision = renderer_revision(runtime) if args.grade_packets else None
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
                result = render_asset(path, folder, runtime, args.all_saved_views, packet_revision)
            except (OSError, ValueError) as error:
                result = {"status": "unrendered", "reason": str(error)}
        records.append({"input": str(path), "code": folder.name, **result})
        print(folder.name, result["status"], flush=True)
    (output / "manifest.json").write_text(json.dumps(records, indent=2, allow_nan=False) + "\n")
    print(json.dumps(packet_index(output, records)) if args.grade_packets else output)


if __name__ == "__main__":
    main()
