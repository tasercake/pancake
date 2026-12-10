"""Serve a PlayCanvas viewport as live WebRTC video and revision-bound stills."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from io import BytesIO
from ipaddress import ip_address
import json
import logging
import os
from pathlib import Path
from secrets import token_urlsafe
import shutil
import signal
from socket import SHUT_RDWR
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Lock, RLock, Thread, Timer
from time import monotonic

from PIL import Image
from wsproto.events import BytesMessage, CloseConnection, Ping, TextMessage
from wsproto.utilities import RemoteProtocolError

from .splat_media import HEADER, START_BITRATE
from .websocket import accept_websocket


MAX_VIEW_PIXELS = 3840 * 2160
MAX_VIEW_EDGE = 4096
MAX_FRAME = 4 * MAX_VIEW_PIXELS
MAX_SIGNAL = 65_536
LOG = logging.getLogger(__name__)
WORKER = Path(__file__).with_name("splat_media.py")


def viewport_size(width, height):
    if any(type(edge) is not int or not 1 <= edge <= MAX_VIEW_EDGE for edge in (width, height)):
        raise ValueError("Invalid splat viewport dimensions.")
    if width * height > MAX_VIEW_PIXELS:
        raise ValueError("The requested splat viewport exceeds the pixel limit.")
    return width, height


def motion_size(width, height, bitrate):
    # Size rungs limit encoder reconfigurations. Keep the viewport's aspect ratio
    # and only step down the frame rate once the stream is on its smallest rung.
    fps = 30 if bitrate >= 320_000 else 20
    pixels = bitrate / (fps * .09)
    longest = max(width, height)
    # Stay within H.264 level 3.1 for common browser decoders, including
    # portrait viewports. The idle image uses the requested viewport size.
    limit = min(longest, 1280, 720 * longest // min(width, height))
    minimum = min(limit, 384)
    edge = next((edge for edge in (limit, 1080, 800, 640, 480, minimum)
                 if minimum <= edge <= limit and (edge / longest) ** 2 * width * height <= pixels), minimum)
    # NVENC requires a minimum input width of 160 and height of 64.
    scale = min(1, max(edge / longest, 160 / width, 64 / height))
    # Exceptional narrow panels can require a small amount of encoder padding.
    return max(160, 2 * round(width * scale / 2)), max(64, 2 * round(height * scale / 2)), fps


def parse_pose(message):
    if not isinstance(message, dict) or not isinstance(message.get("size"), list) or len(message["size"]) != 2:
        raise ValueError("Invalid splat viewport pose.")
    width, height = viewport_size(*message["size"])
    revision = message.get("revision")
    if type(revision) is not int or not 0 < revision < 2**53 or type(message.get("mesh")) is not bool:
        raise ValueError("Invalid splat view revision.")
    for name, size in (("position", 3), ("quaternion", 4), ("clip", 2)):
        vector = message.get(name)
        if not isinstance(vector, list) or len(vector) != size or any(
            type(value) not in (int, float) or not -1e20 < value < 1e20 for value in vector
        ):
            raise ValueError("Invalid splat camera transform.")
    if not .99 <= sum(value * value for value in message["quaternion"]) <= 1.01:
        raise ValueError("Invalid splat camera orientation.")
    if not 0 < message["clip"][0] < message["clip"][1]:
        raise ValueError("Invalid splat clip planes.")
    fov = message.get("fov")
    if type(fov) not in (float, int) or not 0 < fov < 179:
        raise ValueError("Invalid splat field of view.")
    return {"revision": revision, "size": [width, height], "fov": fov, "position": message["position"],
            "quaternion": message["quaternion"], "clip": message["clip"], "mesh": message["mesh"]}


class ViewSocket:
    def __init__(self, handler, ws):
        self.ws = ws
        self.connection = handler.connection
        self.connection.settimeout(None)
        self.lock = Lock()

    def _send(self, event):
        with self.lock:
            self.connection.sendall(self.ws.send(event))

    def send(self, op, **fields):
        self._send(TextMessage(data=json.dumps({"op": op, **fields}, separators=(",", ":"), allow_nan=False)))

    def messages(self, *, binary=False):
        fragments, size = [], 0
        while data := self.connection.recv(65_536):
            with self.lock:
                self.ws.receive_data(data)
                events = list(self.ws.events())
            for event in events:
                if isinstance(event, CloseConnection):
                    self._send(event.response())
                    return
                if isinstance(event, Ping):
                    self._send(event.response())
                if isinstance(event, (TextMessage, BytesMessage)):
                    size += len(event.data)
                    limit = MAX_FRAME if isinstance(event, BytesMessage) and binary else MAX_SIGNAL
                    if size > limit or (isinstance(event, BytesMessage) and not binary):
                        raise ValueError("Invalid viewport message size.")
                    fragments.append(event.data)
                    if event.message_finished:
                        if isinstance(event, BytesMessage):
                            yield b"".join(fragments)
                        else:
                            yield json.loads("".join(fragments))
                        fragments, size = [], 0

    def close(self):
        with suppress(OSError):
            self.connection.shutdown(SHUT_RDWR)


def chrome_binary():
    if path := os.environ.get("STACKROOM_CHROMIUM"):
        return path
    names = ("chromium", "chromium-browser", "google-chrome", "chrome", "chrome.exe")
    for name in names:
        if path := shutil.which(name):
            return path
    paths = [Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")]
    for environment in ("PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"):
        if root := os.environ.get(environment):
            paths.append(Path(root) / "Google/Chrome/Application/chrome.exe")
    for path in paths:
        if path.is_file():
            return str(path)
    raise ValueError("Install Chrome or Chromium on the Stackroom host, or set STACKROOM_CHROMIUM.")


def start_browser(binary, profile, url):
    command = [binary]
    options = ["--enable-gpu", "--no-first-run", "--disable-background-networking",
               "--disable-background-timer-throttling", "--disable-renderer-backgrounding"]
    if sys.platform.startswith("linux"):
        xvfb = shutil.which("xvfb-run")
        if xvfb is None:
            raise ValueError("Install Xvfb and xauth to run Stackroom's private Chromium display on Linux.")
        # Headless Chromium can disable GPU compositing on Linux. A private X
        # display lets the normal Vulkan window use hardware without a desktop.
        command[:0] = [xvfb, "-a", "-s", "-screen 0 1280x720x24 -nolisten tcp"]
        options.extend(["--ozone-platform=x11", "--use-angle=vulkan", "--enable-features=Vulkan",
                        "--enable-unsafe-webgpu"])
    else:
        options.append("--headless=new")
    extra = json.loads(os.environ.get("STACKROOM_CHROMIUM_FLAGS", "[]"))
    if not isinstance(extra, list) or not all(isinstance(arg, str) and arg.startswith("--") for arg in extra):
        raise ValueError("STACKROOM_CHROMIUM_FLAGS must be a JSON array of Chromium flags.")
    return subprocess.Popen([*command, f"--user-data-dir={profile}", *options, *extra, url],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                            start_new_session=os.name == "posix")


def stop_process(process, *, group=False):
    if process is None:
        return
    if process.poll() is None:
        with suppress(ProcessLookupError):
            if group and os.name == "posix":
                os.killpg(process.pid, signal.SIGTERM)
            else:
                process.terminate()
    try:
        process.wait(timeout=2)
    except subprocess.TimeoutExpired:
        with suppress(ProcessLookupError):
            if group and os.name == "posix":
                os.killpg(process.pid, signal.SIGKILL)
            else:
                process.kill()
        process.wait()


class SplatViews:
    def __init__(self, media_python=None, stun_server=None, turn_server=None):
        self.python = str(media_python or sys.executable)
        self.ice = {"stun-server": stun_server, "turn-server": turn_server}
        self.lock = Lock()
        self.sessions = {}
        self.closed = False

    def serve(self, handler, asset):
        chrome = chrome_binary()
        with self.lock:
            if self.closed or len(self.sessions) >= 4:
                handler.json(503, {"error": "All Stackroom splat viewports are in use."})
                return
            session = SplatView(asset, handler, self.ice)
            self.sessions[session.token] = session
        try:
            session.serve(chrome, self.python)
        finally:
            session.close()
            with self.lock:
                self.sessions.pop(session.token, None)

    def get(self, token):
        with self.lock:
            session = self.sessions.get(token)
        if session is None:
            raise KeyError("Splat view is no longer open")
        return session

    def local_worker(self, handler, token):
        # Only the local renderer can connect to a worker or request session files.
        if (not ip_address(handler.client_address[0]).is_loopback
                and handler.client_address[0] != handler.connection.getsockname()[0]):
            raise KeyError("Splat rendering worker is unavailable")
        return self.get(token)

    def close(self):
        with self.lock:
            self.closed = True
            sessions = list(self.sessions.values())
        for session in sessions:
            session.close()


class SplatView:
    def __init__(self, asset, handler, ice):
        self.asset = asset
        self.handler = handler
        self.ice = ice
        self.token = token_urlsafe(24)
        self.lock = RLock()
        self.media_lock = Lock()
        self.viewer = None
        self.worker = None
        self.browser = None
        self.media = None
        self.profile = None
        self.start_timeout = None
        self.draw_timer = None
        self.closed = False
        self.ready = False
        self.connected = False
        self.bitrate = START_BITRATE
        self.quality_changed = 0.0
        self.quality = None
        self.pose = None
        self.motion = False
        self.settle = False
        self.inflight = None
        self.next_frame = 0.0
        self.stills = {}
        self.still_job = None
        self.still_encoder = ThreadPoolExecutor(max_workers=1, thread_name_prefix="splat-still")

    def send(self, op, **fields):
        if self.viewer is not None:
            self.viewer.send(op, **fields)

    def fail(self, message):
        with suppress(OSError, RemoteProtocolError):
            self.send("error", message=message)
        if self.viewer is not None:
            self.viewer.close()

    def close(self):
        with self.lock:
            if self.closed:
                return
            self.closed = True
            for timer in (self.start_timeout, self.draw_timer):
                if timer is not None:
                    timer.cancel()
            for wire in (self.worker, self.viewer):
                if wire is not None:
                    wire.close()
            browser, media, profile = self.browser, self.media, self.profile
        self.still_encoder.shutdown(wait=False, cancel_futures=True)
        stop_process(browser, group=True)
        stop_process(media)
        if media is not None:
            with suppress(OSError):
                media.stdin.close()
        if profile is not None:
            with suppress(OSError):
                profile.cleanup()

    def media_send(self, message, pixels=None):
        if pixels is not None:
            message = {**message, "bytes": len(pixels)}
        encoded = json.dumps(message, separators=(",", ":")).encode()
        with self.media_lock:
            pipe = self.media.stdin
            pipe.write(HEADER.pack(len(encoded)))
            pipe.write(encoded)
            if pixels is not None:
                pipe.write(pixels)
            pipe.flush()

    def serve(self, chrome, media_python):
        ws = accept_websocket(self.handler)
        if ws is None:
            return
        try:
            with self.lock:
                if self.closed:
                    return
                self.viewer = ViewSocket(self.handler, ws)
                self.media = subprocess.Popen([media_python, str(WORKER)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
                Thread(target=self.read_media, name="splat-media", daemon=True).start()
                self.profile = TemporaryDirectory(prefix="stackroom-render-")
                host, port = self.handler.server.server_address
                if host == "0.0.0.0":
                    host = "127.0.0.1"
                self.browser = start_browser(chrome, self.profile.name,
                                             f"http://{host}:{port}/splat-render.html#{self.token}")
                self.start_timeout = Timer(45, self.fail, ("The server GPU or WebRTC viewport did not start.",))
                self.start_timeout.daemon = True
                self.start_timeout.start()
            for message in self.viewer.messages():
                op = message.get("op")
                if op in {"move", "settle"}:
                    self.receive_pose(message, settle=op == "settle")
                elif op == "offer" and isinstance(message.get("sdp"), str):
                    self.media_send({"op": "offer", "sdp": message["sdp"], **self.ice})
                elif op == "ice" and type(message.get("index")) is int and isinstance(message.get("candidate"), str):
                    self.media_send({"op": "ice", "index": message["index"], "candidate": message["candidate"]})
                else:
                    raise ValueError("Unexpected viewport control message.")
        except (OSError, ValueError, AttributeError, RemoteProtocolError) as error:
            self.fail(str(error))

    def read_media(self):
        try:
            with self.media.stdout as stream:
                for line in stream:
                    information = json.loads(line)
                    op = information.pop("op")
                    if op == "error":
                        self.fail(information["message"])
                        return
                    if op == "camera":
                        with suppress(ValueError, TypeError):
                            self.receive_pose(json.loads(information["message"]), settle=False)
                    elif op == "bandwidth":
                        with self.lock:
                            self.bitrate = information["bitrate"]
                        self.send(op, **information)
                    elif op == "connected":
                        with self.lock:
                            self.connected = True
                            if self.ready:
                                self.start_timeout.cancel()
                            self.dispatch()
                        self.send(op, **information)
                    elif op != "media-ready":
                        self.send(op, **information)
            if not self.closed:
                self.fail("The viewport encoder closed.")
        except (OSError, ValueError, RemoteProtocolError):
            if not self.closed:
                self.fail("The viewport encoder disconnected.")

    def serve_worker(self, handler):
        with self.lock:
            if self.closed or self.worker is not None:
                raise KeyError("This renderer is already connected")
            ws = accept_websocket(handler)
            if ws is None:
                return
            self.worker = ViewSocket(handler, ws)
        try:
            self.worker.send("open", asset=self.asset)
            for message in self.worker.messages(binary=True):
                if isinstance(message, bytes):
                    self.receive_pixels(message)
                elif message["op"] == "ready":
                    with self.lock:
                        self.ready = True
                        if self.connected:
                            self.start_timeout.cancel()
                        self.dispatch()
                    self.send("ready", bounds=message["bounds"], adapter=message["adapter"])
                elif message["op"] == "progress":
                    self.send("progress", percent=message.get("percent"), message=message.get("message"))
                elif message["op"] == "error":
                    raise ValueError(message["message"])
                else:
                    raise ValueError("Unexpected renderer message.")
        except (OSError, KeyError, ValueError, RemoteProtocolError) as error:
            if not self.closed:
                self.fail(str(error))
        finally:
            if not self.closed:
                self.fail("The server renderer disconnected.")

    def receive_pose(self, message, *, settle):
        pose = parse_pose(message)
        with self.lock:
            if self.closed or self.pose is not None and pose["revision"] < self.pose["revision"]:
                return
            if self.pose is None or pose["revision"] > self.pose["revision"]:
                self.pose, self.motion, self.settle = pose, True, False
                self.stills.clear()
                if self.still_job is not None:
                    self.still_job.cancel()
            if settle:
                self.settle = True
            self.dispatch()

    def dispatch(self):
        if self.closed or not self.ready or not self.connected or self.inflight is not None:
            return
        if not self.motion and not self.settle:
            return
        pose = self.pose
        if self.motion:
            now = monotonic()
            if now < self.next_frame:
                if self.draw_timer is None:
                    self.draw_timer = Timer(self.next_frame - now, self.delayed_draw)
                    self.draw_timer.daemon = True
                    self.draw_timer.start()
                return
            size = motion_size(*pose["size"], self.bitrate)
            if (self.quality is None or self.quality[0] != pose["size"] or size[0] < self.quality[1][0]
                    or now - self.quality_changed >= 1.5):
                if self.quality != (pose["size"], size):
                    self.quality = (pose["size"], size)
                    self.quality_changed = now
            width, height, fps = self.quality[1]
            self.next_frame = max(now, self.next_frame + 1 / fps) if self.next_frame else now + 1 / fps
            self.motion = False
            still = False
        else:
            width, height = pose["size"]
            fps = 0
            self.settle = False
            still = True
        self.inflight = {**pose, "width": width, "height": height, "fps": fps, "still": still}
        self.capture_started = monotonic()
        self.worker.send("draw", frame=self.inflight)

    def delayed_draw(self):
        try:
            with self.lock:
                self.draw_timer = None
                self.dispatch()
        except (OSError, RemoteProtocolError) as error:
            self.fail(str(error))

    def receive_pixels(self, pixels):
        with self.lock:
            frame, self.inflight = self.inflight, None
            if frame is None or len(pixels) != 4 * frame["width"] * frame["height"]:
                raise ValueError("Unexpected renderer frame size.")
            LOG.debug("splat %s %sx%s capture and transfer %.1f ms", "still" if frame["still"] else "video",
                      frame["width"], frame["height"], (monotonic() - self.capture_started) * 1000)
            if frame["still"]:
                if not self.closed and self.pose["revision"] == frame["revision"]:
                    self.still_job = self.still_encoder.submit(self.encode_stills, frame, pixels)
            else:
                self.media_send({"op": "frame", **frame}, pixels)
            self.dispatch()

    def encode_stills(self, frame, pixels):
        try:
            size = frame["width"], frame["height"]
            image = Image.frombytes("RGBA", size, pixels).convert("RGB")
            revision = frame["revision"]
            if size[0] * size[1] > self.bitrate / 4:
                visual = BytesIO()
                preview = image.copy()
                preview.thumbnail((1100, 1100), Image.Resampling.LANCZOS)
                preview.save(visual, "WEBP", quality=86, method=2)
                if not self.publish_still(revision, "preview", visual.getvalue()):
                    return
            exact = BytesIO()
            image.save(exact, "WEBP", lossless=True, method=1)
            self.publish_still(revision, "full", exact.getvalue())
        except (OSError, ValueError, RemoteProtocolError) as error:
            if not self.closed:
                with suppress(OSError, RemoteProtocolError):
                    self.send("still-error", message=str(error))

    def publish_still(self, revision, quality, body):
        with self.lock:
            if self.closed or self.pose["revision"] != revision:
                return False
            self.stills[revision, quality] = body
            self.send("still", revision=revision, quality=quality,
                      url=f"/api/splats/still?session={self.token}&revision={revision}&quality={quality}")
            return True

    def still(self, revision, quality):
        with self.lock:
            try:
                return self.stills[revision, quality]
            except KeyError as error:
                raise KeyError("This viewport still is no longer available") from error
