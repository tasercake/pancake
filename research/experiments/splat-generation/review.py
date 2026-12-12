#!/usr/bin/env -S uv run --project bokehforge --frozen python
"""Build a full Synth grading packet for each Gaussian PLY and print the ordered JSON index."""

import argparse
from contextlib import contextmanager
from errno import EEXIST, ENOTEMPTY
from fcntl import LOCK_EX, flock
from fractions import Fraction
from hashlib import file_digest, sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from math import atan, cos, radians, sin, tan
import os
from pathlib import Path
from queue import Empty, Queue
from secrets import SystemRandom, token_urlsafe
from select import select
import shutil
from tempfile import TemporaryDirectory, mkdtemp
from threading import Thread
from time import time
from urllib.parse import parse_qs, urlsplit

import cv2
import numpy as np
from PIL import Image, ImageDraw, ImageFont
from scipy.spatial.transform import Rotation

from build_blind_pool import (
    LINEUP_SIDE, POOL_SIZE, POOL_VERSION, blind_root, ensure_pool, normalize_lineup_image,
)
from bokehforge.review import splat_render
from bokehforge.review.splat_library import (
    PLY_SCALARS, file_revision, load_asset, ply_header, read_object, write_render_ply,
)
from bokehforge.review.splat_runtime import ViewerRuntime, _chromium, _driver_env
from bokehforge.review.websocket import accept_websocket


ROOT = Path(__file__).resolve().parents[3]
STATIC = Path(splat_render.__file__).with_name("static")
RENDER_SIZE = (1280, 1024)
VIEW_COUNT = 32
VIDEO_FPS = 24
FRAMES_PER_VIEW = 6
VIDEO_FRAMES = (VIEW_COUNT - 1) * FRAMES_PER_VIEW + 1
TURNS = 2
CLOSEUPS = ("004", "016")
CLOSEUP_FOV = 16

LINEUP_IDS = "ABCDEFGHIJ"
LINEUP_VIEW = "010"
TRIAL_SECONDS = 600
WEIGHTS = {"form_scale": 15, "detail": 30, "response": 25, "consistency": 15}
ANCHORS = (0, 10, 20, 35, 50, 65, 78, 88, 95, 100)


@contextmanager
def exclusive(path):
    """Block in the kernel until the other packet builder or grader releases the lock."""
    with path.open("a") as handle:
        flock(handle, LOCK_EX)
        yield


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
    return center, radius


def orbit_frames(center, radius, asset):
    """Aim at the center and derive the right vector from yaw, even at the poles."""
    z_up = asset["up"] == "z"
    up = np.array([0, 0, 1] if z_up else [0, 1, 0])
    front = np.array([0, 1, 0] if z_up else [0, 0, 1])
    side = np.cross(up, front)
    distance = radius / sin(atan(.83 * tan(radians(15))))
    frames = []
    for index in range(VIDEO_FRAMES):
        t = index / (VIDEO_FRAMES - 1)
        yaw = radians(360 * TURNS * t)
        pitch = radians(90 - 180 * t)
        back = cos(pitch) * (cos(yaw) * front + sin(yaw) * side) + sin(pitch) * up
        right = cos(yaw) * side - sin(yaw) * front
        rotation = Rotation.from_matrix(np.column_stack([right, np.cross(back, right), back])).as_quat()
        frames.append(dict(position=list(center + distance * back), quaternion=list(rotation), fov=30,
                           size=list(RENDER_SIZE), width=RENDER_SIZE[0], height=RENDER_SIZE[1],
                           clip=[.005 * distance, 15 * distance], mesh=asset["mesh"]))
    return frames


def numbered_views(orbit):
    return {f"{i:03d}": view for i, view in enumerate(orbit[::FRAMES_PER_VIEW], 1)}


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

            def draw(view):
                # Let the Gaussian depth sort settle after changing cameras.
                for _ in range(2):
                    wire.send("draw", frame=view)
                    pixels = next_message(messages, "pixels")
                if len(pixels) != RENDER_SIZE[0] * RENDER_SIZE[1] * 4:
                    raise ValueError("The renderer returned an incomplete frame.")
                return Image.frombytes("RGBA", RENDER_SIZE, pixels).convert("RGB")

            write_packet(job["folder"], job["orbit"], draw)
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
                result = job["result"].get(timeout=45 + 8 * (len(job["orbit"]) + len(CLOSEUPS)))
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


def write_packet(folder, orbit, draw):
    """Encode the orbit as it renders. Save only the 32 matching views and the sheet."""
    views = folder / "views"
    views.mkdir()
    path = folder / "overview.mp4"
    video = cv2.VideoWriter(str(path), cv2.VideoWriter_fourcc(*"mp4v"), VIDEO_FPS, RENDER_SIZE)
    try:
        if not video.isOpened():
            raise ValueError("Could not open the MP4 encoder.")
        for i, view in enumerate(orbit):
            image = draw(view)
            video.write(cv2.cvtColor(np.asarray(image), cv2.COLOR_RGB2BGR))
            if i % FRAMES_PER_VIEW == 0:
                image.save(views / f"{i // FRAMES_PER_VIEW + 1:03d}.png", compress_level=1)
    finally:
        video.release()
    check = cv2.VideoCapture(str(path))
    try:
        if check.get(cv2.CAP_PROP_FRAME_COUNT) != len(orbit):
            raise ValueError("The encoder returned an incomplete overview video.")
    finally:
        check.release()

    write_sheet(folder, numbered_views(orbit), draw)


def write_sheet(folder, frames, draw):
    """Show two narrower fields of view above the time-ordered thumbnail grid."""
    width, height = RENDER_SIZE
    columns = 8
    rows = VIEW_COUNT // columns
    gap, caption = 12, 36
    thumb_width = (2 * width - (columns - 2) * gap) // columns
    thumb_height = round(thumb_width * height / width)
    grid_top = height + caption + 2 * gap
    sheet = Image.new("RGB", (2 * width + 3 * gap, grid_top + rows * (thumb_height + caption + gap)), "#202124")
    labels = ImageDraw.Draw(sheet)
    font = ImageFont.load_default(size=22)
    for i, name in enumerate(CLOSEUPS):
        close = draw({**frames[name], "fov": CLOSEUP_FOV})
        x = gap + i * (width + gap)
        sheet.paste(close, (x, gap))
        labels.text((x, gap + height + 6), f"Close-up   /   {name}", font=font, fill="white")
    for i, name in enumerate(frames):
        x = gap + (i % columns) * (thumb_width + gap)
        y = grid_top + (i // columns) * (thumb_height + caption + gap)
        with Image.open(folder / "views" / f"{name}.png") as image:
            sheet.paste(image.resize((thumb_width, thumb_height), Image.Resampling.LANCZOS), (x, y))
        labels.text((x, y + thumb_height + 6), name, font=font, fill="white", anchor="lt")
        seconds = i * FRAMES_PER_VIEW / VIDEO_FPS
        labels.text((x + thumb_width, y + thumb_height + 6), f"{seconds:.2f} s",
                    font=font, fill="#c0c4ca", anchor="rt")
    sheet.save(folder / "packet.png", compress_level=1)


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


def render_asset(source, folder, runtime, packet_revision, cache_root):
    descriptor = descriptor_for(source)
    asset = load_asset(source, descriptor)
    data = asset.data.copy()
    receipt = read_object(source.with_name("generation.json"))
    declared_use = receipt.get("prompt")
    if isinstance(declared_use, str):
        declared_use = " ".join(declared_use.split())[:600]
    else:
        declared_use = None
    capture_path = descriptor.get("capture") or source.parent / "capture" / "capture.json"
    scale = read_object(Path(capture_path)).get("positions_to_metres")
    calibrated = type(scale) in (float, int) and 0 < scale < 1e20
    key = json.dumps([packet_revision, str(source), data, declared_use, calibrated,
                      receipt.get("subject")], sort_keys=True)
    cache = cache_root / sha256(key.encode()).hexdigest()
    # The second builder checks the cache only after the first has published it.
    with exclusive(cache.with_suffix(".lock")):
        return render_or_reuse(asset, data, source, folder, runtime, cache, receipt, declared_use, calibrated)


def render_or_reuse(asset, data, source, folder, runtime, cache, receipt, declared_use, calibrated):
    record = read_object(cache / "record.json")
    if (record.get("status") == "rendered" and (cache / "packet.png").is_file()
            and (cache / "overview.mp4").is_file() and len(record.get("frames", ())) == VIEW_COUNT
            and all((cache / "views" / f"{name}.png").is_file() for name in record["frames"])):
        shutil.copytree(cache, folder, dirs_exist_ok=True, ignore=shutil.ignore_patterns("record.json"))
        verify_sources(asset)
        return {**record, "evidence": "reused"}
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
        orbit = orbit_frames(*fit_orbit(path, header), data)
        job = dict(token=token_urlsafe(24), asset=data, files=files, orbit=orbit, folder=folder, result=Queue())
        adapter = capture(job, runtime, str(Path(tmp) / "browser"))
    # Renaming or copying the same PLY must not buy another selector trial.
    with source.open("rb") as stream:
        digest = file_digest(stream, "sha256")
    if asset.mesh:
        with asset.mesh.open("rb") as stream:
            digest.update(file_digest(stream, "sha256").digest())
    verify_sources(asset)
    record = {"status": "rendered", "evidence": "fresh", "view_scope": "spiral",
              "subject": receipt.get("subject"), "gaussians": data["gaussians"],
              "up": data["up"], "mesh": data["mesh"], "adapter": adapter,
              "declared_use": declared_use, "calibrated_scale": calibrated,
              "source_revision": asset.data["ply_version"], "frames": numbered_views(orbit),
              "video_fps": VIDEO_FPS, "video_frames": len(orbit), "frames_per_view": FRAMES_PER_VIEW,
              "turns": TURNS, "closeup_views": CLOSEUPS, "closeup_fov": CLOSEUP_FOV,
              "candidate": digest.hexdigest()}
    try:
        cache_packet(cache, folder, record)
    except OSError as error:
        record["cache_issue"] = str(error)
    return record


def trial_dir(candidate):
    if len(candidate) != 64 or any(c not in "0123456789abcdef" for c in candidate):
        raise ValueError("Invalid candidate digest")
    return blind_root() / "trials" / POOL_VERSION / candidate


def read_assignment(key):
    assignment = json.loads(key.read_text())
    if not isinstance(assignment, dict) or sorted(assignment) != list(LINEUP_IDS):
        raise ValueError("Invalid blind key")
    photos = [i for i in assignment.values() if i is not None]
    if (len(photos) != len(LINEUP_IDS) - 1 or any(type(i) is not int or not 0 <= i < POOL_SIZE for i in photos)
            or len(set(photos)) != len(photos)):
        raise ValueError("Expected one candidate and nine distinct photos")
    return assignment


def prepare_lineup(candidate, packet, cache_root):
    """Draw once per asset, independently of the prompt, filename and other metadata."""
    pool = ensure_pool()
    private = trial_dir(candidate)
    private.mkdir(mode=0o700, parents=True, exist_ok=True)
    key = private / "key.json"
    with exclusive(private / "trial.lock"):
        if not key.exists():
            if (private / "attempt.json").exists() or (private / "ranking.json").exists():
                raise ValueError("Missing key for an existing blind trial. Do not redraw.")
            rng = SystemRandom()
            choices = rng.sample(range(POOL_SIZE), len(LINEUP_IDS) - 1) + [None]
            rng.shuffle(choices)
            pending = private / "pending.json"
            pending.write_text(json.dumps(dict(zip(LINEUP_IDS, choices, strict=True))) + "\n")
            pending.replace(key)
        assignment = read_assignment(key)
        # The cached candidate is never part of the unblinded technical packet.
        cache = cache_root / "blind" / POOL_VERSION
        cache.mkdir(parents=True, exist_ok=True)
        synthetic = cache / f"{candidate}.png"
        if not synthetic.exists():
            with TemporaryDirectory(dir=cache) as temp:
                path = Path(temp) / "candidate.png"
                normalize_lineup_image(packet / "views" / f"{LINEUP_VIEW}.png").save(path)
                path.replace(synthetic)
    # Only anonymous, independent image copies go in the selector directory.
    destination = Path(mkdtemp(prefix="images-", dir="/tmp"))
    try:
        for label in LINEUP_IDS:
            row = assignment[label]
            source = synthetic if row is None else pool / f"{row:03d}.png"
            path = destination / f"{label}.png"
            with Image.open(source) as image:
                if image.mode != "RGB" or image.size != (LINEUP_SIDE, LINEUP_SIDE):
                    raise ValueError("Unexpected lineup image format")
                # A fresh buffer drops metadata. Stored PNG blocks give all files the same size.
                pixels = Image.frombytes("RGB", image.size, image.tobytes())
                pixels.save(path, compress_level=0)
            path.chmod(0o400)
            os.utime(path, (0, 0))
        return destination
    except BaseException:
        shutil.rmtree(destination)
        raise


def validate_ranking(ranking):
    if not isinstance(ranking, list) or len(ranking) != len(LINEUP_IDS):
        raise ValueError("Expected exactly ten ranked pairs")
    for pair in ranking:
        if (not isinstance(pair, list) or len(pair) != 2 or not isinstance(pair[0], str)
                or type(pair[1]) is not int or not 0 <= pair[1] <= 100):
            raise ValueError("Expected [ID, integer percentage] pairs")
    if sorted(label for label, _ in ranking) != list(LINEUP_IDS):
        raise ValueError("Expected each ID exactly once")
    points = [p for _, p in ranking]
    if points != sorted(points, reverse=True) or sum(points) != 100:
        raise ValueError("Percentages must descend and sum to 100")
    return ranking


def trial_for_packet(packet):
    """Only the grader resolves a technical sheet to its private trial and anonymous directory."""
    sheet = Path(packet).resolve()
    records = json.loads((sheet.parent.parent / "manifest.json").read_text())
    for record in records:
        if record["code"] == sheet.parent.name and sheet.name == "packet.png" and "lineup" in record:
            return trial_dir(record["candidate"]), Path(record["lineup"])
    raise ValueError("No matching blind trial in manifest")


def check_lineup(lineup):
    expected = {lineup / f"{label}.png" for label in LINEUP_IDS}
    if (lineup.parent != Path("/tmp") or not lineup.name.startswith("images-")
            or lineup.is_symlink() or set(lineup.iterdir()) != expected
            or not all(p.is_file() and not p.is_symlink() for p in expected)):
        raise ValueError("Expected a standalone anonymous lineup")


def reserve_blind_trial(packet, *, can_spawn=True):
    """Only None authorizes dispatch. Concurrent graders wait for the owner's single reply."""
    private, lineup = trial_for_packet(packet)
    result = private / "ranking.json"
    attempt = private / "attempt.json"
    with exclusive(private / "trial.lock"):
        if result.exists():
            return validate_ranking(json.loads(result.read_text()))
        if not attempt.exists():
            if not can_spawn:
                raise ValueError("No saved trial and selector unavailable")
            check_lineup(lineup)
            if not (private / "key.json").is_file():
                raise ValueError("Missing trial key")
            with attempt.open("x") as stream:
                json.dump(dict(state="reserved", owner=str(lineup), expires=time() + TRIAL_SECONDS), stream)
            return None
        current = json.loads(attempt.read_text())
        remaining = current.get("expires", 0) - time()
        if current.get("state") != "reserved" or remaining <= 0:
            raise ValueError("Trial already attempted. Do not resubmit.")
        # Register under the same lock used for publication so no wakeup can be missed.
        pipe = private / ("wait-" + token_urlsafe(16))
        os.mkfifo(pipe, 0o600)
        fd = os.open(pipe, os.O_RDWR | os.O_NONBLOCK)
    try:
        select([fd], [], [], remaining)
    finally:
        pipe.unlink(missing_ok=True)
        os.close(fd)
    with exclusive(private / "trial.lock"):
        if result.exists():
            return validate_ranking(json.loads(result.read_text()))
    raise ValueError("Blind trial failed or timed out. Do not resubmit.")


def notify_graders(private):
    for pipe in private.glob("wait-*"):
        try:
            if not pipe.is_fifo():
                continue
            fd = os.open(pipe, os.O_WRONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
            try:
                os.write(fd, b"1")
            finally:
                os.close(fd)
        except OSError:
            # A waiting grader may have exited or timed out.
            continue


def save_blind_ranking(packet, reply):
    """Close the reservation even for a failed dispatch (None) or malformed reply."""
    private, lineup = trial_for_packet(packet)
    with exclusive(private / "trial.lock"):
        attempt = private / "attempt.json"
        current = json.loads(attempt.read_text())
        if current.get("state") != "reserved" or current.get("owner") != str(lineup):
            raise ValueError("This packet does not own an open trial")
        try:
            attempt.write_text(json.dumps({"state": "closed"}) + "\n")
            if reply is None or time() >= current["expires"]:
                raise ValueError("Blind trial failed or timed out. Do not resubmit.")
            ranking = validate_ranking(json.loads(reply))
            with (private / "ranking.json").open("x") as stream:
                json.dump(ranking, stream)
            return ranking
        finally:
            notify_graders(private)


def technical_score(points):
    """Use None for a criterion outside the declared role. Keep exact fractions until the end."""
    if points.keys() != WEIGHTS.keys():
        raise ValueError("Expected all four criterion names")
    included = {k: v for k, v in points.items() if v is not None}
    if not included or any(type(v) is not int or v not in ANCHORS for v in included.values()):
        raise ValueError("Choose an anchor for each applicable criterion")
    mean = Fraction(sum(WEIGHTS[k] * v for k, v in included.items()), sum(WEIGHTS[k] for k in included))
    return (3 * min(included.values()) + mean) / 4


def final_grade(packet, points):
    """Read the answer only after successful validation of a stored ranking."""
    technical = technical_score(points)
    private, _ = trial_for_packet(packet)
    with exclusive(private / "trial.lock"):
        ranking = validate_ranking(json.loads((private / "ranking.json").read_text()))
        key = read_assignment(private / "key.json")
    label = next(k for k, v in key.items() if v is None)
    p = dict(ranking)[label]
    positions = [i for i, (_, value) in enumerate(ranking, 1) if value == p]
    rank = Fraction(sum(positions), len(positions))
    deduction = 20 * max(0, p - 10) / (90 * rank)
    final = int(max(0, technical - deduction) + Fraction(1, 2))
    return dict(technical=float(technical), probability=p, rank=float(rank),
                deduction=float(deduction), final=final)


def packet_index(output, records):
    packets = []
    for entry in records:
        if entry["status"] != "rendered":
            packets.append({"code": entry["code"], "error": entry["reason"]})
            continue
        packet = {
            "code": entry["code"], "packet": str(output / entry["code"] / "packet.png"),
            "view_scope": entry["view_scope"], "views": len(entry["frames"]), "mesh": entry["mesh"],
            "video": str(output / entry["code"] / "overview.mp4"),
            "video_fps": entry["video_fps"], "frames_per_view": entry["frames_per_view"],
            "closeup_views": entry["closeup_views"],
            "declared_use": entry["declared_use"], "calibrated_scale": entry["calibrated_scale"],
        }
        if "blind_error" in entry:
            packet["blind_error"] = entry["blind_error"]
        else:
            packet["lineup"] = entry["lineup"]
        packets.append(packet)
    return {"directory": str(output), "packets": packets}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("splats", nargs="+", type=Path, metavar="PLY")
    # Older invocations also produce the same complete packet.
    parser.add_argument("--all-saved-views", "--grade-packets", "--grade-video",
                        action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    output = Path(mkdtemp(prefix="splat-review.", dir="/tmp"))
    cache_root = Path("/tmp") / f"splat-packet-cache-{os.getuid()}"
    cache_root.mkdir(mode=0o700, exist_ok=True)
    stat = cache_root.lstat()
    if cache_root.is_symlink() or stat.st_uid != os.getuid() or stat.st_mode & 0o077:
        raise ValueError("Expected a private splat packet cache.")
    env = os.environ.copy()
    cache = Path(env.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "bokehforge/stackroom"
    _driver_env(cache, env)
    records = []
    try:
        runtime = ViewerRuntime(_chromium(print), "", env)
        packet_revision = renderer_revision(runtime)
        setup_error = None
    except (OSError, ValueError) as error:
        setup_error = str(error)
    for i, path in enumerate(args.splats, 1):
        path = path.expanduser().resolve()
        folder = output / f"{i:03d}"
        if setup_error is not None:
            result = {"status": "unrendered", "reason": setup_error}
        else:
            try:
                # Publish only complete packets, including on renderer or encoder failure.
                with TemporaryDirectory(dir=output) as staging:
                    result = render_asset(path, Path(staging), runtime, packet_revision, cache_root)
                    Path(staging).rename(folder)
            except (OSError, ValueError) as error:
                result = {"status": "unrendered", "reason": str(error)}
        if result["status"] == "rendered":
            try:
                result["lineup"] = str(prepare_lineup(result["candidate"], folder, cache_root))
            except (OSError, ValueError, RuntimeError) as error:
                result["blind_error"] = str(error)
        records.append({"input": str(path), "code": folder.name, **result})
        print(folder.name, result["status"], flush=True)
    (output / "manifest.json").write_text(json.dumps(records, indent=2, allow_nan=False) + "\n")
    print(json.dumps(packet_index(output, records)))


if __name__ == "__main__":
    main()
