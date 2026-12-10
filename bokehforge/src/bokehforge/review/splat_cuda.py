"""Send local FlashGS frames to the viewer over a same-origin WebSocket."""

from importlib.machinery import EXTENSION_SUFFIXES
import json
from pathlib import Path
import subprocess
from struct import Struct
import sys
from threading import Lock

from wsproto.events import BytesMessage, CloseConnection, Ping, TextMessage
from wsproto.utilities import RemoteProtocolError

from .splat_streams import MIN_SPLATS
from .websocket import MAX_MESSAGE, accept_websocket

PACKET = Struct("<I")
MAX_PACKET = 32 * 1024 * 1024
TOOL = "flashgs-cdfc4e4"


class CudaSplats:
    def __init__(self, store):
        self.tool = store / "tools" / TOOL
        self.slot = Lock()

    @property
    def runtime(self):
        return self.tool / "runtime-v2"

    def available(self, asset):
        return (asset.mesh is None and asset.data["gaussians"] >= MIN_SPLATS
                and asset.data["sh_degree"] in (0, 1, 2, 3)
                and self.runtime.joinpath("revision").is_file()
                and any(self.runtime.joinpath("flash_gaussian_splatting" + suffix).is_file()
                        for suffix in EXTENSION_SUFFIXES))

    def serve(self, handler, asset):
        # Give the previous scene's child time to release CUDA buffers when
        # a viewer closes one socket and immediately opens the next scene.
        if not self.slot.acquire(timeout=2):
            handler.json(409, {"error": "Stackroom's CUDA renderer is already in use."})
            return
        try:
            ws = accept_websocket(handler)
            if ws is None:
                return

            def send(event):
                handler.connection.settimeout(handler.timeout)
                try:
                    handler.connection.sendall(ws.send(event))
                finally:
                    handler.connection.settimeout(None)

            # A native driver or codec error belongs to this view, not the
            # Stackroom server process or a concurrent evaluation.
            launcher = self.tool / "python"
            python = launcher if launcher.is_file() else Path(sys.executable)
            command = [str(python), "-m", "bokehforge.review.splat_cuda_worker",
                       str(self.runtime), str(asset.path), str(asset.data["gaussians"])]
            try:
                with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
                    try:
                        ready = json.loads(child.stdout.readline(MAX_MESSAGE))
                        send(TextMessage(data=json.dumps(ready)))
                        self.forward(handler.connection, ws, send, child)
                    finally:
                        if child.poll() is None:
                            child.terminate()
            except (ValueError, OSError, RemoteProtocolError) as error:
                handler.log_error("CUDA splat view: %s", error)
                try:
                    send(TextMessage(data=json.dumps({"error": "The local CUDA renderer closed."})))
                except (OSError, RemoteProtocolError):
                    pass
        finally:
            self.slot.release()

    def forward(self, connection, ws, send, child):
        fragments, size = [], 0
        while data := connection.recv(8192):
            ws.receive_data(data)
            for event in ws.events():
                if isinstance(event, CloseConnection):
                    send(event.response())
                    return
                if isinstance(event, Ping):
                    send(event.response())
                if isinstance(event, BytesMessage):
                    send(CloseConnection(code=1003, reason="Expected a text camera pose"))
                    return
                if isinstance(event, TextMessage):
                    size += len(event.data)
                    if size > MAX_MESSAGE:
                        send(CloseConnection(code=1009, reason="Camera pose too large"))
                        return
                    fragments.append(event.data)
                    if event.message_finished:
                        message = "".join(fragments)
                        if "\n" in message or "\r" in message:
                            message = json.dumps(json.loads(message), separators=(",", ":"))
                        child.stdin.write(message.encode() + b"\n")
                        child.stdin.flush()
                        header = child.stdout.read(PACKET.size)
                        if len(header) != PACKET.size:
                            raise ValueError("CUDA worker ended during rendering.")
                        length, = PACKET.unpack(header)
                        if not 1 < length <= MAX_PACKET:
                            raise ValueError("CUDA worker sent an invalid frame length.")
                        frame = child.stdout.read(length)
                        if len(frame) != length:
                            raise ValueError("Truncated CUDA video frame.")
                        send(BytesMessage(data=frame))
                        fragments, size = [], 0
